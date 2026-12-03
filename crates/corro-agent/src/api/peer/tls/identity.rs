//! Gossip TLS with a peer identity: each agent presents one certificate as
//! both its server and its client certificate, and accepts a peer only when
//! the peer's certificate chains to a configured CA and has the configured
//! URI SAN. Agents dial each other by IP, and a pod's certificate names no
//! IP and no DNS name, so neither side checks one.

use std::sync::Arc;

use arc_swap::ArcSwap;
use camino::Utf8PathBuf;
use corro_types::config::TlsConfig;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, TrustAnchor, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, SignatureScheme};

/// Which side of the handshake a peer's certificate came from, which
/// decides the extended key usage that its certificate needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRole {
    /// The peer accepted our connection.
    Server,
    /// The peer dialed us.
    Client,
}

/// The credential and the CAs that the agent read from its files.
pub struct Loaded {
    pub key: Arc<CertifiedKey>,
    pub anchors: Vec<TrustAnchor<'static>>,
    /// The CA certificates as read, to tell whether a reload changed them.
    pub ca_ders: Vec<CertificateDer<'static>>,
}

/// The files of a credential and a CA bundle, the identity that each peer
/// must have, and what the agent last read from the files.
pub struct GossipTls {
    pub(crate) cert_file: Utf8PathBuf,
    pub(crate) key_file: Utf8PathBuf,
    pub(crate) ca_file: Utf8PathBuf,
    peer_uri_san: String,
    pub(crate) provider: Arc<CryptoProvider>,
    pub(crate) loaded: ArcSwap<Loaded>,
    pub(crate) generation: tokio::sync::watch::Sender<super::reload::Generation>,
    /// Stops the task that watches the files when the last user drops this.
    pub(crate) stop: tokio_util::sync::CancellationToken,
}

impl Drop for GossipTls {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl std::fmt::Debug for GossipTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GossipTls")
            .field("cert_file", &self.cert_file)
            .field("ca_file", &self.ca_file)
            .field("peer_uri_san", &self.peer_uri_san)
            .finish()
    }
}

impl GossipTls {
    /// Checks the settings of a `tls.mode` and reads the files. A mode
    /// refuses to start without a CA and an identity to check peers against,
    /// and with `insecure`, because each one would accept any peer.
    pub fn new(tls: &TlsConfig) -> eyre::Result<Self> {
        if tls.insecure {
            eyre::bail!("tls.mode refuses tls.insecure");
        }
        let ca_file = tls
            .ca_file
            .clone()
            .ok_or_else(|| eyre::eyre!("tls.mode requires tls.ca_file"))?;
        let peer_uri_san = tls
            .peer_uri_san
            .clone()
            .filter(|san| !san.is_empty())
            .ok_or_else(|| eyre::eyre!("tls.mode requires tls.peer_uri_san"))?;
        let provider = super::crypto_provider(&tls.key_exchange_groups)?;
        let loaded = read(&tls.cert_file, &tls.key_file, &ca_file, &provider)?;
        super::metrics::loaded(&loaded);
        Ok(Self {
            cert_file: tls.cert_file.clone(),
            key_file: tls.key_file.clone(),
            ca_file,
            peer_uri_san,
            provider,
            loaded: ArcSwap::from_pointee(loaded),
            generation: tokio::sync::watch::Sender::new(Default::default()),
            stop: Default::default(),
        })
    }

    /// Checks a peer's certificate chain against the CAs and the identity.
    pub fn verify_peer(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        role: PeerRole,
        now: UnixTime,
    ) -> Result<(), rustls::Error> {
        let loaded = self.loaded.load();
        let cert = webpki::EndEntityCert::try_from(end_entity).map_err(pki_error)?;
        let algs = self.provider.signature_verification_algorithms.all;
        let result = match role {
            PeerRole::Server => cert.verify_for_usage(
                algs,
                &loaded.anchors,
                intermediates,
                now,
                webpki::KeyUsage::server_auth(),
                None,
                None,
            ),
            PeerRole::Client => cert.verify_for_usage(
                algs,
                &loaded.anchors,
                intermediates,
                now,
                webpki::KeyUsage::client_auth(),
                None,
                None,
            ),
        };
        result.map_err(pki_error)?;

        if !uri_sans(end_entity).contains(&self.peer_uri_san) {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(())
    }

    /// The rustls configuration of the gossip server.
    pub fn server_config(self: &Arc<Self>) -> eyre::Result<rustls::ServerConfig> {
        Ok(
            rustls::ServerConfig::builder_with_provider(self.provider.clone())
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_client_cert_verifier(Arc::new(PeerVerifier(self.clone())))
                .with_cert_resolver(Arc::new(Credential(self.clone()))),
        )
    }

    /// The rustls configuration of a gossip client.
    pub fn client_config(self: &Arc<Self>) -> eyre::Result<rustls::ClientConfig> {
        Ok(
            rustls::ClientConfig::builder_with_provider(self.provider.clone())
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PeerVerifier(self.clone())))
                .with_client_cert_resolver(Arc::new(Credential(self.clone()))),
        )
    }
}

/// Reads the credential and the CA bundle. The key and the certificate can be
/// in one file, which is how the kubelet writes a pod's certificate.
pub fn read(
    cert_file: &Utf8PathBuf,
    key_file: &Utf8PathBuf,
    ca_file: &Utf8PathBuf,
    provider: &CryptoProvider,
) -> eyre::Result<Loaded> {
    let certs = CertificateDer::pem_file_iter(cert_file)
        .map_err(|e| eyre::eyre!("could not read {cert_file}: {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| eyre::eyre!("could not parse {cert_file}: {e}"))?;
    if certs.is_empty() {
        eyre::bail!("{cert_file} has no certificate");
    }
    let key = PrivateKeyDer::from_pem_file(key_file)
        .map_err(|e| eyre::eyre!("could not read the key in {key_file}: {e}"))?;
    let key = CertifiedKey::from_der(certs, key, provider)
        .map_err(|e| eyre::eyre!("{key_file} does not match {cert_file}: {e}"))?;

    let ca_ders = CertificateDer::pem_file_iter(ca_file)
        .map_err(|e| eyre::eyre!("could not read {ca_file}: {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| eyre::eyre!("could not parse {ca_file}: {e}"))?;
    if ca_ders.is_empty() {
        eyre::bail!("{ca_file} has no CA certificate");
    }
    let anchors = ca_ders
        .iter()
        .map(|der| {
            webpki::anchor_from_trusted_cert(der)
                .map(|a| a.to_owned())
                .map_err(|e| eyre::eyre!("a CA certificate in {ca_file} is invalid: {e}"))
        })
        .collect::<eyre::Result<Vec<_>>>()?;

    Ok(Loaded {
        key: Arc::new(key),
        anchors,
        ca_ders,
    })
}

/// The URI SANs of a certificate. A certificate that does not parse has none.
pub fn uri_sans(der: &CertificateDer<'_>) -> Vec<String> {
    let Ok((_, cert)) = x509_parser::parse_x509_certificate(der) else {
        return vec![];
    };
    let Ok(Some(san)) = cert.subject_alternative_name() else {
        return vec![];
    };
    san.value
        .general_names
        .iter()
        .filter_map(|name| match name {
            x509_parser::extensions::GeneralName::URI(uri) => Some(uri.to_string()),
            _ => None,
        })
        .collect()
}

/// rustls keeps its own conversion of webpki's errors private, so this one
/// keeps the cases that a person reads in a log: an unknown CA and a
/// certificate outside its validity.
fn pki_error(error: webpki::Error) -> rustls::Error {
    let error = match error {
        webpki::Error::UnknownIssuer => CertificateError::UnknownIssuer,
        webpki::Error::CertExpired { .. } => CertificateError::Expired,
        webpki::Error::CertNotValidYet { .. } => CertificateError::NotValidYet,
        webpki::Error::BadDer | webpki::Error::BadDerTime => CertificateError::BadEncoding,
        other => CertificateError::Other(rustls::OtherError(Arc::new(other))),
    };
    rustls::Error::InvalidCertificate(error)
}

/// Verifies a peer's certificate for either side of the handshake.
#[derive(Debug)]
struct PeerVerifier(Arc<GossipTls>);

impl ServerCertVerifier for PeerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.0
            .verify_peer(end_entity, intermediates, PeerRole::Server, now)
            .inspect_err(super::metrics::refused)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // Gossip offers TLS 1.3 alone.
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls13RequiredForQuic,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0
            .provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ClientCertVerifier for PeerVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        self.0
            .verify_peer(end_entity, intermediates, PeerRole::Client, now)
            .inspect_err(super::metrics::refused)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        ServerCertVerifier::verify_tls12_signature(self, message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        ServerCertVerifier::verify_tls13_signature(self, message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ServerCertVerifier::supported_verify_schemes(self)
    }
}

/// Presents the credential that the agent last read, as the server
/// certificate and as the client certificate.
#[derive(Debug)]
struct Credential(Arc<GossipTls>);

impl rustls::server::ResolvesServerCert for Credential {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.loaded.load().key.clone())
    }
}

impl rustls::client::ResolvesClientCert for Credential {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        Some(self.0.loaded.load().key.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}
