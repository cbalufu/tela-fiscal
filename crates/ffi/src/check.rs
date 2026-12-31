//! Signs one made-up receipt with the whole engine: SQLite, numbering and the
//! signature, with the key that it is given. Everything that goes into the hash
//! is fixed, clock included, so every machine must get the same one.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use tela_fiscal_engine::core::{
    Cents, DeviceId, DeviceSignature, InvalidValue, KeyAlgorithm, KeyProtection, LineKind,
    LinePrices, LocalDateTime, MoneyType, Payment, ReceiptLine, SignError, Signed, Signer, TaxId,
    VerificationCode,
};
use tela_fiscal_engine::{
    Clock, Engine, EngineError, LastNumbers, NewReceipt, NewReceiptKind, OpenError,
};

/// The hash that computers get. A test on Linux and Windows holds it to the
/// text that FDMS's rules say to hash. It is not a vector from ZIMRA.
const DESKTOP_HASH: &str = "JAmWsY4SCmyurm4LmsSKywqKrr7gCHNtNU5sl7slBpU=";

/// 08:00 on 30 December 2026 in Zimbabwe.
const NOW: i64 = 1_798_610_400;

/// A made-up taxpayer, in the form that FDMS sends.
const CONFIG: &str = r#"{
    "taxPayerTIN": "1234567890",
    "vatNumber": "123456789",
    "deviceOperatingMode": "Online",
    "taxPayerDayMaxHrs": 24,
    "applicableTaxes": [
        {"taxID": 1, "taxName": "Exempt", "validFrom": "2023-01-01T00:00:00"},
        {"taxID": 3, "taxName": "VAT", "taxPercent": 15.5, "validFrom": "2023-01-01T00:00:00"}
    ],
    "certificateValidTill": "2027-12-30T00:00:00",
    "qrUrl": "https://example.invalid"
}"#;

/// Why the check did not pass.
#[derive(Debug)]
pub enum CheckError {
    /// The receipt was signed, but its hash is not the desktop's.
    DifferentHash(String),
    /// The receipt read back from the file is not the one that was signed.
    NotSaved,
    /// The check itself crashed.
    Crashed,
    /// Something before that failed.
    Failed(Box<dyn std::error::Error + Send + Sync>),
}

impl core::fmt::Display for CheckError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DifferentHash(hash) => write!(
                f,
                "the hash is different\nHash here\n{hash}\nHash on a computer\n{DESKTOP_HASH}"
            ),
            Self::NotSaved => f.write_str("the saved receipt is not the one that was signed"),
            Self::Crashed => f.write_str("the check crashed"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CheckError {}

macro_rules! failed_from {
    ($($error:ty),*) => {$(
        impl From<$error> for CheckError {
            fn from(error: $error) -> Self {
                Self::Failed(Box::new(error))
            }
        }
    )*};
}
failed_from!(
    jni::errors::Error,
    EngineError,
    InvalidValue,
    OpenError,
    SignError
);

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Option<LocalDateTime> {
        LocalDateTime::in_zimbabwe(NOW)
    }
}

/// Remembers the last signature, which the engine doesn't give out. Most keys
/// make another one each time, so signing again wouldn't show it.
struct Watched {
    key: Arc<dyn Signer>,
    last: Mutex<Option<DeviceSignature>>,
}

impl Signer for Watched {
    fn algorithm(&self) -> KeyAlgorithm {
        self.key.algorithm()
    }

    fn public_key_der(&self) -> Result<Vec<u8>, SignError> {
        self.key.public_key_der()
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Signed, SignError> {
        let signed = self.key.sign_digest(digest)?;
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(match &signed {
            Signed::EcdsaP256(signature) => signature.to_device_signature(),
            Signed::Rsa2048(signature) => signature.to_device_signature(),
        });
        Ok(signed)
    }

    fn protection(&self) -> KeyProtection {
        self.key.protection()
    }
}

fn line(name: &str, tax: u32, total: &str) -> Result<ReceiptLine, InvalidValue> {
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

/// Issues the receipt, closes the database, and reads the receipt back. The
/// folder has to be empty, and can be deleted afterwards.
///
/// Returns what to show. The signature and public key in it let someone check
/// the signature on another machine.
pub fn run(folder: &Path, key: Arc<dyn Signer>) -> Result<String, CheckError> {
    let database = folder.join("tela.db");
    let id = DeviceId::new(321)?;
    let key = Arc::new(Watched {
        key,
        last: Mutex::default(),
    });
    let total: Cents = "13.55".parse()?;
    let receipt = NewReceipt {
        kind: NewReceiptKind::FiscalInvoice,
        invoice_no: "PHONE-1".parse()?,
        currency: "USD".parse()?,
        prices: LinePrices::TaxInclusive,
        lines: vec![line("Bread", 3, "11.55")?, line("Milk", 1, "2.00")?],
        payments: vec![Payment {
            money_type: MoneyType::Cash,
            amount: total,
        }],
        buyer: None,
    };

    let engine = Engine::open_with_clock(&database, FixedClock)?;
    engine.add_device(id, LastNumbers::default())?;
    let device = engine.device(id, key.clone())?;
    device.save_config(CONFIG)?;
    device.open_day()?;
    let signed = device.submit(&"phone-check".parse()?, &receipt)?;
    drop((device, engine));

    let engine = Engine::open_with_clock(&database, FixedClock)?;
    let device = engine.device(id, key.clone())?;
    if device.receipt(signed.global_no)?.as_ref() != Some(&signed) {
        return Err(CheckError::NotSaved);
    }
    let hash = signed.hash.to_string();
    if hash != DESKTOP_HASH {
        return Err(CheckError::DifferentHash(hash));
    }

    // The printed code proves that this is the receipt's own signature.
    let last = key.last.lock().unwrap_or_else(PoisonError::into_inner);
    let signature = last.as_ref().ok_or(CheckError::NotSaved)?;
    if VerificationCode::of(signature) != signed.verification_code {
        return Err(CheckError::NotSaved);
    }
    Ok(format!(
        "Receipt hash, same as on a computer\n{hash}\n\n\
         Verification code\n{}\n\n\
         Signature\n{signature}\n\n\
         Public key\n{}\n\n\
         Built for\n{}",
        signed.verification_code,
        STANDARD.encode(key.public_key_der()?),
        std::env::consts::ARCH,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use tela_fiscal_engine::SoftwareKey;

    /// Written out by hand from section 5.1 of DESIGN.md: device, type,
    /// currency, number, date, total, then each tax line in order of its ID.
    /// 11.55 with 15.5% in it holds 1.55 of tax. Exempt has no percentage.
    const SIGNED_TEXT: &str = concat!(
        "321",
        "FISCALINVOICE",
        "USD",
        "1",
        "2026-12-30T08:00:01",
        "1355",
        "0200",
        "15.501551155",
    );

    #[test]
    fn a_computer_gets_the_hash_that_phones_are_held_to() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(STANDARD.encode(Sha256::digest(SIGNED_TEXT)), DESKTOP_HASH);

        let folder = std::env::temp_dir().join(format!("tela-ffi-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let key = SoftwareKey::create(&folder.join("device-key"), "a throwaway key")?;
        let report = run(&folder, Arc::new(key));
        std::fs::remove_dir_all(&folder)?;
        assert!(report?.contains(DESKTOP_HASH));
        Ok(())
    }
}
