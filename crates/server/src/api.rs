//! HTTP in front of the shared service: who may call it, and the keys it uses.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

use subtle::ConstantTimeEq;
use tela_fiscal_engine::SoftwareKey;
use tela_fiscal_engine::core::{DeviceId, Signer};
use tela_fiscal_service::{Answer, ApiError, Call, Code, Keys, Result, Service};
use zeroize::Zeroizing;

use crate::files::without_mark;
use crate::http::{self, Request};
use crate::keys::{self, KeyStore, key_file};

/// The keys of the devices in Tela's folder.
pub(crate) struct KeyFiles {
    pub(crate) folder: PathBuf,
    /// Opens the keys in files, and protects new ones. Not there if no key
    /// needs it.
    pub(crate) passphrase: Option<Zeroizing<String>>,
    /// Where the keys of new devices go.
    pub(crate) new_keys: KeyStore,
}

impl KeyFiles {
    fn passphrase(&self) -> std::io::Result<Zeroizing<String>> {
        self.passphrase.clone().ok_or_else(|| {
            std::io::Error::other("Tela was started without a passphrase; start it again")
        })
    }
}

fn unusable(error: impl ToString) -> ApiError {
    ApiError::new(Code::KeyFileUnusable, error.to_string())
}

impl Keys for KeyFiles {
    fn open(&self, device: DeviceId) -> Result<Option<Arc<dyn Signer>>> {
        let path = key_file(&self.folder, device);
        if !path.exists() {
            return Ok(None);
        }
        let key = keys::open(&path, || self.passphrase());
        key.map(Some).map_err(unusable)
    }

    fn create(&self, device: DeviceId) -> Result<Arc<dyn Signer>> {
        let path = key_file(&self.folder, device);
        match self.new_keys {
            KeyStore::Tpm => keys::create_in_tpm(&path, device).map_err(unusable),
            KeyStore::File => {
                let passphrase = self.passphrase().map_err(unusable)?;
                Ok(Arc::new(SoftwareKey::create(&path, &passphrase)?))
            }
        }
    }
}

/// Answers calls until the process ends. Each one needs the token.
pub(crate) fn listen(
    service: Arc<Service>,
    listener: &TcpListener,
    token: Zeroizing<String>,
) -> std::io::Result<()> {
    let port = listener.local_addr()?.port();
    http::serve(listener, move |request, reply| {
        if let Err(code) = admit(request, port, &token) {
            return reply(Answer::from(ApiError::from(code)));
        }
        let call = Call {
            method: &request.method,
            path: &request.path,
            idempotency_key: request.header("idempotency-key"),
            body: without_mark(&request.body),
        };
        service.answer(&call, reply);
    });
    Ok(())
}

/// Lets in only programs that have the token, and never a web page.
fn admit(request: &Request, port: u16, token: &str) -> std::result::Result<(), Code> {
    // A web page can point a name of its own at this machine, but the
    // browser still sends that name.
    let host = request.header("host").unwrap_or_default();
    let (name, given) = host.rsplit_once(':').unwrap_or((host, "80"));
    let here = name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost");
    if !here || given.parse() != Ok(port) {
        return Err(Code::HostNotAllowed);
    }
    if request.header("origin").is_some() {
        return Err(Code::OriginNotAllowed);
    }
    let given = request
        .header("authorization")
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim())
        .unwrap_or_default();
    if bool::from(given.as_bytes().ct_eq(token.as_bytes())) {
        Ok(())
    } else {
        Err(Code::Unauthorized)
    }
}
