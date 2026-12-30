//! What FDMS is asked, and reading what it answers (§4 and §8).

use serde::Deserialize;
use tela_fiscal_core::{DeviceId, FiscalDayNo, ReceiptGlobalNo};

use crate::error::EngineError;
use crate::receipt::{Acknowledgement, FdmsProblem};

/// One call to FDMS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FdmsRequest<'a> {
    /// The device it is about.
    pub device: DeviceId,
    /// Such as `SubmitReceipt`.
    pub operation: &'static str,
    /// The JSON to post, byte for byte. A request without one is a GET.
    pub body: Option<&'a str>,
}

impl FdmsRequest<'_> {
    /// The path after the server's address.
    pub fn path(&self) -> String {
        format!("/Device/v1/{}/{}", self.device, self.operation)
    }
}

/// What came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdmsAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The whole body.
    pub body: String,
}

/// A connection to FDMS. It must give up on its own: FDMS says a call can take
/// 30 seconds.
pub trait Fdms: Send + Sync {
    /// Makes one call. The error says why there was no whole answer, which
    /// doesn't mean that FDMS did nothing.
    fn call(&self, request: &FdmsRequest<'_>) -> Result<FdmsAnswer, String>;
}

/// FDMS's own word on a device (§4.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdmsStatus {
    /// The state of the last fiscal day.
    pub day: FdmsDay,
    /// Its number. `None` for a device that never opened one.
    pub last_day_no: Option<FiscalDayNo>,
    /// The last receipt's number. FDMS can report a lower one than it has after
    /// a day was closed by hand.
    pub last_global_no: Option<ReceiptGlobalNo>,
    /// Why the last close failed, such as `CountersMismatch`.
    pub closing_error: Option<String>,
    /// The answer as it came.
    pub(crate) body: String,
}

/// The state of a fiscal day at FDMS (§3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum FdmsDay {
    /// A new day can be opened.
    #[serde(rename = "FiscalDayClosed")]
    Closed,
    /// It takes receipts.
    #[serde(rename = "FiscalDayOpened")]
    Opened,
    /// FDMS is checking the close.
    #[serde(rename = "FiscalDayCloseInitiated")]
    CloseInitiated,
    /// FDMS found a mistake in the close.
    #[serde(rename = "FiscalDayCloseFailed")]
    CloseFailed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusAnswer {
    fiscal_day_status: FdmsDay,
    last_fiscal_day_no: Option<u32>,
    last_receipt_global_no: Option<u32>,
    fiscal_day_closing_error_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptAnswer {
    #[serde(rename = "receiptID")]
    receipt_id: i64,
    validation_errors: Option<Vec<ValidationError>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidationError {
    validation_error_code: String,
    validation_error_color: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenDayAnswer {
    fiscal_day_no: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErrorAnswer {
    error_code: Option<String>,
}

/// An answer other than success.
pub(crate) struct Refusal {
    operation: &'static str,
    pub(crate) status: u16,
    pub(crate) code: String,
    pub(crate) body: String,
}

impl From<Refusal> for EngineError {
    fn from(refusal: Refusal) -> Self {
        Self::FdmsRefused {
            operation: refusal.operation,
            status: refusal.status,
            code: refusal.code,
        }
    }
}

/// Makes a call. The outer error is no answer, and the inner one a refusal.
pub(crate) fn call(
    fdms: &dyn Fdms,
    request: &FdmsRequest<'_>,
) -> Result<Result<String, Refusal>, EngineError> {
    let FdmsAnswer { status, body } = fdms.call(request).map_err(EngineError::NoAnswer)?;
    if (200..300).contains(&status) {
        return Ok(Ok(body));
    }
    Ok(Err(Refusal {
        operation: request.operation,
        status,
        code: error_code(&body),
        body,
    }))
}

/// FDMS's code for a refusal, such as `FISC01`, or nothing if it gave none.
///
/// It belongs in `errorCode`, but the maintainer's earlier client has seen it
/// under another name, and only inside the text.
fn error_code(body: &str) -> String {
    let answer = serde_json::from_str::<ErrorAnswer>(body).ok();
    if let Some(code) = answer.and_then(|answer| answer.error_code)
        && !code.is_empty()
    {
        return code;
    }
    // Whole words only: `RCPT02` refuses a receipt, and `RCPT020` is a rule.
    body.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|word| {
            ["DEV", "FISC", "RCPT"].iter().any(|kind| {
                word.strip_prefix(kind)
                    .is_some_and(|no| no.len() == 2 && no.bytes().all(|b| b.is_ascii_digit()))
            })
        })
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn acknowledgement(body: &str) -> Option<Acknowledgement> {
    let answer: ReceiptAnswer = serde_json::from_str(body).ok()?;
    Some(Acknowledgement {
        receipt_id: answer.receipt_id,
        problems: answer
            .validation_errors
            .unwrap_or_default()
            .into_iter()
            .map(|error| FdmsProblem {
                rule: error.validation_error_code,
                color: error.validation_error_color,
            })
            .collect(),
    })
}

/// The number of the day that FDMS says it opened.
pub(crate) fn opened_day(body: &str) -> Option<FiscalDayNo> {
    let answer: OpenDayAnswer = serde_json::from_str(body).ok()?;
    FiscalDayNo::new(answer.fiscal_day_no).ok()
}

/// Asks for the day's state and the last numbers.
pub(crate) fn status(fdms: &dyn Fdms, device: DeviceId) -> Result<FdmsStatus, EngineError> {
    let request = FdmsRequest {
        device,
        operation: "GetStatus",
        body: None,
    };
    let body = call(fdms, &request)??;
    let answer: StatusAnswer =
        serde_json::from_str(&body).map_err(|_| EngineError::UnreadableAnswer("GetStatus"))?;
    Ok(FdmsStatus {
        day: answer.fiscal_day_status,
        // A new device has no last numbers. Some servers write that as 0.
        last_day_no: answer
            .last_fiscal_day_no
            .and_then(|no| FiscalDayNo::new(no).ok()),
        last_global_no: answer
            .last_receipt_global_no
            .and_then(|no| ReceiptGlobalNo::new(no).ok()),
        closing_error: answer.fiscal_day_closing_error_code,
        body,
    })
}
