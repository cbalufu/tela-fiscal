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

/// FDMS's own word on a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) day: FdmsDay,
    pub(crate) last_day_no: Option<FiscalDayNo>,
    pub(crate) last_global_no: Option<ReceiptGlobalNo>,
    pub(crate) closing_error: Option<String>,
    /// The answer as it came.
    pub(crate) body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum FdmsDay {
    #[serde(rename = "FiscalDayClosed")]
    Closed,
    #[serde(rename = "FiscalDayOpened")]
    Opened,
    #[serde(rename = "FiscalDayCloseInitiated")]
    CloseInitiated,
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
    let code = serde_json::from_str::<ErrorAnswer>(&body)
        .ok()
        .and_then(|answer| answer.error_code)
        .unwrap_or_default();
    Ok(Err(Refusal {
        operation: request.operation,
        status,
        code,
        body,
    }))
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
pub(crate) fn status(fdms: &dyn Fdms, device: DeviceId) -> Result<Status, EngineError> {
    let request = FdmsRequest {
        device,
        operation: "GetStatus",
        body: None,
    };
    let body = call(fdms, &request)??;
    let answer: StatusAnswer =
        serde_json::from_str(&body).map_err(|_| EngineError::UnreadableAnswer("GetStatus"))?;
    Ok(Status {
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
