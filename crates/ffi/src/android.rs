//! What Kotlin can call. See `Native.kt` and `TelaCheck.kt`.

use std::path::Path;
use std::sync::Arc;

use jni::objects::{JClass, JString};
use jni::refs::Reference;
use jni::sys::jlong;
use jni::{Env, NativeMethod, native_method};
use tela_fiscal_service::{Call, Settings};
use zeroize::Zeroizing;

use crate::CheckError;
use crate::host::{Host, JHost};
use crate::keystore::{JKeystoreKey, KeystoreKey};
use crate::library::{self, Failed};

// Each of these exports a function under the name that Java looks for. A panic or an
// error becomes a RuntimeException.
const _: NativeMethod = native_method! {
    java_type = "zw.tela.check.TelaCheck",
    type_map = { JKeystoreKey => zw.tela.KeystoreKey },
    static extern fn run(folder: JString, key: JKeystoreKey) -> JString,
};

fn run<'local>(
    env: &mut Env<'local>,
    _class: JClass<'local>,
    folder: JString<'local>,
    key: JKeystoreKey<'local>,
) -> Result<JString<'local>, CheckError> {
    let folder = folder.try_to_string(env)?;
    let key = Arc::new(KeystoreKey::new(env, &key)?);
    // On a thread that Java didn't start, as sending does.
    let report = std::thread::spawn(move || crate::run(Path::new(&folder), key))
        .join()
        .map_err(|_| CheckError::Crashed)??;
    Ok(JString::from_str(env, report)?)
}

const _: NativeMethod = native_method! {
    java_type = "zw.tela.Native",
    type_map = { JHost => zw.tela.Host },
    static extern fn open(host: JHost, folder: JString, address: JString, root: JString) -> jlong,
};

const _: NativeMethod = native_method! {
    java_type = "zw.tela.Native",
    static extern fn call(
        tela: jlong,
        method: JString,
        path: JString,
        key: JString,
        body: JString,
    ) -> JString,
};

const _: NativeMethod = native_method! {
    java_type = "zw.tela.Native",
    static extern fn close(tela: jlong),
};

fn open<'local>(
    env: &mut Env<'local>,
    _class: JClass<'local>,
    host: JHost<'local>,
    folder: JString<'local>,
    address: JString<'local>,
    root: JString<'local>,
) -> Result<jlong, Failed> {
    let host = Host::new(env, &host)?;
    let folder = folder.try_to_string(env)?;
    let stand_in = optional(env, &address)?.zip(optional(env, &root)?);
    let log = host.clone();
    let settings = Settings {
        server: library::server(stand_in)?,
        keys: Box::new(host),
        log: Arc::new(move |text| log.log(text)),
    };
    library::open(Path::new(&folder), settings)
}

fn call<'local>(
    env: &mut Env<'local>,
    _class: JClass<'local>,
    tela: jlong,
    method: JString<'local>,
    path: JString<'local>,
    key: JString<'local>,
    body: JString<'local>,
) -> Result<JString<'local>, Failed> {
    let (method, path) = (method.try_to_string(env)?, path.try_to_string(env)?);
    let key = optional(env, &key)?;
    // It can hold an activation key.
    let body = Zeroizing::new(optional(env, &body)?.unwrap_or_default());
    let call = Call {
        method: &method,
        path: &path,
        idempotency_key: key.as_deref(),
        body: body.as_bytes(),
    };
    Ok(JString::from_str(env, library::call(tela, &call)?)?)
}

fn close<'local>(
    _env: &mut Env<'local>,
    _class: JClass<'local>,
    tela: jlong,
) -> Result<(), Failed> {
    library::close(tela);
    Ok(())
}

/// The text, or `None` for Java's null.
fn optional(env: &Env<'_>, text: &JString<'_>) -> jni::errors::Result<Option<String>> {
    if text.is_null() {
        return Ok(None);
    }
    text.try_to_string(env).map(Some)
}
