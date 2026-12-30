//! Choosing the date a receipt is signed with.

use crate::types::LocalDateTime;

/// How far a receipt may be dated ahead of the clock to stay after the one
/// before it. Beyond this the date would no longer be a true record.
pub const MAX_SECONDS_AHEAD: i64 = 60;

/// The clock is too far behind the last receipt to date another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the clock says {now}, but the last receipt is dated {previous}; check the clock")]
pub struct ClockBehind {
    /// The time that was given.
    pub now: LocalDateTime,
    /// The date of the last receipt.
    pub previous: LocalDateTime,
}

/// The date to sign a receipt with, given the time now and the date of the
/// device's last receipt.
///
/// FDMS rule RCPT030 wants every date to be later than the last, and dates hold
/// only whole seconds, so a second receipt in the same second would be Red. It
/// is dated one second on instead, up to [`MAX_SECONDS_AHEAD`].
///
/// `previous` is the last receipt of the device, not of the day: FDMS compares
/// across fiscal days.
pub fn receipt_date(
    now: LocalDateTime,
    previous: Option<LocalDateTime>,
) -> Result<LocalDateTime, ClockBehind> {
    let Some(previous) = previous else {
        return Ok(now);
    };
    if now > previous {
        return Ok(now);
    }
    previous
        .next_second()
        .filter(|date| date.seconds_since(now) <= MAX_SECONDS_AHEAD)
        .ok_or(ClockBehind { now, previous })
}
