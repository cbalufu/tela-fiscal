//! Why the API refused, in a form that programs can rely on.

use core::fmt;

use serde_json::{Value, json};
use tela_fiscal_engine::core::{InvalidValue, Problems};
use tela_fiscal_engine::{EngineError, KeyFileError};

use crate::service::Answer;

macro_rules! codes {
    ($($variant:ident $name:literal $status:literal $message:literal,)*) => {
        /// Every `code` that the API can answer with. Released ones never change.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[allow(missing_docs)]
        pub enum Code { $($variant),* }

        impl Code {
            /// All of them, to compare with the OpenAPI file.
            pub const ALL: &[Self] = &[$(Self::$variant),*];

            /// The name that programs see.
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name),* }
            }

            /// The HTTP status that goes with it.
            pub const fn status(self) -> u16 {
                match self { $(Self::$variant => $status),* }
            }

            /// What to say if there is nothing more exact.
            const fn message(self) -> &'static str {
                match self { $(Self::$variant => $message),* }
            }
        }
    };
}

// The message is empty where the engine always has a better one.
codes! {
    BadRequest "bad_request" 400 "the request can't be read",
    InvalidJson "invalid_json" 400 "the body is not the JSON that this call needs",
    InvalidValue "invalid_value" 400 "a value is not allowed",
    IdempotencyKeyMissing "idempotency_key_missing" 400
        "send an Idempotency-Key header, and the same one again when you retry",
    Unauthorized "unauthorized" 401 "send the token from Tela's api-token file, as Authorization: Bearer <token>",
    HostNotAllowed "host_not_allowed" 403 "call Tela as 127.0.0.1 or localhost, with its port",
    OriginNotAllowed "origin_not_allowed" 403 "web pages can't call Tela",
    NotFound "not_found" 404 "there is no such address",
    DeviceNotFound "device_not_found" 404 "this device is not registered here",
    ReceiptNotFound "receipt_not_found" 404 "there is no receipt with this number",
    MethodNotAllowed "method_not_allowed" 405 "this address needs another method",
    RequestTimeout "request_timeout" 408 "the request took too long to arrive",
    TooLarge "too_large" 413 "the request is too large",
    TaxpayerNotConfirmed "taxpayer_not_confirmed" 409
        "check who the device belongs to, then repeat the call with their TIN as taxpayerTin",
    DeviceExists "device_exists" 409 "this device is registered here already",
    DayOpenAtFdms "day_open_at_fdms" 409 "",
    NoConfig "no_config" 409 "",
    DayAlreadyOpen "day_already_open" 409 "",
    NoOpenDay "no_open_day" 409 "",
    DayClosing "day_closing" 409 "",
    DayCloseFailed "day_close_failed" 409
        "FDMS found a mistake in the close; the day takes receipts again and can be closed again",
    NotAllSent "not_all_sent" 409 "",
    SigningBlocked "signing_blocked" 409 "",
    ReceiptNeedsAttention "receipt_needs_attention" 409 "",
    IdempotencyKeyReused "idempotency_key_reused" 409 "",
    InvoiceNoUsed "invoice_no_used" 409 "",
    VatStatusChanged "vat_status_changed" 409 "",
    CertificateExpired "certificate_expired" 409 "",
    ReceiptRefused "receipt_refused" 422 "",
    OriginalNotFound "original_not_found" 422 "",
    OriginalIsNote "original_is_note" 422 "",
    SigningFailed "signing_failed" 500 "",
    KeyFileUnusable "key_file_unusable" 500 "",
    RecordsDamaged "records_damaged" 500 "",
    DatabaseFailed "database_failed" 500 "",
    Internal "internal" 500 "",
    FdmsRefused "fdms_refused" 502 "",
    FdmsUnreadable "fdms_unreadable" 502 "",
    ClockWrong "clock_wrong" 503 "",
    TooBusy "too_busy" 503 "too many connections are open; try again shortly",
    RestartNeeded "restart_needed" 503 "",
    FdmsNoAnswer "fdms_no_answer" 504 "",
}

/// One refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// What programs go by.
    pub code: Code,
    /// What people read.
    pub message: String,
    /// More fields for the answer, such as the FDMS rule.
    pub details: Vec<(&'static str, Value)>,
}

impl ApiError {
    /// A refusal with its own message.
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: Vec::new(),
        }
    }

    /// Adds a field to the answer.
    pub fn with(mut self, name: &'static str, value: Value) -> Self {
        self.details.push((name, value));
        self
    }

    /// Whether the engine has to be opened again before anything else works.
    pub fn is_fatal(&self) -> bool {
        self.code == Code::RestartNeeded
    }

    /// The body of the answer.
    pub fn to_json(&self) -> Value {
        let mut body = json!({"code": self.code.as_str(), "message": self.message});
        for (name, value) in &self.details {
            if let Some(body) = body.as_object_mut() {
                body.insert((*name).to_owned(), value.clone());
            }
        }
        body
    }
}

impl From<Code> for ApiError {
    fn from(code: Code) -> Self {
        Self::new(code, code.message())
    }
}

impl From<ApiError> for Answer {
    fn from(error: ApiError) -> Self {
        Self {
            status: error.code.status(),
            body: error.to_json(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

impl From<InvalidValue> for ApiError {
    fn from(error: InvalidValue) -> Self {
        Self::new(Code::InvalidValue, error.to_string())
    }
}

impl From<KeyFileError> for ApiError {
    fn from(error: KeyFileError) -> Self {
        Self::new(Code::KeyFileUnusable, error.to_string())
    }
}

fn problems(problems: &Problems) -> Value {
    let one = |problem: &tela_fiscal_engine::core::Problem| {
        let mut one = json!({"message": problem.to_string()});
        if let (Some(rule), Some(one)) = (problem.rule(), one.as_object_mut()) {
            one.insert("rule".to_owned(), rule.into());
        }
        one
    };
    problems.as_slice().iter().map(one).collect()
}

impl From<EngineError> for ApiError {
    fn from(error: EngineError) -> Self {
        let code = match &error {
            EngineError::UnknownDevice(_) | EngineError::NotRegistered(_) => Code::DeviceNotFound,
            EngineError::DeviceExists(_) => Code::DeviceExists,
            EngineError::DayOpenAtFdms => Code::DayOpenAtFdms,
            EngineError::NoConfig => Code::NoConfig,
            EngineError::DayAlreadyOpen => Code::DayAlreadyOpen,
            EngineError::NoOpenDay => Code::NoOpenDay,
            EngineError::DayClosing => Code::DayClosing,
            EngineError::NotAllSent => Code::NotAllSent,
            EngineError::Blocked(_) => Code::SigningBlocked,
            EngineError::NoAnswer(_) => Code::FdmsNoAnswer,
            EngineError::FdmsRefused { .. } => Code::FdmsRefused,
            EngineError::Certificate(_)
            | EngineError::Config(_)
            | EngineError::UnreadableAnswer(_) => Code::FdmsUnreadable,
            EngineError::NeedsAttention(_) => Code::ReceiptNeedsAttention,
            EngineError::KeyReused => Code::IdempotencyKeyReused,
            EngineError::Refused(_) => Code::ReceiptRefused,
            EngineError::InvoiceNoUsed(_) => Code::InvoiceNoUsed,
            EngineError::OriginalNotFound(_) => Code::OriginalNotFound,
            EngineError::OriginalIsNote(_) => Code::OriginalIsNote,
            EngineError::VatStatusChanged => Code::VatStatusChanged,
            EngineError::CertificateExpired => Code::CertificateExpired,
            EngineError::NoClock | EngineError::ClockBehind(_) | EngineError::ClockAhead(_) => {
                Code::ClockWrong
            }
            EngineError::Sign(_) => Code::SigningFailed,
            EngineError::ChainBroken { .. } => Code::RecordsDamaged,
            EngineError::LockLost | EngineError::SaveUncertain(_) | EngineError::Stopped => {
                Code::RestartNeeded
            }
            EngineError::Storage(_) => Code::DatabaseFailed,
            _ => Code::Internal,
        };
        let api = Self::new(code, error.to_string());
        match &error {
            EngineError::Refused(found) => api.with("problems", problems(found)),
            EngineError::InvoiceNoUsed(_) => api.with("rule", "RCPT013".into()),
            EngineError::OriginalNotFound(_) => api.with("rule", "RCPT032".into()),
            EngineError::NeedsAttention(no) => api.with("receiptGlobalNo", no.get().into()),
            EngineError::FdmsRefused { status, code, .. } => api
                .with("fdmsStatus", (*status).into())
                .with("fdmsCode", code.as_str().into()),
            _ => api,
        }
    }
}
