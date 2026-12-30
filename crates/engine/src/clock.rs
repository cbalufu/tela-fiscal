//! Where the engine gets the time.

use std::time::{SystemTime, UNIX_EPOCH};

use tela_fiscal_core::LocalDateTime;

/// Tells the time in Zimbabwe.
pub trait Clock: Send + Sync {
    /// The time now, or `None` if the clock can't be read as a real date.
    fn now(&self) -> Option<LocalDateTime>;
}

/// The machine's own clock. Its time zone setting makes no difference.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Option<LocalDateTime> {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        LocalDateTime::in_zimbabwe(i64::try_from(since.as_secs()).ok()?)
    }
}
