//! What closing a fiscal day signs (§13.3.1).

use core::fmt::Write;

use crate::counters::{CounterKey, DayCounters};
use crate::receipt::{push, push_percent};
use crate::types::{DeviceId, FiscalDayNo, FiscalHash, LocalDate};

/// A fiscal day ready to be closed.
///
/// **Provisional for a day with both several currencies and several taxes.**
/// FDMS has accepted this format for simpler days, but whether currency or tax
/// ID sorts first is not settled. See open question 2 in DESIGN.md.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalDay {
    /// The signing device.
    pub device_id: DeviceId,
    /// The day's number.
    pub day_no: FiscalDayNo,
    /// The date the day was opened, even if it closes after midnight.
    pub opened_on: LocalDate,
    /// The day's totals.
    pub counters: DayCounters,
}

impl FiscalDay {
    /// The exact text that is hashed.
    pub fn signing_string(&self) -> String {
        let mut out = String::new();
        push!(out, "{}{}{}", self.device_id, self.day_no, self.opened_on);
        for (key, value) in self.counters.non_zero() {
            match key {
                CounterKey::ByTax {
                    counter,
                    currency,
                    tax_id: _,
                    tax_percent,
                } => {
                    push!(out, "{}{currency}", counter.signing_name());
                    push_percent(&mut out, tax_percent);
                }
                CounterKey::Balance {
                    currency,
                    money_type,
                } => {
                    push!(
                        out,
                        "BALANCEBYMONEYTYPE{currency}{}",
                        money_type.signing_name()
                    );
                }
            }
            push!(out, "{}", value.get());
        }
        out
    }

    /// The hash the device signs to close the day.
    pub fn hash(&self) -> FiscalHash {
        FiscalHash::of(&self.signing_string())
    }
}
