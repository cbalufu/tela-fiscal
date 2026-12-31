//! The services that are open in this process. Kotlin holds a number for each,
//! never a pointer.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use serde_json::json;
use tela_fiscal_engine::{Engine, Environment, OpenError, Server};
use tela_fiscal_service::{Call, Service, Settings};

/// Why Kotlin gets an exception instead of an answer.
#[derive(Debug)]
pub(crate) struct Failed(String);

impl core::fmt::Display for Failed {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

impl From<&str> for Failed {
    fn from(why: &str) -> Self {
        Self(why.to_owned())
    }
}

impl From<OpenError> for Failed {
    fn from(error: OpenError) -> Self {
        Self(error.to_string())
    }
}

impl From<jni::errors::Error> for Failed {
    fn from(error: jni::errors::Error) -> Self {
        Self(error.to_string())
    }
}

/// `None` once it is closed.
type Slot = Arc<RwLock<Option<Arc<Service>>>>;

struct Open {
    last: i64,
    slots: BTreeMap<i64, Slot>,
}

static OPEN: Mutex<Open> = Mutex::new(Open {
    last: 0,
    slots: BTreeMap::new(),
});

fn all() -> MutexGuard<'static, Open> {
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens the records in this folder, and returns the service's number.
pub(crate) fn open(folder: &Path, settings: Settings) -> Result<i64, Failed> {
    let engine = Engine::open(folder.join("tela.db"))?;
    // The receiver isn't needed: the app learns the same from `restart_needed`.
    let (service, _) =
        Service::start(engine, settings).map_err(|error| Failed(error.to_string()))?;
    let mut open = all();
    let number = open.last.checked_add(1).ok_or("opened too often")?;
    open.last = number;
    let slot = Arc::new(RwLock::new(Some(service)));
    open.slots.insert(number, slot);
    Ok(number)
}

/// Makes one call, and returns its status and answer as one piece of JSON.
pub(crate) fn call(number: i64, call: &Call<'_>) -> Result<String, Failed> {
    const CLOSED: &str = "Tela is closed";
    let slot = all().slots.get(&number).cloned().ok_or(CLOSED)?;
    // Held until the answer is there, so that closing waits for it.
    let service = slot.read().unwrap_or_else(PoisonError::into_inner);
    let service = service.as_ref().ok_or(CLOSED)?;
    let mut answer = None;
    service.answer(call, |given| answer = Some(given));
    let answer = answer.ok_or("no answer")?;
    Ok(json!({"status": answer.status, "body": answer.body}).to_string())
}

/// Closes the service, and returns once its records can be opened again. Doing it
/// twice is harmless.
pub(crate) fn close(number: i64) {
    let Some(slot) = all().slots.remove(&number) else {
        return;
    };
    let service = slot.write().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(service) = service {
        service.close();
    }
}

/// ZIMRA's test system, or a stand-in for it on this phone.
pub(crate) fn server(stand_in: Option<(String, String)>) -> Result<Server, Failed> {
    match stand_in {
        None => Ok(Environment::Test.into()),
        Some((address, root)) => Server::stand_in(&address, &root)
            .ok_or_else(|| "the stand-in has to be at https://localhost, with a port".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tela_fiscal_engine::core::{DeviceId, Signer};
    use tela_fiscal_service::Keys;

    struct NoKeys;

    impl Keys for NoKeys {
        fn open(&self, _: DeviceId) -> tela_fiscal_service::Result<Option<Arc<dyn Signer>>> {
            Ok(None)
        }

        fn create(&self, _: DeviceId) -> tela_fiscal_service::Result<Arc<dyn Signer>> {
            Err(tela_fiscal_service::Code::KeyFileUnusable.into())
        }
    }

    #[test]
    fn a_closed_service_takes_no_calls_and_frees_its_records() -> Result<(), Failed> {
        let folder = std::env::temp_dir().join(format!("tela-library-{}", std::process::id()));
        std::fs::create_dir_all(&folder).map_err(|error| Failed(error.to_string()))?;
        let start = || {
            let settings = Settings {
                server: server(None)?,
                keys: Box::new(NoKeys),
                log: Arc::new(|_| {}),
            };
            open(&folder, settings)
        };
        let health = Call {
            method: "GET",
            path: "/v1/health",
            idempotency_key: None,
            body: b"",
        };

        let first = start()?;
        assert!(call(first, &health)?.contains(r#""status":200"#));
        assert!(start().is_err());
        close(first);
        close(first);
        assert!(call(first, &health).is_err());

        let second = start()?;
        // The old number never comes to mean the new service.
        assert_ne!(first, second);
        close(second);
        std::fs::remove_dir_all(&folder).map_err(|error| Failed(error.to_string()))
    }

    #[test]
    fn only_this_phone_can_stand_in_for_zimra() {
        let elsewhere = ("https://example.com:443".to_owned(), String::new());
        assert!(server(Some(elsewhere)).is_err());
    }
}
