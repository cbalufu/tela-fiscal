//! A made-up device, taxpayer and clock.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use fake_fdms::FakeFdms;
use getrandom::SysRng;
use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::Generate;
use p256::pkcs8::EncodePublicKey;
use rusqlite::Connection;
use tela_fiscal_core::*;

use crate::*;

pub(super) type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// A folder of its own for each test, removed at the end.
pub(super) struct Folder(PathBuf);

impl Folder {
    pub(super) fn new() -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let no = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("tela-test-{}-{no}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    pub(super) fn database(&self) -> PathBuf {
        self.0.join("tela.db")
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A clock that only moves when told to.
#[derive(Clone)]
pub(super) struct TestClock(Arc<AtomicI64>);

impl TestClock {
    /// 08:00 on 30 December 2026 in Zimbabwe.
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicI64::new(1_798_610_400)))
    }

    pub(super) fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::Relaxed);
    }
}

impl Clock for TestClock {
    fn now(&self) -> Option<LocalDateTime> {
        LocalDateTime::in_zimbabwe(self.0.load(Ordering::Relaxed))
    }
}

/// A key made for this run. `fail` makes it refuse to sign.
pub(super) struct TestSigner {
    pub(super) fail: bool,
}

fn key() -> &'static SigningKey {
    static KEY: OnceLock<SigningKey> = OnceLock::new();
    KEY.get_or_init(|| {
        SigningKey::try_generate_from_rng(&mut SysRng).unwrap_or_else(|_| std::process::abort())
    })
}

impl Signer for TestSigner {
    fn algorithm(&self) -> KeyAlgorithm {
        KeyAlgorithm::EcdsaP256
    }

    fn public_key_der(&self) -> std::result::Result<Vec<u8>, SignError> {
        key()
            .verifying_key()
            .to_public_key_der()
            .map(|der| der.as_bytes().to_vec())
            .map_err(|_| SignError::BadPublicKey(KeyAlgorithm::EcdsaP256))
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> std::result::Result<Signed, SignError> {
        if self.fail {
            return Err(SignError::KeyStore("unplugged".to_owned()));
        }
        let signature: Signature = key()
            .sign_prehash(digest)
            .map_err(|_| SignError::Malformed)?;
        EcdsaSignature::from_raw(&signature.to_bytes()).map(Signed::EcdsaP256)
    }

    fn protection(&self) -> KeyProtection {
        KeyProtection::Software
    }
}

pub(super) fn signer() -> Arc<dyn Signer> {
    Arc::new(TestSigner { fail: false })
}

/// The fake FDMS, called directly.
pub(super) struct Direct(pub(super) Arc<FakeFdms>);

impl Direct {
    /// One that checks signatures against this run's key.
    pub(super) fn new() -> Result<Self> {
        let key = signer().public_key_der()?;
        Ok(Self(Arc::new(FakeFdms::new(device_id()?, Some(key)))))
    }
}

impl Fdms for Direct {
    fn call(&self, request: &FdmsRequest<'_>) -> std::result::Result<FdmsAnswer, String> {
        self.0
            .handle(&request.path(), request.body)
            .map(|(status, body)| FdmsAnswer { status, body })
            .ok_or_else(|| "timed out".to_owned())
    }
}

/// Sends until nothing is left, trying again after each failure.
pub(super) fn send_all(device: &Device, fdms: &dyn Fdms) -> Result {
    let mut failures = 0;
    loop {
        match device.send_next(fdms) {
            Ok(Sent::Nothing) => return Ok(()),
            Ok(_) => {}
            Err(_) if failures < 5 => failures += 1,
            Err(error) => return Err(error.into()),
        }
    }
}

/// Closes the day, asking again until FDMS has decided.
pub(super) fn close(device: &Device, fdms: &dyn Fdms) -> Result<Closing> {
    let mut failures = 0;
    for _ in 0..20 {
        match device.close_day(fdms) {
            Ok(Closing::InProgress) => {}
            Ok(done) => return Ok(done),
            Err(
                EngineError::NoAnswer(_)
                | EngineError::UnreadableAnswer(_)
                | EngineError::FdmsRefused { .. },
            ) if failures < 5 => {
                failures += 1;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err("the day never closed".into())
}

pub(super) fn device_id() -> Result<DeviceId> {
    Ok(DeviceId::new(321)?)
}

/// A getConfig response in the form of ZIMRA's Swagger file.
pub(super) const CONFIG: &str = r#"{
    "operationID": "0HMPH89RT4FP8:00000004",
    "taxPayerName": "Example Traders",
    "taxPayerTIN": "1234567890",
    "vatNumber": "123456789",
    "deviceSerialNo": "TEST-1",
    "deviceBranchName": "Example Traders",
    "deviceBranchAddress": {"province": "Harare", "street": "First", "houseNo": "1", "city": "Harare"},
    "deviceOperatingMode": "Online",
    "taxPayerDayMaxHrs": 24,
    "taxpayerDayEndNotificationHrs": 2,
    "applicableTaxes": [
        {"taxID": 1, "taxName": "Exempt", "validFrom": "2023-01-01T00:00:00"},
        {"taxID": 2, "taxName": "Zero", "taxPercent": 0, "validFrom": "2023-01-01T00:00:00", "validTill": null},
        {"taxID": 3, "taxName": "VAT", "taxPercent": 15.5, "validFrom": "2023-01-01T00:00:00", "validTill": "2099-12-31T00:00:00"}
    ],
    "certificateValidTill": "2027-12-30T17:15:40",
    "qrUrl": "https://fdmstest.zimra.co.zw"
}"#;

/// Opens the database with one device in it.
pub(super) fn open(path: &Path, clock: &TestClock) -> Result<(Engine, Device)> {
    let engine = Engine::open_with_clock(path, clock.clone())?;
    match engine.add_device(device_id()?, LastNumbers::default()) {
        Ok(()) | Err(EngineError::DeviceExists(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let device = engine.device(device_id()?, signer())?;
    device.save_config(CONFIG)?;
    Ok((engine, device))
}

pub(super) fn line(name: &str, tax: u32, total: &str) -> Result<ReceiptLine> {
    Ok(ReceiptLine {
        kind: LineKind::Sale,
        name: name.parse()?,
        hs_code: Some("12345678".parse()?),
        price: Some(total.parse()?),
        quantity: "1".parse()?,
        total: total.parse()?,
        tax_id: TaxId::new(tax)?,
        tax_code: None,
    })
}

/// A cash sale of one taxed item for 11.55.
pub(super) fn sale(invoice_no: &str) -> Result<NewReceipt> {
    Ok(NewReceipt {
        kind: NewReceiptKind::FiscalInvoice,
        invoice_no: invoice_no.parse()?,
        currency: "USD".parse()?,
        prices: LinePrices::TaxInclusive,
        lines: vec![line("Bread", 3, "11.55")?],
        payments: vec![Payment {
            money_type: MoneyType::Cash,
            amount: "11.55".parse()?,
        }],
        buyer: None,
    })
}

/// A credit note for part of an earlier sale.
pub(super) fn credit(invoice_no: &str, original: u32, amount: &str) -> Result<NewReceipt> {
    Ok(NewReceipt {
        kind: NewReceiptKind::CreditNote(Change {
            original: ReceiptGlobalNo::new(original)?,
            notes: "Returned".to_owned(),
        }),
        lines: vec![line("Bread", 3, amount)?],
        payments: vec![Payment {
            money_type: MoneyType::Cash,
            amount: amount.parse()?,
        }],
        ..sale(invoice_no)?
    })
}

pub(super) fn key_of(s: &str) -> Result<IdempotencyKey> {
    Ok(s.parse()?)
}

/// One column of a query, as text, read straight from the file.
pub(super) fn column(path: &Path, sql: &str) -> Result<Vec<String>> {
    let connection = Connection::open(path)?;
    let mut statement = connection.prepare(sql)?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) const QUEUE: &str =
    "SELECT day_no || ':' || COALESCE(global_no, 'open') FROM queue ORDER BY position";
