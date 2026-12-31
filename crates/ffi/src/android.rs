//! What Kotlin can call. See `TelaCheck.kt`.

use std::path::Path;
use std::sync::Arc;

use jni::objects::{JClass, JString};
use jni::{Env, NativeMethod, native_method};

use crate::CheckError;
use crate::keystore::{JKeystoreKey, KeystoreKey};

// Exports the function under the name that Java looks for. A panic or an error
// becomes a RuntimeException.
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
