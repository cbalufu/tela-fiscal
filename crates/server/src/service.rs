//! The local HTTP API, and sending receipts in the background.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tela_fiscal_engine::core::{
    DeviceId, FiscalDayNo, KeyAlgorithm, KeyProtection, LocalDateTime, ReceiptGlobalNo, Signer,
};
use tela_fiscal_engine::{
    ActivationKey, Clock, Closing, DeviceModel, Engine, EngineError, Environment, IdempotencyKey,
    Registrar, Registration, SavedReceipt, Sent, Server, SoftwareKey, SystemClock,
};
use zeroize::Zeroizing;

use crate::http::{self, Request, Response};
use crate::json::{Config, Issued, new_receipt};
use crate::problem::{ApiError, Code};
use crate::setup::{self, Ready, key_file};

type Result<T> = std::result::Result<T, ApiError>;

/// How long to wait after a failed call to FDMS. It doubles up to the longest.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// How often to check whether a day has to be closed soon.
const WATCH: Duration = Duration::from_secs(60);

/// Where messages for the operator go. They never hold buyer details or keys.
pub(crate) type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// What the service is started with.
pub(crate) struct Settings {
    pub(crate) folder: PathBuf,
    pub(crate) server: Server,
    pub(crate) token: Zeroizing<String>,
    /// Opens the keys of all its devices, and protects those of new ones.
    pub(crate) passphrase: Zeroizing<String>,
    pub(crate) log: Log,
}

/// The running service.
pub(crate) struct Service {
    engine: Engine,
    settings: Settings,
    /// A device that couldn't be opened has the reason in its place.
    devices: RwLock<BTreeMap<DeviceId, Result<Arc<Running>>>>,
    /// Held while registering, so that two calls can't use one key.
    registering: Mutex<()>,
    /// Tells the main thread to stop the process.
    stop: Sender<String>,
}

/// One device, with a thread that sends its queue.
struct Running {
    ready: Ready,
    sending: Mutex<Sending>,
    changed: Condvar,
}

#[derive(Default)]
struct Sending {
    /// Something may be waiting to be sent.
    wake: bool,
    /// Why the last attempt failed.
    problem: Option<ApiError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Health,
    Register,
    Status,
    Config,
    OpenDay,
    CloseDay,
    Submit,
    Receipt,
    SendAgain,
}

/// Every address, as it is written in the OpenAPI file.
pub(crate) const ROUTES: [(&str, &str, Action); 9] = [
    ("GET", "/v1/health", Action::Health),
    ("POST", "/v1/devices", Action::Register),
    ("GET", "/v1/devices/{deviceId}/status", Action::Status),
    ("GET", "/v1/devices/{deviceId}/config", Action::Config),
    ("POST", "/v1/devices/{deviceId}/days", Action::OpenDay),
    (
        "POST",
        "/v1/devices/{deviceId}/days/current/close",
        Action::CloseDay,
    ),
    ("POST", "/v1/devices/{deviceId}/receipts", Action::Submit),
    (
        "GET",
        "/v1/devices/{deviceId}/receipts/{receiptGlobalNo}",
        Action::Receipt,
    ),
    (
        "POST",
        "/v1/devices/{deviceId}/receipts/{receiptGlobalNo}/send-again",
        Action::SendAgain,
    ),
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NewDevice {
    device_id: u32,
    serial_no: String,
    model_name: String,
    model_version: String,
    activation_key: Zeroized,
    taxpayer_tin: Option<String>,
    last_receipt_global_no: Option<u32>,
}

/// Text that is wiped from memory after use.
struct Zeroized(Zeroizing<String>);

impl<'de> Deserialize<'de> for Zeroized {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(from).map(|text| Self(Zeroizing::new(text)))
    }
}

impl Service {
    /// Opens every device in the folder. One that can't be opened doesn't stop
    /// the others, but with none at all there is no point in starting. The
    /// receiver gets a message if the service has to be restarted.
    pub(crate) fn start(
        engine: Engine,
        settings: Settings,
    ) -> std::result::Result<(Arc<Self>, Receiver<String>), Box<dyn std::error::Error>> {
        let (stop, stopped) = channel();
        let service = Arc::new(Self {
            engine,
            settings,
            devices: RwLock::default(),
            registering: Mutex::default(),
            stop,
        });
        let mut failed = None;
        for id in service.engine.registered()? {
            let Err(mut error) = service.open(id) else {
                continue;
            };
            let why = format!("device {id} can't be opened: {error}");
            if error.is_fatal() {
                return Err(why.into());
            }
            error.message = format!("{why}. Fix that, then start Tela again");
            service.log(&error.message);
            service.put(id, Err(error));
            failed.get_or_insert(why);
        }
        if let Some(why) = failed
            && service.running().is_empty()
        {
            return Err(why.into());
        }
        let watcher = Arc::clone(&service);
        std::thread::Builder::new().spawn(move || {
            let mut warned = BTreeMap::new();
            loop {
                if let Some(now) = SystemClock.now() {
                    watcher.warn(now, &mut warned);
                }
                std::thread::sleep(WATCH);
            }
        })?;
        Ok((service, stopped))
    }

    fn open(self: &Arc<Self>, id: DeviceId) -> Result<()> {
        let unfinished = || {
            self.log(&format!(
                "Device {id} is left out, because registering it didn't finish."
            ));
        };
        let registration = match setup::registered(&self.engine, id) {
            Ok((registration, _)) => registration,
            Err(EngineError::NotRegistered(_)) => {
                unfinished();
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        if registration.environment != Environment::Test {
            return Err(ApiError::new(
                Code::Internal,
                "this version only works with ZIMRA's test system",
            ));
        }
        let signer = SoftwareKey::open(
            &key_file(&self.settings.folder, id),
            &self.settings.passphrase,
        )?;
        match setup::open(&self.engine, &self.settings.server, id, Arc::new(signer)) {
            Ok(ready) => self.run(ready),
            Err(EngineError::UnknownDevice(_)) => {
                unfinished();
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Starts sending for a device, and lets the API use it.
    fn run(self: &Arc<Self>, ready: Ready) -> Result<()> {
        let id = ready.device.id();
        let running = Arc::new(Running {
            ready,
            sending: Mutex::default(),
            changed: Condvar::new(),
        });
        let (service, sender) = (Arc::clone(self), Arc::clone(&running));
        std::thread::Builder::new()
            .spawn(move || service.send(&sender))
            .map_err(|error| ApiError::new(Code::Internal, error.to_string()))?;
        self.put(id, Ok(running));
        Ok(())
    }

    fn put(&self, id: DeviceId, device: Result<Arc<Running>>) {
        let mut devices = self.devices.write().unwrap_or_else(PoisonError::into_inner);
        devices.insert(id, device);
    }

    fn running(&self) -> Vec<Arc<Running>> {
        let devices = self.devices.read().unwrap_or_else(PoisonError::into_inner);
        devices.values().flatten().cloned().collect()
    }

    /// Answers calls until the process ends.
    pub(crate) fn listen(self: Arc<Self>, listener: &TcpListener) -> std::io::Result<()> {
        let port = listener.local_addr()?.port();
        http::serve(listener, move |request, reply| {
            let (response, fatal) = match self.answer(request, port) {
                Ok(response) => (response, None),
                Err(error) => {
                    let fatal = error.is_fatal().then(|| error.message.clone());
                    (error.into(), fatal)
                }
            };
            reply(response);
            if let Some(why) = fatal {
                self.stop(why);
            }
        });
        Ok(())
    }

    fn stop(&self, why: String) {
        // Fails only if the process is stopping already.
        let _ = self.stop.send(why);
    }

    fn log(&self, text: &str) {
        (self.settings.log)(text);
    }

    fn answer(self: &Arc<Self>, request: &Request, port: u16) -> Result<Response> {
        self.admit(request, port)?;
        let (action, numbers) = route(&request.method, &request.path)?;
        let ok = |body: Value| Response { status: 200, body };
        match action {
            Action::Health => return Ok(ok(health())),
            Action::Register => return self.register(&request.body).map(ok),
            _ => {}
        }
        let mut numbers = numbers.into_iter();
        let device = numbers
            .next()
            .and_then(|no| DeviceId::new(no).ok())
            .ok_or(Code::DeviceNotFound)?;
        let device = self.device(device)?;
        let mut receipt_no = || {
            let no = numbers.next().and_then(|no| ReceiptGlobalNo::new(no).ok());
            no.ok_or(ApiError::from(Code::ReceiptNotFound))
        };
        match action {
            Action::Health | Action::Register => Err(Code::NotFound.into()),
            Action::Status => device.status().map(ok),
            Action::Config => {
                let config = device.ready.device.config_in_use()?;
                to_json(&Config::new(device.ready.device.id(), config)).map(ok)
            }
            Action::OpenDay => {
                let day = device.open_day()?;
                Ok(ok(day))
            }
            Action::CloseDay => device.close_day(),
            Action::Submit => {
                let key: IdempotencyKey = request
                    .header("idempotency-key")
                    .ok_or(Code::IdempotencyKeyMissing)?
                    .parse()?;
                let receipt = new_receipt(&request.body)?;
                device.ready.device.check_clock(&device.ready.connection);
                let saved = device.ready.device.submit(&key, &receipt)?;
                device.wake();
                issued(&saved).map(ok)
            }
            Action::Receipt => device.receipt(receipt_no()?).map(ok),
            Action::SendAgain => {
                let no = receipt_no()?;
                device.ready.device.try_again(no)?;
                device.wake();
                device.receipt(no).map(ok)
            }
        }
    }

    /// Lets in only programs that have the token, and never a web page.
    fn admit(&self, request: &Request, port: u16) -> Result<()> {
        // A web page can point a name of its own at this machine, but the
        // browser still sends that name.
        let host = request.header("host").unwrap_or_default();
        let (name, given) = host.rsplit_once(':').unwrap_or((host, "80"));
        let here = name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost");
        if !here || given.parse() != Ok(port) {
            return Err(Code::HostNotAllowed.into());
        }
        if request.header("origin").is_some() {
            return Err(Code::OriginNotAllowed.into());
        }
        let token = request
            .header("authorization")
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim())
            .unwrap_or_default();
        if bool::from(token.as_bytes().ct_eq(self.settings.token.as_bytes())) {
            Ok(())
        } else {
            Err(Code::Unauthorized.into())
        }
    }

    fn device(&self, id: DeviceId) -> Result<Arc<Running>> {
        let devices = self.devices.read().unwrap_or_else(PoisonError::into_inner);
        let device = devices.get(&id).cloned();
        device.unwrap_or_else(|| Err(Code::DeviceNotFound.into()))
    }

    /// Registers a device. It can be repeated after any failure, and carries on
    /// from where it got to.
    fn register(self: &Arc<Self>, body: &[u8]) -> Result<Value> {
        // The parser's own message could repeat the activation key.
        let new: NewDevice = serde_json::from_slice(body).map_err(|error| {
            let (line, column) = (error.line(), error.column());
            ApiError::new(
                Code::InvalidJson,
                format!("the body is not a device to register: line {line}, column {column}"),
            )
        })?;
        let registration = Registration {
            device: DeviceId::new(new.device_id)?,
            environment: Environment::Test,
            serial_no: new.serial_no.parse()?,
            model: DeviceModel::new(&new.model_name, &new.model_version)?,
        };
        let activation: ActivationKey = new.activation_key.0.parse()?;
        let last_used = new.last_receipt_global_no;
        let last_used = last_used.map(ReceiptGlobalNo::new).transpose()?;
        let id = registration.device;

        let _alone = self
            .registering
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.device(id).is_ok() {
            return Err(Code::DeviceExists.into());
        }
        let (server, path) = (&self.settings.server, key_file(&self.settings.folder, id));
        // Without its key, a device can only be registered again with a new one.
        if self.engine.certificate(id)?.is_some() && path.exists() {
            // Registered before, but something stopped it from finishing.
            let (saved, certificate) = setup::registered(&self.engine, id)?;
            let saved = setup::with_model(saved, &registration);
            let signer: Arc<dyn Signer> =
                Arc::new(SoftwareKey::open(&path, &self.settings.passphrase)?);
            let connection = tela_fiscal_engine::Connection::to_server(
                server,
                &saved,
                &certificate,
                Arc::clone(&signer),
            )?;
            if setup::still_accepted(&connection, id)? {
                let status = self.finish(&saved, certificate, signer, last_used)?;
                self.engine.save_registration(&saved)?;
                return Ok(status);
            }
        }

        let registrar = Registrar::to_server(server, registration.clone())?;
        let taxpayer = registrar.taxpayer(&activation)?;
        if new.taxpayer_tin.as_deref() != Some(taxpayer.tin.as_str()) {
            return Err(ApiError::from(Code::TaxpayerNotConfirmed).with(
                "taxpayer",
                json!({"name": taxpayer.name, "tin": taxpayer.tin, "branch": taxpayer.branch}),
            ));
        }
        let signer: Arc<dyn Signer> = Arc::new(if path.exists() {
            // From an attempt that failed. FDMS may have tied the device to it.
            SoftwareKey::open(&path, &self.settings.passphrase)?
        } else {
            SoftwareKey::create(&path, &self.settings.passphrase)?
        });
        let certificate = self
            .engine
            .register(&registrar, &activation, signer.as_ref())?;
        self.finish(&registration, certificate, signer, last_used)
    }

    fn finish(
        self: &Arc<Self>,
        registration: &Registration,
        certificate: tela_fiscal_engine::DeviceCertificate,
        signer: Arc<dyn Signer>,
        last_used: Option<ReceiptGlobalNo>,
    ) -> Result<Value> {
        let (ready, _) = setup::finish(
            &self.engine,
            &self.settings.server,
            registration,
            certificate,
            signer,
            last_used,
        )?;
        ready.device.refresh_config(&ready.connection)?;
        let id = ready.device.id();
        self.run(ready)?;
        self.log(&format!("Device {id} is registered."));
        self.device(id)?.status()
    }

    /// Tells the operator, once for each day, that it has to be closed soon.
    pub(crate) fn warn(&self, now: LocalDateTime, warned: &mut BTreeMap<DeviceId, FiscalDayNo>) {
        for running in self.running() {
            let device = &running.ready.device;
            // The calls that use the device report a database that fails.
            let Some(day) = device.standing().ok().and_then(|standing| standing.day) else {
                continue;
            };
            if day.closes_soon(now) && warned.insert(device.id(), day.day_no) != Some(day.day_no) {
                self.log(&format!(
                    "Day {} of device {} has been open since {}. Close it before {} hours have \
                     passed, because it takes no receipts after that.",
                    day.day_no,
                    device.id(),
                    day.opened_at,
                    day.max_hours
                ));
            }
        }
    }

    /// Tells the operator what FDMS found wrong with a receipt. Nothing else
    /// would, until the day doesn't close.
    fn log_marks(&self, id: DeviceId, receipt: &SavedReceipt) {
        let Some(answer) = receipt.fdms.as_ref().filter(|it| !it.problems.is_empty()) else {
            return;
        };
        let marks = answer.problems.iter();
        let marks: Vec<_> = marks
            .map(|it| format!("{} {}", it.color, it.rule))
            .collect();
        self.log(&format!(
            "FDMS has receipt {} of device {id}, but marked it {}.{}",
            receipt.global_no,
            marks.join(", "),
            if answer.stops_the_close() {
                " It keeps the day from closing, so the day has to be closed in ZIMRA's portal."
            } else {
                ""
            }
        ));
    }

    /// Sends a device's queue, for as long as the process runs.
    fn send(&self, running: &Running) {
        let id = running.ready.device.id();
        let mut pause = FIRST_PAUSE;
        loop {
            let problem = match running.ready.device.send_next(&running.ready.connection) {
                Ok(Sent::Nothing) => None,
                Ok(sent) => {
                    if let Sent::Receipt(receipt) = sent {
                        self.log_marks(id, &receipt);
                    }
                    pause = FIRST_PAUSE;
                    // A long queue takes a while, and the problem is over now.
                    if running.note(None) {
                        self.log(&format!("Device {id} is sending again."));
                    }
                    continue;
                }
                Err(error) => Some(ApiError::from(error)),
            };
            let wait = match &problem {
                None => {
                    pause = FIRST_PAUSE;
                    None
                }
                Some(problem) if problem.is_fatal() => return self.stop(problem.message.clone()),
                // Trying again by itself can't help. Someone has to act.
                Some(problem)
                    if matches!(
                        problem.code,
                        Code::ReceiptNeedsAttention | Code::SigningBlocked
                    ) =>
                {
                    None
                }
                Some(_) => {
                    let now = pause;
                    pause = pause.saturating_mul(2).min(LONGEST_PAUSE);
                    Some(now)
                }
            };
            if running.note(problem.clone()) {
                self.log(&match problem {
                    Some(problem) => format!("Device {id} can't send: {problem}"),
                    None => format!("Device {id} is sending again."),
                });
            }
            running.sleep(wait);
        }
    }
}

impl Running {
    fn sending(&self) -> MutexGuard<'_, Sending> {
        self.sending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the sending thread that there may be something to send.
    fn wake(&self) {
        self.sending().wake = true;
        self.changed.notify_one();
    }

    /// Waits until there is something to send, or for this long.
    fn sleep(&self, wait: Option<Duration>) {
        let sending = self.sending();
        let mut sending = match wait {
            Some(wait) => {
                self.changed
                    .wait_timeout_while(sending, wait, |sending| !sending.wake)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => self
                .changed
                .wait_while(sending, |sending| !sending.wake)
                .unwrap_or_else(PoisonError::into_inner),
        };
        sending.wake = false;
    }

    /// Keeps the outcome of the last attempt. `true` if it is a new one.
    fn note(&self, problem: Option<ApiError>) -> bool {
        let mut sending = self.sending();
        let new = sending.problem != problem;
        sending.problem = problem;
        new
    }

    fn open_day(&self) -> Result<Value> {
        let day = setup::open_day(&self.ready.device, &self.ready.connection)?;
        self.wake();
        Ok(json!({"fiscalDayNo": day.day_no.get(), "openedAt": day.opened_at.to_string()}))
    }

    fn close_day(&self) -> Result<Response> {
        let closing = self.ready.device.close_day(&self.ready.connection);
        if matches!(closing, Err(EngineError::NotAllSent)) {
            self.wake();
        }
        match closing? {
            Closing::InProgress => Ok(Response {
                status: 202,
                body: json!({"state": "close_initiated"}),
            }),
            Closing::Closed(day) => Ok(Response {
                status: 200,
                body: json!({"state": "closed", "fiscalDayNo": day.get()}),
            }),
            Closing::Failed { code } => {
                Err(ApiError::from(Code::DayCloseFailed).with("fdmsCode", code.into()))
            }
        }
    }

    fn receipt(&self, no: ReceiptGlobalNo) -> Result<Value> {
        let saved = self.ready.device.receipt(no)?;
        issued(&saved.ok_or(Code::ReceiptNotFound)?)
    }

    /// Where the device stands. It doesn't ask FDMS, so it works offline.
    fn status(&self) -> Result<Value> {
        let Ready {
            device,
            certificate,
            connection,
        } = &self.ready;
        let standing = device.standing()?;
        let now = SystemClock.now().ok_or(EngineError::NoClock)?;
        let signer = device.signer();
        let mut status = json!({
            "deviceId": device.id().get(),
            "environment": "test",
            "queue": {"waiting": standing.waiting},
            "clock": {"now": now.to_string()},
            "certificate": {
                "validTill": certificate.valid_till().to_string(),
                "renewFrom": certificate.renew_from().to_string(),
                "renewNow": now >= certificate.renew_from(),
            },
            "key": {
                "algorithm": match signer.algorithm() {
                    KeyAlgorithm::EcdsaP256 => "ecdsa_p256",
                    KeyAlgorithm::Rsa2048 => "rsa_2048",
                },
                "protection": match signer.protection() {
                    KeyProtection::Hardware => "hardware",
                    KeyProtection::Software => "software",
                },
            },
        });
        // What isn't known is left out.
        let mut add = |place: &str, name: &str, value: Option<Value>| {
            let place = status.pointer_mut(place).and_then(Value::as_object_mut);
            if let (Some(place), Some(value)) = (place, value) {
                place.insert(name.to_owned(), value);
            }
        };
        let day = standing.day.map(|day| {
            json!({
                "fiscalDayNo": day.day_no.get(),
                "state": day.state.as_str(),
                "openedAt": day.opened_at.to_string(),
                "maxHours": day.max_hours,
                "secondsLeft": day.seconds_left(now),
                "closeSoon": day.closes_soon(now),
                "faultyReceiptGlobalNos": day.faulty.iter().map(|no| no.get()).collect::<Vec<_>>(),
            })
        });
        add("", "day", day);
        let number = |no: ReceiptGlobalNo| no.get().into();
        add(
            "",
            "lastReceiptGlobalNo",
            standing.last_global_no.map(number),
        );
        add("", "signingBlocked", standing.blocked.map(Value::from));
        add(
            "/queue",
            "refusedReceiptGlobalNo",
            standing.refused.map(number),
        );
        let problem = self.sending().problem.as_ref().map(ApiError::to_json);
        add("/queue", "problem", problem);
        let behind = connection.clock_difference().map(Value::from);
        add("/clock", "secondsBehindFdms", behind);
        Ok(status)
    }
}

fn health() -> Value {
    json!({"status": "ok", "version": env!("CARGO_PKG_VERSION"), "environment": "test"})
}

fn issued(saved: &SavedReceipt) -> Result<Value> {
    to_json(&Issued::from(saved))
}

fn to_json(answer: &impl Serialize) -> Result<Value> {
    serde_json::to_value(answer).map_err(|error| ApiError::new(Code::Internal, error.to_string()))
}

/// Finds what an address is for, and the numbers in it.
fn route(method: &str, path: &str) -> Result<(Action, Vec<u32>)> {
    let mut known = false;
    for (its_method, pattern, action) in ROUTES {
        if let Some(numbers) = numbers_in(path, pattern) {
            if method == its_method {
                return Ok((action, numbers));
            }
            known = true;
        }
    }
    Err(if known {
        Code::MethodNotAllowed.into()
    } else {
        Code::NotFound.into()
    })
}

/// The numbers that a path has where the pattern has a name in braces. `None`
/// if the rest is different.
fn numbers_in(path: &str, pattern: &str) -> Option<Vec<u32>> {
    let mut path = path.split('/');
    let mut numbers = Vec::new();
    for expected in pattern.split('/') {
        let part = path.next()?;
        if expected.starts_with('{') {
            // `parse` alone would take a plus sign as well.
            let digits = part.bytes().all(|byte| byte.is_ascii_digit());
            numbers.push(part.parse().ok().filter(|_| digits)?);
        } else if part != expected {
            return None;
        }
    }
    path.next().is_none().then_some(numbers)
}
