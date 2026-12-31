//! What the service needs from the app: signing keys, and a place for messages.
//! See `Host.kt`.

use std::sync::Arc;

use jni::objects::JString;
use jni::refs::{Global, Reference};
use jni::{Env, JavaVM, bind_java_type};
use tela_fiscal_engine::core::{DeviceId, Signer};
use tela_fiscal_service::{ApiError, Code, Keys, Result};

use crate::keystore::{JKeystoreKey, KeystoreKey, explained};

bind_java_type! {
    pub(crate) JHost => "zw.tela.Host",
    type_map = { JKeystoreKey => "zw.tela.KeystoreKey" },
    methods {
        fn open_key(device: jlong) -> JKeystoreKey,
        fn create_key(device: jlong) -> JKeystoreKey,
        fn log(text: JString),
    }
}

/// A `zw.tela.Host`, for as long as this exists.
#[derive(Clone)]
pub(crate) struct Host {
    vm: JavaVM,
    host: Arc<Global<JHost<'static>>>,
}

impl Host {
    pub(crate) fn new(env: &mut Env<'_>, host: &JHost<'_>) -> jni::errors::Result<Self> {
        // Looks the class up, which only works on a thread that Java started. After
        // this, `log` works on any thread.
        JHostAPI::get(env, &jni::refs::LoaderContext::None)?;
        Ok(Self {
            vm: env.get_java_vm()?,
            host: Arc::new(env.new_global_ref(host)?),
        })
    }

    pub(crate) fn log(&self, text: &str) {
        // There is nowhere else to report a message that can't be delivered.
        let _ = self.vm.attach_current_thread(|env| {
            let text = JString::from_str(env, text)?;
            self.host.log(env, &text)
        });
    }
}

fn unusable(error: jni::errors::Error) -> ApiError {
    let why = explained(error);
    ApiError::new(
        Code::KeyFileUnusable,
        format!("the phone's key store failed: {why}"),
    )
}

impl Keys for Host {
    fn open(&self, device: DeviceId) -> Result<Option<Arc<dyn Signer>>> {
        let key = self.vm.attach_current_thread(|env| {
            let key = self.host.open_key(env, device.get().into())?;
            if key.is_null() {
                return Ok(None);
            }
            KeystoreKey::new(env, &key).map(Some)
        });
        Ok(key
            .map_err(unusable)?
            .map(|key| Arc::new(key) as Arc<dyn Signer>))
    }

    fn create(&self, device: DeviceId) -> Result<Arc<dyn Signer>> {
        let key = self.vm.attach_current_thread(|env| {
            let key = self.host.create_key(env, device.get().into())?;
            KeystoreKey::new(env, &key)
        });
        Ok(Arc::new(key.map_err(unusable)?))
    }
}
