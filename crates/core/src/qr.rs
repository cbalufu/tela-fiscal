//! The QR code and printed verification code (§11).

use core::fmt;

use md5::{Digest, Md5};

use crate::signature::DeviceSignature;
use crate::types::{DeviceId, LocalDateTime, ReceiptGlobalNo};

/// The 16 characters a customer can type in to check a receipt.
///
/// Displays as printed on the receipt: `4C8B-E276-6333-0417`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct VerificationCode([u8; 8]);

impl VerificationCode {
    /// The first half of the MD5 of the signature bytes. The spec says
    /// "hexadecimal format", but the bytes themselves are what match a receipt
    /// published from test mode; see `vectors/README.md`.
    pub fn of(signature: &DeviceSignature) -> Self {
        let digest: [u8; 16] = Md5::digest(signature.as_bytes()).into();
        let [a, b, c, d, e, f, g, h, ..] = digest;
        Self([a, b, c, d, e, f, g, h])
    }

    /// The code without dashes, as it appears in the QR code.
    pub fn compact(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02X}")).collect()
    }
}

impl fmt::Display for VerificationCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g, h, i] = self.0;
        write!(
            f,
            "{a:02X}{b:02X}-{c:02X}{d:02X}-{e:02X}{g:02X}-{h:02X}{i:02X}"
        )
    }
}

impl fmt::Debug for VerificationCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VerificationCode({self})")
    }
}

/// The text to put in a receipt's QR code. `qr_url` comes from the FDMS config.
pub fn receipt_qr_url(
    qr_url: &str,
    device_id: DeviceId,
    date: LocalDateTime,
    global_no: ReceiptGlobalNo,
    code: VerificationCode,
) -> String {
    format!(
        "{}/{:010}{}{:010}{}",
        qr_url.trim_end_matches('/'),
        device_id.get(),
        date.date().qr_format(),
        global_no.get(),
        code.compact(),
    )
}
