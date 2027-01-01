//! The HTTP API, over a real socket. Every answer is also held to the OpenAPI
//! file.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};
use tela_fiscal_engine::Engine;

use super::*;
use crate::api::{self, KeyFiles};
use crate::files;
use crate::keys::KeyStore;
use tela_fiscal_service::{Call, Code, Service, Settings, addresses};

const TIN: &str = "1234567890";

fn openapi() -> Result<Value> {
    Ok(serde_json::from_str(include_str!(
        "../../../service/openapi.json"
    ))?)
}

/// Checks a value against a schema: nothing missing, nothing extra.
fn conform(all: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let schema = all.pointer(name.trim_start_matches('#'));
        return conform(all, schema.unwrap_or(&Value::Null), value, at);
    }
    let right = match schema["type"].as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64(),
        Some("boolean") => value.is_boolean(),
        _ => false,
    };
    assert!(right, "{at}: {value} is not {schema}");
    if let Some(allowed) = schema["enum"].as_array() {
        assert!(allowed.contains(value), "{at}: {value}");
    }
    for name in schema["required"].as_array().into_iter().flatten() {
        assert!(
            !value[name.as_str().unwrap_or_default()].is_null(),
            "{at}: no {name}"
        );
    }
    for (name, value) in value.as_object().into_iter().flatten() {
        let at = format!("{at}.{name}");
        conform(all, &schema["properties"][name], value, &at);
    }
    for value in value.as_array().into_iter().flatten() {
        conform(all, &schema["items"], value, at);
    }
}

/// How the OpenAPI file writes a path, with names in place of numbers.
fn pattern(path: &str) -> String {
    let mut before = "";
    let mut parts = Vec::new();
    for part in path.split('/') {
        parts.push(match before {
            "devices" => "{deviceId}",
            "receipts" => "{receiptGlobalNo}",
            _ => part,
        });
        before = part;
    }
    parts.join("/")
}

fn start(rig: &Rig, log: impl Fn(&str) + Send + Sync + 'static) -> Result<Arc<Service>> {
    let settings = Settings {
        server: Server::stand_in(rig.fdms.address(), rig.fdms.root()).ok_or("no server")?,
        keys: Box::new(KeyFiles {
            folder: rig.folder.clone(),
            passphrase: Some(Zeroizing::new(PASSPHRASE.to_owned())),
            new_keys: KeyStore::File,
        }),
        log: Arc::new(log),
    };
    let engine = Engine::open(rig.folder.join("tela.db"))?;
    Ok(Service::start(engine, settings)?.0)
}

/// A call as an app makes it, without HTTP.
fn ask(
    service: &Arc<Service>,
    path: &str,
    key: Option<&str>,
    body: &Value,
) -> Result<(u16, Value)> {
    let method = if body.is_null() { "GET" } else { "POST" };
    let body = body.to_string();
    let call = Call {
        method,
        path,
        idempotency_key: key,
        body: body.as_bytes(),
    };
    let mut answer = None;
    service.answer(&call, |given| answer = Some((given.status, given.body)));
    answer.ok_or_else(|| "no answer".into())
}

struct Api {
    port: u16,
    token: String,
    log: Arc<Mutex<String>>,
    service: Arc<Service>,
}

impl Api {
    fn start(rig: &Rig) -> Result<Self> {
        files::make_private(&rig.folder)?;
        let token = files::token(&rig.folder)?;
        let log = Arc::new(Mutex::new(String::new()));
        let kept = Arc::clone(&log);
        let service = start(rig, move |text| {
            if let Ok(mut log) = kept.lock() {
                log.push_str(text);
            }
        })?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let (listening, its_token) = (Arc::clone(&service), token.clone());
        std::thread::spawn(move || api::listen(listening, &listener, its_token).ok());
        Ok(Self {
            port,
            token: token.to_string(),
            log,
            service,
        })
    }

    /// Sends these bytes, and reads the answer.
    fn raw(&self, request: &str) -> Result<(u16, Value)> {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.write_all(request.as_bytes())?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        let answer = answer
            .strip_prefix("HTTP/1.1 100 Continue\r\n\r\n")
            .unwrap_or(&answer);
        let (head, body) = answer.split_once("\r\n\r\n").ok_or("no body")?;
        let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
        Ok((status, serde_json::from_str(body)?))
    }

    fn head(&self, method: &str, path: &str) -> String {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {}\r\n",
            self.port, self.token
        )
    }

    /// Makes a call and checks the answer against the OpenAPI file.
    fn call(&self, method: &str, path: &str, more: &str, body: &str) -> Result<(u16, Value)> {
        let (status, answer) = self.raw(&format!(
            "{}{more}Content-Length: {}\r\n\r\n{body}",
            self.head(method, path),
            body.len()
        ))?;
        let all = openapi()?;
        let pattern = pattern(path);
        let answers = &all["paths"][pattern][method.to_lowercase()]["responses"];
        let found = answers
            .get(status.to_string())
            .unwrap_or(&answers["default"]);
        let schema = &found["content"]["application/json"]["schema"];
        conform(&all, schema, &answer, path);
        Ok((status, answer))
    }

    fn get(&self, path: &str) -> Result<(u16, Value)> {
        self.call("GET", path, "", "")
    }

    fn post(&self, path: &str, body: &Value) -> Result<(u16, Value)> {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        self.call("POST", path, "", &body)
    }

    fn issue(&self, key: &str, receipt: &Value) -> Result<(u16, Value)> {
        let key = format!("Idempotency-Key: {key}\r\n");
        let body = receipt.to_string();
        self.call("POST", "/v1/devices/321/receipts", &key, &body)
    }

    /// Asks for the device's status until it is as expected.
    fn wait_for(&self, right: impl Fn(&Value) -> bool) -> Result<Value> {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.get("/v1/devices/321/status")?.1;
            if right(&last) {
                return Ok(last);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(format!("still {last}").into())
    }

    fn all_sent(&self) -> Result<Value> {
        self.wait_for(|status| status["queue"] == json!({"waiting": 0}))
    }
}

/// A device that the command line registered, and the API on top of it.
fn ready() -> Result<(Rig, Api)> {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let api = Api::start(&rig)?;
    Ok((rig, api))
}

pub(super) fn sale(invoice_no: &str) -> Value {
    json!({
        "type": "FiscalInvoice",
        "invoiceNo": invoice_no,
        "currency": "USD",
        "taxInclusive": true,
        "lines": [
            {"name": "Bread", "hsCode": "19053100", "price": "1.155", "quantity": "10", "taxId": 3},
        ],
        "payments": [{"type": "Cash", "amount": "11.55"}],
        "buyer": {"name": "Rudo Private", "tin": "2000000001"},
    })
}

fn credit(invoice_no: &str) -> Value {
    json!({
        "type": "CreditNote",
        "invoiceNo": invoice_no,
        "currency": "USD",
        "taxInclusive": true,
        "originalReceiptGlobalNo": 1,
        "reason": "Returned",
        "lines": [
            {"name": "Bread", "hsCode": "19053100", "quantity": "1", "total": "-1.55", "taxId": 3},
        ],
        "payments": [{"type": "Cash", "amount": "-1.55"}],
    })
}

#[test]
fn a_device_is_registered_and_trades_for_a_day() -> Result {
    let rig = Rig::new()?;
    let api = Api::start(&rig)?;
    let mut device = json!({
        "deviceId": 321, "serialNo": "SN-1", "modelName": "Server", "modelVersion": "v1",
        "activationKey": KEY,
    });
    // The first call only says whose device it is.
    let (status, answer) = api.post("/v1/devices", &device)?;
    assert_eq!(
        (status, &answer["code"]),
        (409, &json!("taxpayer_not_confirmed"))
    );
    assert_eq!(answer["taxpayer"]["tin"], TIN);
    assert_eq!(api.get("/v1/devices/321/status")?.0, 404);
    device["taxpayerTin"] = TIN.into();
    let (status, answer) = api.post("/v1/devices", &device)?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["key"]["protection"], "software");
    assert_eq!(api.post("/v1/devices", &device)?.1["code"], "device_exists");

    assert_eq!(api.issue("a", &sale("INV-1"))?.1["code"], "no_open_day");
    let (status, day) = api.post("/v1/devices/321/days", &Value::Null)?;
    assert_eq!((status, &day["fiscalDayNo"]), (200, &json!(1)));
    let (status, first) = api.issue("a", &sale("INV-1"))?;
    assert_eq!((status, &first["receiptGlobalNo"]), (200, &json!(1)));
    assert_eq!(first["total"], "11.55");
    assert_eq!(first["taxes"][0]["taxAmount"], "1.55");
    // Again with the same key: the same receipt, whatever its state is now.
    let (_, again) = api.issue("a", &sale("INV-1"))?;
    assert_eq!(again["qrUrl"], first["qrUrl"]);
    let (status, reused) = api.issue("a", &sale("INV-2"))?;
    assert_eq!(
        (status, &reused["code"]),
        (409, &json!("idempotency_key_reused"))
    );
    let (_, used) = api.issue("b", &sale("INV-1"))?;
    assert_eq!(
        (&used["code"], &used["rule"]),
        (&json!("invoice_no_used"), &json!("RCPT013"))
    );
    let (status, note) = api.issue("c", &credit("CN-1"))?;
    assert_eq!((status, &note["total"]), (200, &json!("-1.55")));

    let status = api.all_sent()?;
    assert_eq!(status["lastReceiptGlobalNo"], 2);
    let (_, sent) = api.get("/v1/devices/321/receipts/1")?;
    assert_eq!(sent["state"], "accepted", "{sent}");
    assert_eq!(api.get("/v1/devices/321/receipts/3")?.0, 404);

    let mut closed = api.post("/v1/devices/321/days/current/close", &Value::Null)?;
    assert_eq!(
        (closed.0, &closed.1["state"]),
        (202, &json!("close_initiated"))
    );
    for _ in 0..20 {
        if closed.0 != 202 {
            break;
        }
        closed = api.post("/v1/devices/321/days/current/close", &Value::Null)?;
    }
    assert_eq!(closed, (200, json!({"state": "closed", "fiscalDayNo": 1})));
    assert_eq!(rig.fake.receipts().len(), 2);

    let log = api.log.lock().map_err(|_| "the log broke")?.clone();
    assert!(log.contains("registered"), "{log}");
    for secret in [KEY, PASSPHRASE, api.token.as_str(), "Rudo"] {
        assert!(!log.contains(secret), "{log}");
    }
    Ok(())
}

#[test]
fn only_programs_with_the_token_get_in() -> Result {
    let rig = Rig::new()?;
    let api = Api::start(&rig)?;
    let (port, token) = (api.port, &api.token);
    let ask = |headers: &str| -> Result<(u16, String)> {
        let (status, body) = api.raw(&format!("GET /v1/health HTTP/1.1\r\n{headers}\r\n"))?;
        Ok((status, body["code"].as_str().unwrap_or("in").to_owned()))
    };
    let bearer = format!("Authorization: Bearer {token}\r\n");
    for host in [format!("127.0.0.1:{port}"), format!("LOCALHOST:{port}")] {
        assert_eq!(
            ask(&format!("Host: {host}\r\n{bearer}"))?,
            (200, "in".to_owned())
        );
    }
    // A name that a web page points here, another port, and none at all.
    let not_here = (403, "host_not_allowed".to_owned());
    for host in [
        format!("Host: evil.example:{port}\r\n"),
        format!("Host: localhost.evil.example:{port}\r\n"),
        "Host: localhost:1\r\n".to_owned(),
        "Host: localhost\r\n".to_owned(),
        String::new(),
    ] {
        assert_eq!(ask(&format!("{host}{bearer}"))?, not_here, "{host}");
    }
    let host = format!("Host: localhost:{port}\r\n");
    for origin in ["https://evil.example", "null", "http://localhost"] {
        let answer = ask(&format!("{host}{bearer}Origin: {origin}\r\n"))?;
        assert_eq!(answer, (403, "origin_not_allowed".to_owned()));
    }
    let short = &token[1..];
    for wrong in [
        String::new(),
        "Authorization: Bearer \r\n".to_owned(),
        format!("Authorization: Bearer {short}\r\n"),
        format!("Authorization: Bearer {token}0\r\n"),
        format!("Authorization: Basic {token}\r\n"),
    ] {
        let answer = ask(&format!("{host}{wrong}"))?;
        assert_eq!(answer, (401, "unauthorized".to_owned()), "{wrong}");
    }
    let twice = ask(&format!("{host}{bearer}{bearer}"))?;
    assert_eq!(twice, (400, "bad_request".to_owned()));
    Ok(())
}

#[test]
fn requests_can_come_in_every_usual_form() -> Result {
    let rig = Rig::new()?;
    let api = Api::start(&rig)?;
    let post = api.head("POST", "/v1/devices");
    let code = |rest: &str| -> Result<(u16, String)> {
        let (status, body) = api.raw(&format!("{post}{rest}"))?;
        Ok((status, body["code"].as_str().unwrap_or_default().to_owned()))
    };
    let device = r#"{"deviceId":321,"serialNo":"SN-1","modelName":"S","modelVersion":"1","activationKey":"12AXC178"}"#;
    let whole = (409, "taxpayer_not_confirmed".to_owned());
    // As .NET sends it, in chunks.
    let (one, two) = device.split_at(20);
    let chunks = format!(
        "Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{one}\r\n{:X};x=y\r\n{two}\r\n0\r\n\r\n",
        one.len(),
        two.len()
    );
    assert_eq!(code(&chunks)?, whole);
    let length = device.len();
    let expect = format!("Expect: 100-continue\r\nContent-Length: {length}\r\n\r\n{device}");
    assert_eq!(code(&expect)?, whole);

    let bad = (400, "bad_request".to_owned());
    for rest in [
        "Content-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
        "Content-Length: +2\r\n\r\n{}",
        "Transfer-Encoding: gzip\r\n\r\n{}",
        "Transfer-Encoding: chunked\r\n\r\nzz\r\n",
        "Transfer-Encoding: chunked\r\n\r\n2\r\n{}}}0\r\n\r\n",
        "Bad header\r\n\r\n",
    ] {
        assert_eq!(code(rest)?, bad, "{rest}");
    }
    let large = (413, "too_large".to_owned());
    for rest in [
        "Content-Length: 1048577\r\n\r\n".to_owned(),
        "Content-Length: 99999999999999999999999\r\n\r\n".to_owned(),
        "Transfer-Encoding: chunked\r\n\r\nfffffff\r\n".to_owned(),
        format!("X: {}\r\n\r\n", "x".repeat(20_000)),
    ] {
        assert_eq!(code(&rest)?, large);
    }
    let end = "\r\n";
    let (status, answer) = api.raw(&format!("{}{end}", api.head("GET", "/v1/devices")))?;
    assert_eq!(
        (status, &answer["code"]),
        (405, &json!("method_not_allowed"))
    );
    for path in [
        "/",
        "/v1/health/",
        "/v1/devices/+321/status",
        "/v1/devices/x/status",
    ] {
        let (status, _) = api.raw(&format!("{}{end}", api.head("GET", path)))?;
        assert_eq!(status, 404, "{path}");
    }
    // An error about a new device never repeats the activation key.
    let (_, answer) = api.post("/v1/devices", &json!({"deviceId": KEY}))?;
    assert!(!answer.to_string().contains(KEY), "{answer}");
    Ok(())
}

#[test]
fn a_bad_receipt_is_explained_and_takes_no_number() -> Result {
    let (_rig, api) = ready()?;
    api.post("/v1/devices/321/days", &Value::Null)?;
    let with = |change: &dyn Fn(&mut Value)| {
        let mut receipt = sale("INV-1");
        change(&mut receipt);
        receipt
    };
    let no_key = api.post("/v1/devices/321/receipts", &sale("INV-1"))?;
    assert_eq!(no_key.1["code"], "idempotency_key_missing");
    for (receipt, code, says) in [
        // Money as a JSON number could have been rounded already.
        (
            with(&|it| it["payments"][0]["amount"] = json!(11.55)),
            "invalid_json",
            "string",
        ),
        (
            with(&|it| it["payment"] = json!([])),
            "invalid_json",
            "payment",
        ),
        (
            with(&|it| it["payments"][0]["amount"] = "11.555".into()),
            "invalid_value",
            "payment 1",
        ),
        (
            with(&|it| it["lines"][0]["hsCode"] = "1".into()),
            "invalid_value",
            "line 1 hsCode",
        ),
        (
            with(&|it| it["type"] = "CreditNote".into()),
            "invalid_value",
            "reason",
        ),
        (
            with(&|it| it["reason"] = "Why".into()),
            "invalid_value",
            "reason",
        ),
        (
            with(&|it| it["payments"][0]["amount"] = "1.00".into()),
            "receipt_refused",
            "add up",
        ),
    ] {
        let (_, answer) = api.issue("a", &receipt)?;
        assert_eq!(answer["code"], code, "{answer}");
        assert!(answer["message"].to_string().contains(says), "{answer}");
        if code == "receipt_refused" {
            assert_eq!(answer["problems"][0]["rule"], "RCPT039");
        }
    }
    let mut orphan = credit("CN-1");
    orphan["originalReceiptGlobalNo"] = json!(9);
    let (status, answer) = api.issue("a", &orphan)?;
    assert_eq!((status, &answer["rule"]), (422, &json!("RCPT032")));
    // The key was never used up, and neither was a number.
    let (status, issued) = api.issue("a", &sale("INV-1"))?;
    assert_eq!((status, &issued["receiptGlobalNo"]), (200, &json!(1)));
    Ok(())
}

#[test]
fn an_app_can_ask_for_the_tax_rates_and_the_seller() -> Result {
    let details = r#""taxPayerName": "Example Traders", "deviceSerialNo": "SN-1",
        "deviceBranchName": "Example Market",
        "deviceBranchAddress": {"houseNo": "1", "street": "First", "city": "Harare", "province": "Harare"},
        "deviceBranchContacts": {"phoneNo": "0242000000", "email": null}, "taxPayerTIN""#;
    let config = CONFIG
        .replace(r#""taxPayerTIN""#, details)
        .replace(r#""taxID": 3,"#, r#""taxID": 3, "taxName": "VAT","#)
        .replace(r#""taxPercent": 0, "#, "");
    let rig = Rig::with(&config, None)?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let api = Api::start(&rig)?;
    let mut expected = json!({
        "deviceId": 321,
        "deviceSerialNo": "SN-1",
        "seller": {
            "tin": TIN,
            "name": "Example Traders",
            "vatNumber": "123456789",
            "branchName": "Example Market",
            "address": {"houseNo": "1", "street": "First", "city": "Harare", "province": "Harare"},
            "phoneNo": "0242000000",
        },
        "taxes": [
            {"taxId": 1, "taxPercent": "14.50", "validFrom": "2023-01-01", "validTill": "2023-12-31"},
            {"taxId": 2, "validFrom": "2023-01-01"},
            {"taxId": 3, "name": "VAT", "taxPercent": "15.50", "validFrom": "2023-01-01"},
        ],
        "verificationUrl": "https://example.com",
    });
    assert_eq!(api.get("/v1/devices/321/config")?, (200, expected.clone()));
    api.post("/v1/devices/321/days", &Value::Null)?;
    expected["fiscalDayNo"] = json!(1);
    assert_eq!(api.get("/v1/devices/321/config")?, (200, expected));
    assert_eq!(
        api.get("/v1/devices/322/config")?.1["code"],
        "device_not_found"
    );
    Ok(())
}

#[test]
fn an_outage_does_not_stop_sales() -> Result {
    let (rig, api) = ready()?;
    api.all_sent()?;
    for _ in 0..2 {
        rig.fake.fail_after(0, Fault::Refused(503, ""));
    }
    api.post("/v1/devices/321/days", &Value::Null)?;
    assert_eq!(api.issue("a", &sale("INV-1"))?.0, 200);
    let status = api.wait_for(|status| !status["queue"]["problem"].is_null())?;
    assert_eq!(status["queue"]["problem"]["fdmsStatus"], 503, "{status}");
    // It tries again by itself.
    api.all_sent()?;
    assert_eq!(rig.fake.receipts().len(), 1);
    Ok(())
}

#[test]
fn one_device_that_cannot_be_opened_does_not_stop_the_others() -> Result {
    let rig = Rig::new()?;
    let answers = [KEY, "yes", PASSPHRASE, PASSPHRASE];
    assert!(rig.run(REGISTER, &answers)?.0);
    // The same folder, at an FDMS that knows the other device.
    let other = Rig::for_device(322, CONFIG, None)?;
    let folder = rig.folder.to_str().ok_or("bad path")?;
    let register = REGISTER.replace("321", "322");
    assert!(other.run_in(folder, &register, &answers)?.0);
    let key = rig.folder.join("device-322.key");
    std::fs::write(&key, "damaged")?;

    let api = Api::start(&rig)?;
    let (status, answer) = api.get("/v1/devices/322/status")?;
    assert_eq!(
        (status, &answer["code"]),
        (500, &json!("key_file_unusable"))
    );
    let message = answer["message"].as_str().unwrap_or_default();
    assert!(message.contains("device 322 can't be opened"), "{message}");
    assert!(api.log.lock().is_ok_and(|log| log.contains(message)));
    api.post("/v1/devices/321/days", &Value::Null)?;
    assert_eq!(api.issue("a", &sale("INV-1"))?.0, 200);
    api.all_sent()?;
    Ok(())
}

#[test]
fn a_problem_that_is_over_is_forgotten_before_the_queue_is_empty() -> Result {
    let (rig, api) = ready()?;
    api.post("/v1/devices/321/days", &Value::Null)?;
    api.all_sent()?;
    // The first try fails, then one receipt gets through.
    rig.fake.fail_after(0, Fault::Refused(503, ""));
    rig.fake.fail_after(1, Fault::Refused(400, ""));
    for no in ["INV-1", "INV-2"] {
        api.issue(no, &sale(no))?;
    }
    api.wait_for(|status| status["queue"]["refusedReceiptGlobalNo"] == 2)?;
    let log = api.log.lock().map_err(|_| "the log broke")?.clone();
    assert!(log.contains("is sending again"), "{log}");
    Ok(())
}

#[test]
fn a_refused_receipt_waits_until_someone_sends_it_again() -> Result {
    let (rig, api) = ready()?;
    api.post("/v1/devices/321/days", &Value::Null)?;
    api.all_sent()?;
    rig.fake.fail_after(0, Fault::Refused(400, ""));
    api.issue("a", &sale("INV-1"))?;
    let status = api.wait_for(|status| status["queue"]["refusedReceiptGlobalNo"] == 1)?;
    assert_eq!(status["queue"]["waiting"], 1);
    let (_, answer) = api.post("/v1/devices/321/days/current/close", &Value::Null)?;
    assert_eq!(answer["code"], "not_all_sent");
    let (status, _) = api.post("/v1/devices/321/receipts/1/send-again", &Value::Null)?;
    assert_eq!(status, 200);
    api.all_sent()?;
    assert_eq!(rig.fake.receipts().len(), 1);
    let nothing = api.post("/v1/devices/321/receipts/2/send-again", &Value::Null)?;
    assert_eq!(nothing.1["code"], "receipt_not_found");
    Ok(())
}

#[test]
fn a_receipt_that_fdms_marks_red_does_not_go_unnoticed() -> Result {
    // It expects another key, so it finds every signature wrong.
    let rig = Rig::with(CONFIG, Some(b"another key".to_vec()))?;
    rig.fake.used_before(40);
    let api = Api::start(&rig)?;
    let device = json!({
        "deviceId": 321, "serialNo": "SN-1", "modelName": "Server", "modelVersion": "v1",
        "activationKey": KEY, "taxpayerTin": TIN, "lastReceiptGlobalNo": 40,
    });
    let (status, answer) = api.post("/v1/devices", &device)?;
    assert_eq!(status, 200, "{answer}");
    let (_, day) = api.post("/v1/devices/321/days", &Value::Null)?;
    assert_eq!(day["fiscalDayNo"], 1);
    let status = api.all_sent()?;
    assert_eq!(status["day"]["faultyReceiptGlobalNos"], json!([]));
    api.issue("a", &sale("INV-1"))?;
    let status = api.all_sent()?;
    assert_eq!(status["day"]["faultyReceiptGlobalNos"], json!([41]));
    // It is logged just after it is saved.
    let marked = "receipt 41 of device 321, but marked it Red RCPT020";
    for _ in 0..100 {
        if api
            .log
            .lock()
            .map_err(|_| "the log broke")?
            .contains(marked)
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("nothing in the log".into())
}

#[test]
fn a_day_near_its_limit_gives_one_warning() -> Result {
    let (_rig, api) = ready()?;
    api.post("/v1/devices/321/days", &Value::Null)?;
    let day = api.all_sent()?["day"].clone();
    assert_eq!(day["closeSoon"], false);
    let left = day["secondsLeft"].as_i64().ok_or("no time")?;
    assert!((86_000..=86_400).contains(&left), "{left}");

    let mut warned = std::collections::BTreeMap::new();
    for _ in 0..2 {
        api.service
            .warn("2999-01-01T00:00:00".parse()?, &mut warned);
    }
    let log = api.log.lock().map_err(|_| "the log broke")?.clone();
    assert_eq!(log.matches("Close it before 24 hours").count(), 1, "{log}");
    assert!(!log.contains("needs a connection"), "{log}");
    Ok(())
}

#[test]
fn a_day_near_its_limit_in_an_outage_is_said_to_need_a_connection() -> Result {
    let (rig, api) = ready()?;
    for _ in 0..3 {
        rig.fake.fail_after(0, Fault::Lost);
    }
    api.post("/v1/devices/321/days", &Value::Null)?;
    api.wait_for(|status| !status["queue"]["problem"].is_null())?;
    api.service
        .warn("2999-01-01T00:00:00".parse()?, &mut Default::default());
    let log = api.log.lock().map_err(|_| "the log broke")?.clone();
    assert!(log.contains("needs a connection"), "{log}");
    Ok(())
}

#[test]
fn a_failed_close_is_an_error_and_can_be_repeated() -> Result {
    let (rig, api) = ready()?;
    api.post("/v1/devices/321/days", &Value::Null)?;
    api.issue("a", &sale("INV-1"))?;
    api.all_sent()?;
    rig.fake.fail_next_close("CountersMismatch");
    let close = || -> Result<(u16, Value)> {
        for _ in 0..20 {
            let answer = api.post("/v1/devices/321/days/current/close", &Value::Null)?;
            if answer.0 != 202 {
                return Ok(answer);
            }
        }
        Err("it never closed".into())
    };
    let (status, answer) = close()?;
    assert_eq!((status, &answer["code"]), (409, &json!("day_close_failed")));
    assert_eq!(answer["fdmsCode"], "CountersMismatch");
    assert_eq!(close()?.0, 200);
    Ok(())
}

#[test]
fn the_openapi_file_lists_every_address_and_code() -> Result {
    let all = openapi()?;
    let mut written = Vec::new();
    for (path, methods) in all["paths"].as_object().ok_or("no paths")? {
        for method in methods.as_object().ok_or("no methods")?.keys() {
            written.push((method.to_uppercase(), path.clone()));
        }
    }
    let mut built: Vec<_> = addresses()
        .map(|(method, path)| (method.to_owned(), path.to_owned()))
        .collect();
    written.sort();
    built.sort();
    assert_eq!(written, built);
    let codes: Vec<_> = Code::ALL.iter().map(|code| code.as_str()).collect();
    assert_eq!(
        all["components"]["schemas"]["Error"]["properties"]["code"]["enum"],
        json!(codes)
    );
    assert_eq!(all["info"]["version"], env!("CARGO_PKG_VERSION"));
    Ok(())
}

/// Runs the script for a real test day against this service.
#[cfg(target_os = "linux")]
fn api_test_day(rig: &Rig, api: &Api) -> Result<(bool, String)> {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packaging/api_test_day.py"
    );
    let ran = std::process::Command::new("python3")
        .arg(script)
        .args(["--device", "321", "--port", &api.port.to_string()])
        .arg("--folder")
        .arg(&rig.folder)
        .output()?;
    let screen = String::from_utf8([ran.stdout, ran.stderr].concat())?;
    assert!(!screen.contains(&api.token), "{screen}");
    Ok((ran.status.success(), screen))
}

#[cfg(target_os = "linux")]
#[test]
fn the_api_test_day_runs_and_carries_on_after_stopping() -> Result {
    let (rig, api) = ready()?;
    // Stopped by hand after the first sale, which it then doesn't repeat.
    assert_eq!(api.post("/v1/devices/321/days", &Value::Null)?.0, 200);
    let first = json!({
        "type": "FiscalInvoice", "invoiceNo": "TELA-321-1-API-PLAIN", "currency": "USD",
        "taxInclusive": true,
        "lines": [{
            "name": "Tomatoes, packet", "hsCode": "07020000", "price": "1.10", "quantity": "2",
            "taxId": 3,
        }],
        "payments": [{"type": "Cash", "amount": "2.20"}],
    });
    assert_eq!(api.issue("TELA-321-1-API-PLAIN", &first)?.0, 200);
    let (ok, screen) = api_test_day(&rig, &api)?;
    assert!(ok, "{screen}");
    for expected in [
        "Carrying on with day 1",
        "0.333 x 1.99 = 0.66, with 0.09 tax",
        "1.275 x 3.49 = 4.45, with 0.60 tax",
        "0.333 x -1.99 = -0.66, with -0.09 tax",
        "ZIMRA closed day 1. The last receipt is 4.",
    ] {
        assert!(screen.contains(expected), "{expected}: {screen}");
    }
    assert_eq!(rig.fake.receipts().len(), 4);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn the_api_test_day_stops_at_the_first_fault() -> Result {
    // It finds every signature wrong.
    let rig = Rig::with(CONFIG, Some(b"another key".to_vec()))?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let api = Api::start(&rig)?;
    let (ok, screen) = api_test_day(&rig, &api)?;
    let marked = "STOP: receipt 1 is accepted_with_errors Red RCPT020";
    assert!(!ok && screen.contains(marked), "{screen}");
    assert_eq!(rig.fake.receipts().len(), 1);
    assert!(!rig.fake.calls().iter().any(|call| call.contains("Close")));
    Ok(())
}

#[test]
fn an_app_can_close_tela_and_open_it_again() -> Result {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let service = start(&rig, |_| {})?;
    assert_eq!(
        ask(&service, "/v1/devices/321/days", None, &json!({}))?.0,
        200
    );
    // FDMS is away, so the receipt has to wait.
    for _ in 0..2 {
        rig.fake.fail_after(0, Fault::Refused(503, ""));
    }
    let path = "/v1/devices/321/receipts";
    let (status, first) = ask(&service, path, Some("a"), &sale("INV-1"))?;
    assert_eq!(status, 200, "{first}");
    service.close();
    // Its threads are gone. They would keep the database from being opened again.
    assert_eq!(Arc::strong_count(&service), 1);
    drop(service);
    assert!(rig.fake.receipts().is_empty());

    let service = start(&rig, |_| {})?;
    let (_, again) = ask(&service, path, Some("a"), &sale("INV-1"))?;
    assert_eq!(again["qrUrl"], first["qrUrl"]);
    for _ in 0..200 {
        if !rig.fake.receipts().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    service.close();
    assert_eq!(rig.fake.receipts().len(), 1);
    Ok(())
}

#[test]
fn a_device_that_lost_its_key_can_be_registered_again() -> Result {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    // As when an app's data is cleared, or its phone replaced.
    std::fs::remove_file(rig.folder.join("device-321.key"))?;
    let service = start(&rig, |_| {})?;
    let why = service.nothing_works().unwrap_or_default();
    assert!(why.contains("signing key is missing"), "{why}");

    rig.fdms.reset_activation();
    let device = json!({
        "deviceId": 321, "serialNo": "SN-1", "modelName": "Server", "modelVersion": "v1",
        "activationKey": KEY, "taxpayerTin": TIN,
    });
    let (status, answer) = ask(&service, "/v1/devices", None, &device)?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(service.nothing_works(), None);
    service.close();
    Ok(())
}

const RENEW: &str = "/v1/devices/321/certificate/renew";

/// Opens a day, sells something and closes it, so every kind of call is made.
fn trade_for_a_day(api: &Api, invoice_no: &str) -> Result {
    let (status, day) = api.post("/v1/devices/321/days", &Value::Null)?;
    assert_eq!(status, 200, "{day}");
    assert_eq!(api.issue(invoice_no, &sale(invoice_no))?.0, 200);
    api.all_sent()?;
    for _ in 0..100 {
        let (status, answer) = api.post("/v1/devices/321/days/current/close", &Value::Null)?;
        match status {
            200 => return Ok(()),
            202 => std::thread::sleep(Duration::from_millis(50)),
            _ => return Err(answer.to_string().into()),
        }
    }
    Err("the day doesn't close".into())
}

#[test]
fn a_certificate_is_renewed_while_the_service_runs() -> Result {
    let (rig, api) = ready()?;
    trade_for_a_day(&api, "INV-1")?;
    let issued = || {
        let seen = rig.fdms.seen();
        seen.iter()
            .filter(|it| it.line.contains("IssueCertificate"))
            .count()
    };

    // Not while a day is open, and FDMS isn't even asked.
    assert_eq!(api.post("/v1/devices/321/days", &Value::Null)?.0, 200);
    let (status, answer) = api.post(RENEW, &Value::Null)?;
    assert_eq!((status, &answer["code"]), (409, &json!("day_already_open")));
    assert_eq!(issued(), 0);
    api.all_sent()?;
    while api
        .post("/v1/devices/321/days/current/close", &Value::Null)?
        .0
        == 202
    {}

    let (status, answer) = api.post(RENEW, &Value::Null)?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(issued(), 1);
    // The stand-in only takes the new certificate now, and everything uses it.
    trade_for_a_day(&api, "INV-2")?;
    Ok(())
}

#[test]
fn renewing_can_be_repeated_if_fdms_never_got_it() -> Result {
    let (rig, api) = ready()?;
    for trouble in [Trouble::Lost, Trouble::Refused(503)] {
        rig.fdms.trouble(trouble);
        assert!(api.post(RENEW, &Value::Null)?.0 >= 500);
    }
    assert_eq!(api.post(RENEW, &Value::Null)?.0, 200);
    trade_for_a_day(&api, "INV-1")
}

#[test]
fn a_device_whose_new_certificate_got_lost_is_registered_again() -> Result {
    for trouble in [Trouble::AnswerLost, Trouble::WrongKey] {
        let (rig, api) = ready()?;
        trade_for_a_day(&api, "INV-1")?;
        rig.fdms.trouble(trouble);
        assert!(api.post(RENEW, &Value::Null)?.0 >= 500);

        // The stand-in takes only the new one, which never got here.
        let (_, answer) = api.post(RENEW, &Value::Null)?;
        assert_eq!(answer["code"], "fdms_refused");
        assert_eq!(answer["fdmsStatus"], 401);
        let message = answer["message"].as_str().unwrap_or_default();
        assert!(message.contains("Reset Device Activation"), "{message}");

        let mut device = json!({
            "deviceId": 321, "serialNo": "SN-1", "modelName": "Server", "modelVersion": "v1",
            "activationKey": KEY,
        });
        // No day opens that FDMS would know nothing about.
        assert_eq!(
            api.post("/v1/devices/321/days", &Value::Null)?.1["fdmsStatus"],
            401
        );

        let (status, answer) = api.post("/v1/devices", &device)?;
        assert_eq!((status, &answer["fdmsCode"]), (502, &json!("DEV02")));
        rig.fdms.reset_activation();
        let (_, answer) = api.post("/v1/devices", &device)?;
        assert_eq!(answer["code"], "taxpayer_not_confirmed");
        device["taxpayerTin"] = TIN.into();
        let (status, answer) = api.post("/v1/devices", &device)?;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["lastReceiptGlobalNo"], 1);
        assert_eq!(api.post("/v1/devices", &device)?.1["code"], "device_exists");
        trade_for_a_day(&api, "INV-2")?;
    }
    Ok(())
}

#[test]
fn a_renewed_certificate_is_still_there_after_starting_again() -> Result {
    let rig = Rig::new()?;
    assert!(rig.run(REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?.0);
    let service = start(&rig, |_| {})?;
    let (status, answer) = ask(&service, RENEW, None, &json!({}))?;
    assert_eq!(status, 200, "{answer}");
    service.close();
    drop(service);
    let (ok, screen) = rig.run("status --device 321", &[PASSPHRASE])?;
    assert!(ok, "{screen}");
    Ok(())
}

#[test]
fn registering_again_sends_what_was_waiting() -> Result {
    let (rig, api) = ready()?;
    assert_eq!(api.post("/v1/devices/321/days", &Value::Null)?.0, 200);
    api.all_sent()?;
    // Someone registers it on another machine, in the middle of the day.
    rig.fdms.reset_activation();
    let elsewhere = rig.folder.join("elsewhere");
    let elsewhere = elsewhere.to_str().ok_or("bad path")?;
    rig.run_in(elsewhere, REGISTER, &[KEY, "yes", PASSPHRASE, PASSPHRASE])?;
    assert_eq!(api.issue("INV-1", &sale("INV-1"))?.0, 200);
    let status = api.wait_for(|status| !status["queue"]["problem"].is_null())?;
    assert_eq!(status["queue"]["problem"]["fdmsStatus"], 401);

    rig.fdms.reset_activation();
    let device = json!({
        "deviceId": 321, "serialNo": "SN-1", "modelName": "Server", "modelVersion": "v1",
        "activationKey": KEY, "taxpayerTin": TIN,
    });
    let (status, answer) = api.post("/v1/devices", &device)?;
    assert_eq!(status, 200, "{answer}");
    api.all_sent()?;
    assert_eq!(rig.fake.receipts().len(), 1);
    Ok(())
}
