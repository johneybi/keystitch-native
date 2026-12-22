//! Mutual TLS for the independent clipboard channel. Devices have self-signed
//! certificates, so identity is the explicitly paired SHA-256 certificate.
use crate::crypto;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
    SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        WebPkiSupportedAlgorithms, ring::default_provider, verify_tls12_signature,
        verify_tls13_signature,
    },
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};
use webrtc_dtls::crypto::Certificate;

pub(super) type Trust = Arc<RwLock<HashMap<String, String>>>;
pub(super) const ALPN: &[u8] = b"keystitch-clipboard/1";

#[derive(Debug)]
struct PinnedVerifier {
    trusted: Trust,
    expected: Option<String>,
    algorithms: WebPkiSupportedAlgorithms,
}
impl PinnedVerifier {
    fn verify(&self, cert: &CertificateDer<'_>) -> Result<(), Error> {
        let fingerprint = crypto::generate_fingerprint(cert);
        if !self
            .trusted
            .read()
            .expect("pairing lock")
            .contains_key(&fingerprint)
            || self
                .expected
                .as_ref()
                .is_some_and(|expected| !expected.eq_ignore_ascii_case(&fingerprint))
        {
            return Err(Error::InvalidCertificate(CertificateError::UnknownIssuer));
        }
        Ok(())
    }
}

macro_rules! signature_methods {
    () => {
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            signature: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls12_signature(message, cert, signature, &self.algorithms)
        }
        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            signature: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls13_signature(message, cert, signature, &self.algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.algorithms.supported_schemes()
        }
    };
}
impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.verify(cert)?;
        Ok(ServerCertVerified::assertion())
    }
    signature_methods!();
}
impl ClientCertVerifier for PinnedVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.verify(cert)?;
        Ok(ClientCertVerified::assertion())
    }
    signature_methods!();
}
fn identity(cert: &Certificate) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    (
        cert.certificate
            .iter()
            .cloned()
            .map(CertificateDer::from)
            .collect(),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            cert.private_key.serialized_der.clone(),
        )),
    )
}
pub(super) fn server(cert: &Certificate, trust: Trust) -> Result<Arc<ServerConfig>, Error> {
    let provider = Arc::new(default_provider());
    let verifier = Arc::new(PinnedVerifier {
        trusted: trust,
        expected: None,
        algorithms: provider.signature_verification_algorithms,
    });
    let (chain, key) = identity(cert);
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(chain, key)?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    // Recheck the live trust list on every new connection.
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}
pub(super) fn client(
    cert: &Certificate,
    trust: Trust,
    fingerprint: String,
) -> Result<Arc<ClientConfig>, Error> {
    let provider = Arc::new(default_provider());
    let verifier = Arc::new(PinnedVerifier {
        trusted: trust,
        expected: Some(fingerprint),
        algorithms: provider.signature_verification_algorithms,
    });
    let (chain, key) = identity(cert);
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(chain, key)?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    config.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(config))
}
