//! Answering calls about devices, and sending their receipts in the background.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tela_fiscal_engine::core::{
    DeviceId, FiscalDayNo, KeyAlgorithm, KeyProtection, LocalDateTime, ReceiptGlobalNo, Signer,
};
use tela_fiscal_engine::{
    ActivationKey, Clock, Closing, Connection, Device, DeviceCertificate, DeviceModel, Engine,
    EngineError, Environment, IdempotencyKey, Registrar, Registration, SavedReceipt, Sent, Server,
    SystemClock,
};
use zeroize::Zeroizing;

use crate::json::{Config, Issued, new_receipt};
use crate::problem::{ApiError, Code};
use crate::setup::{self, Ready};

/// Or the refusal to answer with.
pub type Result<T> = std::result::Result<T, ApiError>;

/// How long to wait after a failed call to FDMS. It doubles up to the longest.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// How often to check whether a day has to be closed soon.
const WATCH: Duration = Duration::from_secs(60);

/// Where messages for the operator go. They never hold buyer details or keys.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// What the service is started with.
pub struct Settings {
    /// Where FDMS is.
    pub server: Server,
    /// Where the devices' keys are.
    pub keys: Box<dyn Keys>,
    /// Where messages for the operator go.
    pub log: Log,
}

/// Where the signing keys of devices are kept.
pub trait Keys: Send + Sync {
    /// The device's key, or `None` if it has none.
    fn open(&self, device: DeviceId) -> Result<Option<Arc<dyn Signer>>>;

    /// Makes a key for a device. It must be saved before this returns, and must
    /// never replace another.
    fn create(&self, device: DeviceId) -> Result<Arc<dyn Signer>>;
}

/// One call. It is the same whether it arrives over HTTP or from inside an app.
pub struct Call<'a> {
    /// Such as `POST`.
    pub method: &'a str,
    /// An address from the OpenAPI file, with its numbers filled in.
    pub path: &'a str,
    /// What HTTP sends as the `Idempotency-Key` header.
    pub idempotency_key: Option<&'a str>,
    /// JSON, or nothing.
    pub body: &'a [u8],
}

/// What to answer. The body is always JSON.
#[derive(Debug)]
pub struct Answer {
    /// The HTTP status.
    pub status: u16,
    /// The answer, or a [`Code`] with a message.
    pub body: Value,
}

/// The running service.
pub struct Service {
    engine: Engine,
    settings: Settings,
    /// A device that couldn't be opened has the reason in its place.
    devices: RwLock<BTreeMap<DeviceId, Result<Arc<Running>>>>,
    /// Held while registering, so that two calls can't use one key.
    registering: Mutex<()>,
    /// Tells whoever started the service that it has to be started again.
    stop: Sender<String>,
    background: Mutex<Background>,
    closing: Condvar,
}

/// The threads that work without being called.
#[derive(Default)]
struct Background {
    /// They have to finish, and no more can start.
    closing: bool,
    threads: Vec<JoinHandle<()>>,
}

/// One device, with a thread that sends its queue.
struct Running {
    device: Device,
    /// Renewing the certificate replaces it while the device works.
    line: RwLock<Arc<Line>>,
    /// Held while renewing and while opening a day, so that no day opens in
    /// between.
    renewing: Mutex<()>,
    sending: Mutex<Sending>,
    changed: Condvar,
}

/// The way to FDMS.
struct Line {
    certificate: DeviceCertificate,
    connection: Connection,
}

#[derive(Default)]
struct Sending {
    /// Something may be waiting to be sent.
    wake: bool,
    /// Why the last attempt failed.
    problem: Option<ApiError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Health,
    Register,
    Status,
    Config,
    OpenDay,
    CloseDay,
    Submit,
    Receipt,
    SendAgain,
    Renew,
}

const ROUTES: [(&str, &str, Action); 10] = [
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
    (
        "POST",
        "/v1/devices/{deviceId}/certificate/renew",
        Action::Renew,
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

/// The method and address of every call, as they are written in the OpenAPI file.
pub fn addresses() -> impl Iterator<Item = (&'static str, &'static str)> {
    ROUTES.iter().map(|(method, path, _)| (*method, *path))
}

impl Service {
    /// Opens every device in the database. One that can't be opened doesn't stop
    /// the others, or the service: see [`Service::nothing_works`]. The receiver
    /// gets a message if the service has to be closed and started again.
    pub fn start(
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
            background: Mutex::default(),
            closing: Condvar::new(),
        });
        if let Err(error) = service.open_all() {
            // Some devices may be running already.
            service.close();
            return Err(error);
        }
        Ok((service, stopped))
    }

    fn open_all(self: &Arc<Self>) -> std::result::Result<(), Box<dyn std::error::Error>> {
        for id in self.engine.registered()? {
            let Err(mut error) = self.open(id) else {
                continue;
            };
            let why = format!("device {id} can't be opened: {error}");
            if error.is_fatal() {
                return Err(why.into());
            }
            error.message = format!("{why}. Fix that, then start Tela again");
            self.log(&error.message);
            self.put(id, Err(error));
        }
        self.start_thread(Self::watch)?;
        Ok(())
    }

    /// Why no device can be used, if there are devices but none of them opened.
    /// They can still be registered again.
    pub fn nothing_works(&self) -> Option<String> {
        let devices = self.devices.read().unwrap_or_else(PoisonError::into_inner);
        if devices.values().any(Result::is_ok) {
            return None;
        }
        let mut errors = devices.values().filter_map(|device| device.as_ref().err());
        errors.next().map(|error| error.message.clone())
    }

    /// Stops the work in the background, and returns once it has. That can take
    /// about a minute if a call to FDMS is under way. The database is free for
    /// another service once the last reference to this one is gone.
    ///
    /// Nothing is lost: what wasn't sent stays in the database. [`Settings::log`]
    /// must not call this, because it may be running on a thread that this waits
    /// for.
    pub fn close(&self) {
        let threads = {
            let mut background = self.background();
            background.closing = true;
            std::mem::take(&mut background.threads)
        };
        self.closing.notify_all();
        for running in self.running() {
            running.wake();
        }
        for thread in threads {
            // One that crashed has finished too.
            let _ = thread.join();
        }
    }

    fn background(&self) -> MutexGuard<'_, Background> {
        let background = self.background.lock();
        background.unwrap_or_else(PoisonError::into_inner)
    }

    fn start_thread(
        self: &Arc<Self>,
        work: impl FnOnce(&Self) + Send + 'static,
    ) -> std::io::Result<()> {
        let mut background = self.background();
        if background.closing {
            return Err(std::io::Error::other("Tela is closing"));
        }
        let service = Arc::clone(self);
        let thread = thread::Builder::new().spawn(move || work(&service))?;
        background.threads.push(thread);
        Ok(())
    }

    /// Looks for days that have to be closed soon, until the service closes.
    fn watch(&self) {
        let mut warned = BTreeMap::new();
        loop {
            if let Some(now) = SystemClock.now() {
                self.warn(now, &mut warned);
            }
            let (background, _) = self
                .closing
                .wait_timeout_while(self.background(), WATCH, |background| !background.closing)
                .unwrap_or_else(PoisonError::into_inner);
            if background.closing {
                return;
            }
        }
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
        let signer = self.settings.keys.open(id)?.ok_or_else(|| {
            ApiError::new(Code::KeyFileUnusable, "the device's signing key is missing")
        })?;
        match setup::open(&self.engine, &self.settings.server, id, signer) {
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
        let Ready {
            device,
            certificate,
            connection,
        } = ready;
        let id = device.id();
        let running = Arc::new(Running {
            device,
            line: RwLock::new(Arc::new(Line {
                certificate,
                connection,
            })),
            renewing: Mutex::default(),
            sending: Mutex::default(),
            changed: Condvar::new(),
        });
        let sender = Arc::clone(&running);
        self.start_thread(move |service| service.send(&sender))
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

    /// Answers one call. `reply` gets the answer first. Then, if the engine has
    /// to be opened again, the receiver from [`Service::start`] gets a message.
    pub fn answer(self: &Arc<Self>, call: &Call<'_>, reply: impl FnOnce(Answer)) {
        let (answer, fatal) = match self.act(call) {
            Ok(answer) => (answer, None),
            Err(error) => {
                let fatal = error.is_fatal().then(|| error.message.clone());
                (error.into(), fatal)
            }
        };
        reply(answer);
        if let Some(why) = fatal {
            self.stop(why);
        }
    }

    fn stop(&self, why: String) {
        // Fails only if nobody is waiting for it.
        let _ = self.stop.send(why);
    }

    fn log(&self, text: &str) {
        (self.settings.log)(text);
    }

    fn act(self: &Arc<Self>, call: &Call<'_>) -> Result<Answer> {
        let (action, numbers) = route(call.method, call.path)?;
        let ok = |body: Value| Answer { status: 200, body };
        match action {
            Action::Health => return Ok(ok(health())),
            Action::Register => return self.register(call.body).map(ok),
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
                let config = device.device.config_in_use()?;
                to_json(&Config::new(device.device.id(), config)).map(ok)
            }
            Action::OpenDay => {
                let day = device.open_day()?;
                Ok(ok(day))
            }
            Action::CloseDay => device.close_day(),
            Action::Submit => {
                let key: IdempotencyKey = call
                    .idempotency_key
                    .ok_or(Code::IdempotencyKeyMissing)?
                    .parse()?;
                let receipt = new_receipt(call.body)?;
                device.device.check_clock(&device.line().connection);
                let saved = device.device.submit(&key, &receipt)?;
                device.wake();
                issued(&saved).map(ok)
            }
            Action::Receipt => device.receipt(receipt_no()?).map(ok),
            Action::SendAgain => {
                let no = receipt_no()?;
                device.device.try_again(no)?;
                device.wake();
                device.receipt(no).map(ok)
            }
            Action::Renew => self.renew(&device).map(ok),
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
        let running = self.device(id).ok();
        if let Some(running) = &running {
            // Only FDMS can say that it's needed again. Without an answer, or
            // with numbers that come too late, nothing changes.
            let accepted = setup::still_accepted(&running.line().connection, id);
            if !matches!(accepted, Ok(false))
                || last_used > running.device.standing()?.last_global_no
            {
                return Err(Code::DeviceExists.into());
            }
        }
        let (server, keys) = (&self.settings.server, &self.settings.keys);
        // From before, if an attempt failed. FDMS may have tied the device to it.
        let kept = match &running {
            Some(running) => Some(running.device.signer()),
            None => keys.open(id)?,
        };
        // Without its key, a device can only be registered again with a new one.
        if running.is_none()
            && let Some(signer) = &kept
            && self.engine.certificate(id)?.is_some()
        {
            // Registered before, but something stopped it from finishing.
            let (saved, certificate) = setup::registered(&self.engine, id)?;
            let saved = setup::with_model(saved, &registration);
            let connection =
                Connection::to_server(server, &saved, &certificate, Arc::clone(signer))?;
            if setup::still_accepted(&connection, id)? {
                let status = self.finish(&saved, certificate, Arc::clone(signer), last_used)?;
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
        let signer = match kept {
            Some(signer) => signer,
            None => keys.create(id)?,
        };
        let certificate = self
            .engine
            .register(&registrar, &activation, signer.as_ref())?;
        if let Some(running) = running {
            let connection = Connection::to_server(server, &registration, &certificate, signer)?;
            running.switch(certificate, connection);
            running.device.refresh_config(&running.line().connection)?;
            self.log(&format!("Device {id} is registered again."));
            return running.status();
        }
        self.finish(&registration, certificate, signer, last_used)
    }

    /// Renews the certificate, and carries on with the new one. It can be
    /// repeated after any failure.
    fn renew(&self, running: &Running) -> Result<Value> {
        // Registering again would replace the certificate too.
        let _alone = self
            .registering
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _no_new_day = running.no_new_day();
        let (device, line) = (&running.device, running.line());
        let renewed = setup::renew(
            &self.engine,
            &self.settings.server,
            device,
            &line.connection,
        );
        let (certificate, connection) = renewed.map_err(|error| {
            let message = match &error {
                EngineError::DayAlreadyOpen => {
                    "a fiscal day is open; close it before renewing the certificate"
                }
                EngineError::FdmsRefused { status: 401, .. } => {
                    "FDMS doesn't take this device's certificate any more. It only takes the \
                     latest one, which another machine may have, or which got lost on its way \
                     here. Choose Reset Device Activation for the device in ZIMRA's portal, then \
                     register it again here"
                }
                _ => return error.into(),
            };
            let mut error = ApiError::from(error);
            message.clone_into(&mut error.message);
            error
        })?;
        let till = certificate.valid_till();
        running.switch(certificate, connection);
        self.log(&format!(
            "The certificate of device {} is renewed, until {till}.",
            device.id()
        ));
        // The first call with it. If it gets no answer, the next one will do:
        // opening a day asks for the config again.
        match device.refresh_config(&running.line().connection) {
            Ok(_) | Err(EngineError::NoAnswer(_)) => running.status(),
            Err(error) => Err(error.into()),
        }
    }

    fn finish(
        self: &Arc<Self>,
        registration: &Registration,
        certificate: DeviceCertificate,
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
    pub fn warn(&self, now: LocalDateTime, warned: &mut BTreeMap<DeviceId, FiscalDayNo>) {
        for running in self.running() {
            let device = &running.device;
            // The calls that use the device report a database that fails.
            let Ok(standing) = device.standing() else {
                continue;
            };
            let Some(day) = standing.day else {
                continue;
            };
            if day.closes_soon(now) && warned.insert(device.id(), day.day_no) != Some(day.day_no) {
                self.log(&format!(
                    "Day {} of device {} has been open since {}. Close it before {} hours have \
                     passed, because it takes no receipts after that.{}",
                    day.day_no,
                    device.id(),
                    day.opened_at,
                    day.max_hours,
                    if standing.waiting > 0 {
                        " That needs a connection to ZIMRA, because some messages still have to \
                         be sent."
                    } else {
                        ""
                    }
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

    /// Sends a device's queue, until the service closes.
    fn send(&self, running: &Running) {
        let id = running.device.id();
        let mut pause = FIRST_PAUSE;
        while !self.background().closing {
            let problem = match running.device.send_next(&running.line().connection) {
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

    /// The way to FDMS as it is now. Don't keep it for a later call.
    fn line(&self) -> Arc<Line> {
        Arc::clone(&self.line.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Carries on with another certificate, and tries again what waits.
    fn switch(&self, certificate: DeviceCertificate, connection: Connection) {
        *self.line.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(Line {
            certificate,
            connection,
        });
        self.wake();
    }

    fn no_new_day(&self) -> MutexGuard<'_, ()> {
        self.renewing.lock().unwrap_or_else(PoisonError::into_inner)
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
        let _not_renewing = self.no_new_day();
        let day = setup::open_day(&self.device, &self.line().connection)?;
        self.wake();
        Ok(json!({"fiscalDayNo": day.day_no.get(), "openedAt": day.opened_at.to_string()}))
    }

    fn close_day(&self) -> Result<Answer> {
        let closing = self.device.close_day(&self.line().connection);
        if matches!(closing, Err(EngineError::NotAllSent)) {
            self.wake();
        }
        match closing? {
            Closing::InProgress => Ok(Answer {
                status: 202,
                body: json!({"state": "close_initiated"}),
            }),
            Closing::Closed(day) => Ok(Answer {
                status: 200,
                body: json!({"state": "closed", "fiscalDayNo": day.get()}),
            }),
            Closing::Failed { code } => {
                Err(ApiError::from(Code::DayCloseFailed).with("fdmsCode", code.into()))
            }
        }
    }

    fn receipt(&self, no: ReceiptGlobalNo) -> Result<Value> {
        let saved = self.device.receipt(no)?;
        issued(&saved.ok_or(Code::ReceiptNotFound)?)
    }

    /// Where the device stands. It doesn't ask FDMS, so it works offline.
    fn status(&self) -> Result<Value> {
        let (device, line) = (&self.device, self.line());
        let Line {
            certificate,
            connection,
        } = line.as_ref();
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
