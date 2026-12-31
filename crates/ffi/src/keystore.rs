//! Signing with a key in the Android Keystore. See `KeystoreKey.kt`.

use jni::refs::Global;
use jni::{Env, JavaVM, bind_java_type};
use tela_fiscal_engine::core::{
    EcdsaSignature, KeyAlgorithm, KeyProtection, SignError, Signed, Signer,
};

bind_java_type! {
    pub(crate) JKeystoreKey => "zw.tela.KeystoreKey",
    methods {
        fn public_key() -> jbyte[],
        fn is_in_hardware() -> jboolean,
        fn sign(digest: jbyte[]) -> jbyte[],
    }
}

/// A `zw.tela.KeystoreKey`, for as long as this exists.
pub(crate) struct KeystoreKey {
    vm: JavaVM,
    key: Global<JKeystoreKey<'static>>,
    public_key: Vec<u8>,
    protection: KeyProtection,
}

impl KeystoreKey {
    pub(crate) fn new(env: &mut Env<'_>, key: &JKeystoreKey<'_>) -> jni::errors::Result<Self> {
        // Looks the class up, which only works on a thread that Java started. After
        // this, `sign` works on any thread.
        let public_key = key.public_key(env)?;
        Ok(Self {
            vm: env.get_java_vm()?,
            key: env.new_global_ref(key)?,
            public_key: env.convert_byte_array(&public_key)?,
            protection: if key.is_in_hardware(env)? {
                KeyProtection::Hardware
            } else {
                KeyProtection::Software
            },
        })
    }
}

impl Signer for KeystoreKey {
    fn algorithm(&self) -> KeyAlgorithm {
        KeyAlgorithm::EcdsaP256
    }

    fn public_key_der(&self) -> Result<Vec<u8>, SignError> {
        Ok(self.public_key.clone())
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Signed, SignError> {
        // The engine also signs on threads of its own, which Java doesn't know yet.
        let signature = self.vm.attach_current_thread(|env| {
            let digest = env.byte_array_from_slice(digest)?;
            let signature = self.key.sign(env, &digest)?;
            env.convert_byte_array(&signature)
        });
        let signature = signature.map_err(|error| SignError::KeyStore(explained(error)))?;
        EcdsaSignature::from_der(&signature).map(Signed::EcdsaP256)
    }

    fn protection(&self) -> KeyProtection {
        self.protection
    }
}

/// The error without Java's stack trace, which runs over many lines.
pub(crate) fn explained(error: jni::errors::Error) -> String {
    match error {
        jni::errors::Error::CaughtJavaException { name, msg, .. } => format!("{name}: {msg}"),
        error => error.to_string(),
    }
}
