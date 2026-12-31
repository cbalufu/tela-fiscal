//! What to send to whoever helps with a problem.
//!
//! It may end up in a public issue. So it holds nothing about buyers, and
//! nothing that says whose device it is or what was sold.

use std::sync::Arc;

use serde_json::{Value, json};
use tela_fiscal_engine::core::{DeviceId, ReceiptGlobalNo, Signer};
use tela_fiscal_engine::{Clock, Device, Engine, EngineError, SystemClock};

use tela_fiscal_service::ApiError;

/// How many of the latest receipts to include.
const RECEIPTS: u32 = 200;

pub(crate) fn export(
    engine: &Engine,
    id: DeviceId,
    signer: Arc<dyn Signer>,
) -> Result<String, Box<dyn std::error::Error>> {
    let certificate = engine.certificate(id)?.map(|certificate| {
        json!({
            "validTill": certificate.valid_till().to_string(),
            "renewFrom": certificate.renew_from().to_string(),
        })
    });
    // Damaged records are a reason to ask for help, so they don't stop this.
    let records = engine
        .device(id, signer)
        .and_then(|device| records(&device))
        .unwrap_or_else(|error| json!({"problem": ApiError::from(error).to_json()}));
    let export = json!({
        "tela": env!("CARGO_PKG_VERSION"),
        "system": std::env::consts::OS,
        "madeAt": SystemClock.now().map(|now| now.to_string()),
        "certificate": certificate,
        "records": records,
    });
    Ok(serde_json::to_string_pretty(&export)?)
}

fn records(device: &Device) -> Result<Value, EngineError> {
    let standing = device.standing()?;
    let last = standing.last_global_no.map_or(0, ReceiptGlobalNo::get);
    let first = last.saturating_sub(RECEIPTS).saturating_add(1);
    let mut receipts = Vec::new();
    for no in first..=last {
        let Ok(no) = ReceiptGlobalNo::new(no) else {
            continue;
        };
        // Those from before Tela took the device over aren't here.
        let Some(saved) = device.receipt(no)? else {
            continue;
        };
        let problems = saved.fdms.iter().flat_map(|answer| &answer.problems);
        receipts.push(json!({
            "receiptGlobalNo": no.get(),
            "fiscalDayNo": saved.day_no.get(),
            "receiptCounter": saved.counter.get(),
            "receiptDate": saved.date.to_string(),
            "state": saved.state.as_str(),
            "problems": problems
                .map(|problem| json!({"rule": problem.rule, "color": problem.color}))
                .collect::<Vec<_>>(),
        }));
    }
    Ok(json!({
        "day": standing.day.map(|day| json!({
            "fiscalDayNo": day.day_no.get(),
            "state": day.state.as_str(),
            "openedAt": day.opened_at.to_string(),
            "maxHours": day.max_hours,
        })),
        "waiting": standing.waiting,
        "refusedReceiptGlobalNo": standing.refused.map(ReceiptGlobalNo::get),
        "signingBlocked": standing.blocked,
        "receipts": receipts,
    }))
}
