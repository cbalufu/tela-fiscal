//! What Kotlin can call. See `TelaCheck.kt`.

use std::path::Path;

use jni::objects::{JClass, JString};
use jni::{Env, NativeMethod, native_method};

use crate::CheckError;

// Exports the function under the name that Java looks for. A panic or an error
// becomes a RuntimeException.
const _: NativeMethod = native_method! {
    java_type = "zw.tela.check.TelaCheck",
    static extern fn run(folder: JString) -> JString,
};

fn run<'local>(
    env: &mut Env<'local>,
    _class: JClass<'local>,
    folder: JString<'local>,
) -> Result<JString<'local>, CheckError> {
    let folder = folder.try_to_string(env)?;
    let report = crate::run(Path::new(&folder))?;
    Ok(JString::from_str(env, report)?)
}
