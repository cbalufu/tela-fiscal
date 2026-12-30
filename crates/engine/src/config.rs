//! Reading FDMS's getConfig response (§4.4).

use serde::Deserialize;
use serde_json::value::RawValue;
use tela_fiscal_core::{ApplicableTax, FiscalConfig, LocalDate, LocalDateTime, TaxId};

/// What the engine uses from a getConfig response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceConfig {
    /// What receipts are checked against.
    pub fiscal: FiscalConfig,
    /// `taxPayerDayMaxHrs`: the longest a fiscal day may last.
    pub day_max_hours: u32,
    /// `taxpayerDayEndNotificationHrs`: how long before that to warn people.
    pub day_warn_hours: u32,
    /// The start of every QR code.
    pub qr_url: String,
    /// When the device certificate expires.
    pub certificate_valid_till: LocalDateTime,
}

/// A getConfig response that Tela can't work with.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// It isn't in the form the spec describes. Says where, never what.
    #[error("the FDMS config can't be read: {0}")]
    Unreadable(String),
    /// ZIMRA has set the device to offline mode.
    #[error("the device is set to {0} mode, and Tela only supports Online")]
    Mode(String),
}

// The names follow ZIMRA's Swagger file. The spec calls two of them
// taxValidFrom and taxValidTill, so those are read as well.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    #[serde(rename = "taxPayerTIN")]
    tin: String,
    vat_number: Option<String>,
    device_operating_mode: String,
    #[serde(rename = "taxPayerDayMaxHrs")]
    day_max_hours: u32,
    #[serde(rename = "taxpayerDayEndNotificationHrs")]
    day_warn_hours: Option<u32>,
    applicable_taxes: Vec<Tax>,
    certificate_valid_till: String,
    qr_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tax {
    #[serde(rename = "taxID")]
    id: u32,
    tax_percent: Option<Box<RawValue>>,
    #[serde(alias = "taxValidFrom")]
    valid_from: String,
    #[serde(alias = "taxValidTill")]
    valid_till: Option<String>,
}

impl DeviceConfig {
    /// Reads the JSON that FDMS returned.
    pub fn from_response(json: &str) -> Result<Self, ConfigError> {
        let unreadable = |what: &str| ConfigError::Unreadable(what.to_owned());
        let response: Response = serde_json::from_str(json).map_err(|error| {
            // serde_json's own message can quote the value it choked on.
            let (line, column) = (error.line(), error.column());
            ConfigError::Unreadable(format!("line {line}, column {column}"))
        })?;
        if response.device_operating_mode != "Online" {
            return Err(ConfigError::Mode(response.device_operating_mode));
        }
        let taxes = response
            .applicable_taxes
            .into_iter()
            .map(|tax| {
                Some(ApplicableTax {
                    id: TaxId::new(tax.id).ok()?,
                    percent: match tax.tax_percent {
                        Some(percent) => Some(percent.get().parse().ok()?),
                        None => None,
                    },
                    valid_from: date(&tax.valid_from)?,
                    valid_till: match tax.valid_till {
                        Some(till) => Some(date(&till)?),
                        None => None,
                    },
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| unreadable("applicableTaxes"))?;
        if response.qr_url.trim().is_empty() {
            return Err(unreadable("qrUrl"));
        }
        Ok(Self {
            fiscal: FiscalConfig {
                seller_tin: response.tin,
                vat_payer: response.vat_number.is_some_and(|no| !no.trim().is_empty()),
                taxes,
            },
            day_max_hours: response.day_max_hours,
            // FDMS always sends it. A warning isn't worth refusing the config for.
            day_warn_hours: response.day_warn_hours.unwrap_or(2),
            qr_url: response.qr_url,
            certificate_valid_till: date_time(&response.certificate_valid_till)
                .ok_or_else(|| unreadable("certificateValidTill"))?,
        })
    }
}

/// The date part of `2026-12-30` or `2026-12-30T00:00:00`.
fn date(s: &str) -> Option<LocalDate> {
    s.split('T').next()?.parse().ok()
}

/// A date and time, less any fraction of a second. A date alone lasts all day.
fn date_time(s: &str) -> Option<LocalDateTime> {
    if s.contains('T') {
        s.split('.').next()?.parse().ok()
    } else {
        format!("{s}T23:59:59").parse().ok()
    }
}
