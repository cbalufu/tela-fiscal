//! TLS in which the device's [`Signer`] proves who is calling.

use std::io::{Read, Write};
use std::sync::Arc;

use rustls::client::ResolvesClientCert;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::sign::{CertifiedKey, SigningKey, SingleCertAndKey};
use rustls::version::{TLS12, TLS13};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, SignatureAlgorithm, SignatureScheme,
    StreamOwned, SupportedProtocolVersion,
};
use sha2::{Digest, Sha256};
use tela_fiscal_core::{KeyAlgorithm, Signed, Signer, sign_checked};
use ureq::Error;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, Transport,
    TransportAdapter,
};

use super::certificate::{DeviceCertificate, needs_tls12};
use crate::error::EngineError;

/// For the calls that need no certificate.
pub(super) fn without_certificate(roots: &Arc<RootCertStore>) -> Result<ClientConfig, EngineError> {
    Ok(builder(roots, &[&TLS13, &TLS12])?.with_no_client_auth())
}

pub(super) fn with_certificate(
    roots: &Arc<RootCertStore>,
    certificate: &DeviceCertificate,
    signer: Arc<dyn Signer>,
) -> Result<ClientConfig, EngineError> {
    let versions: &[&SupportedProtocolVersion] = if needs_tls12(signer.algorithm()) {
        &[&TLS12]
    } else {
        &[&TLS13, &TLS12]
    };
    let chain = certificate
        .chain
        .iter()
        .map(|der| CertificateDer::from(der.clone()))
        .collect();
    let key: Arc<dyn SigningKey> = Arc::new(DeviceKey(signer));
    let resolver: Arc<dyn ResolvesClientCert> =
        Arc::new(SingleCertAndKey::from(CertifiedKey::new(chain, key)));
    Ok(builder(roots, versions)?.with_client_cert_resolver(resolver))
}

fn builder(
    roots: &Arc<RootCertStore>,
    versions: &[&'static SupportedProtocolVersion],
) -> Result<rustls::ConfigBuilder<ClientConfig, rustls::client::WantsClientCert>, EngineError> {
    Ok(
        ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_protocol_versions(versions)
            .map_err(|error| EngineError::NoAnswer(error.to_string()))?
            .with_root_certificates(Arc::clone(roots)),
    )
}

/// Lets rustls sign with a [`Signer`].
#[derive(Clone)]
struct DeviceKey(Arc<dyn Signer>);

impl DeviceKey {
    fn kind(&self) -> (SignatureScheme, SignatureAlgorithm) {
        match self.0.algorithm() {
            KeyAlgorithm::EcdsaP256 => (
                SignatureScheme::ECDSA_NISTP256_SHA256,
                SignatureAlgorithm::ECDSA,
            ),
            KeyAlgorithm::Rsa2048 => (SignatureScheme::RSA_PKCS1_SHA256, SignatureAlgorithm::RSA),
        }
    }
}

impl core::fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "DeviceKey({})", self.0.algorithm())
    }
}

impl SigningKey for DeviceKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn rustls::sign::Signer>> {
        offered
            .contains(&self.kind().0)
            .then(|| Box::new(self.clone()) as Box<dyn rustls::sign::Signer>)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        self.kind().1
    }
}

impl rustls::sign::Signer for DeviceKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        let digest = Sha256::digest(message).into();
        // TLS always uses DER, whatever FDMS wants for receipts.
        match sign_checked(self.0.as_ref(), &digest) {
            Ok(Signed::EcdsaP256(signature)) => Ok(signature.to_der()),
            Ok(Signed::Rsa2048(signature)) => Ok(signature.to_bytes()),
            Err(error) => Err(rustls::Error::General(error.to_string())),
        }
    }

    fn scheme(&self) -> SignatureScheme {
        self.kind().0
    }
}

/// Wraps a connection in TLS. ureq's own connector only takes a private key
/// that it can read.
#[derive(Debug)]
pub(super) struct TlsConnector(Arc<ClientConfig>);

impl TlsConnector {
    pub(super) fn new(config: ClientConfig) -> Self {
        Self(Arc::new(config))
    }
}

impl<In: Transport> Connector<In> for TlsConnector {
    type Out = Either<In, TlsTransport>;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        let transport = chained.ok_or(Error::ConnectionFailed)?;
        // Only the way to a proxy is not HTTPS, and TLS then goes through it.
        if !details.needs_tls() || transport.is_tls() {
            return Ok(Some(Either::A(transport)));
        }
        let host = details.uri.host().unwrap_or_default().to_owned();
        let host = ServerName::try_from(host).map_err(|_| Error::HostNotFound)?;
        let mut connection = ClientConnection::new(Arc::clone(&self.0), host).map_err(refused)?;
        let mut socket =
            TransportAdapter::new(transport.boxed(), Arc::clone(&details.current_time));
        socket.set_timeout(details.timeout);
        connection.complete_io(&mut socket)?;
        Ok(Some(Either::B(TlsTransport {
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
            stream: StreamOwned::new(connection, socket),
        })))
    }
}

fn refused(error: rustls::Error) -> Error {
    Error::Io(std::io::Error::other(error))
}

pub(super) struct TlsTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl core::fmt::Debug for TlsTransport {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("TlsTransport")
    }
}

impl Transport for TlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        self.stream.get_mut().set_timeout(timeout);
        let output = self.buffers.output().get(..amount).unwrap_or_default();
        self.stream.write_all(output)?;
        // rustls can keep back what the socket didn't take.
        Ok(self.stream.flush()?)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        self.stream.get_mut().set_timeout(timeout);
        let amount = self.stream.read(self.buffers.input_append_buf())?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}
