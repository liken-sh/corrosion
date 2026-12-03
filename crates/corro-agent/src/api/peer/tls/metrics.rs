//! The metrics of gossip TLS. The metrics port is open to every pod, so no
//! label names a peer's address or identity.

use metrics::{counter, gauge};
use rustls::CertificateError;

use super::identity::{Loaded, PeerRole};

/// Records what the agent read from its files: when its own certificate
/// expires, and how many CAs it accepts.
pub fn loaded(loaded: &Loaded) {
    if let Some(not_after) = loaded
        .key
        .cert
        .first()
        .and_then(|der| x509_parser::parse_x509_certificate(der).ok())
        .map(|(_, cert)| cert.validity().not_after.timestamp())
    {
        gauge!("corro.gossip.tls.certificate.not_after.seconds").set(not_after as f64);
    }
    gauge!("corro.gossip.tls.cas").set(loaded.anchors.len() as f64);
}

/// The reason that the agent refused a peer's certificate.
pub fn refusal_reason(error: &rustls::Error) -> &'static str {
    match error {
        rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => "unknown_ca",
        rustls::Error::InvalidCertificate(CertificateError::Expired) => "expired",
        rustls::Error::InvalidCertificate(CertificateError::NotValidYet) => "not_yet_valid",
        rustls::Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure) => {
            "wrong_identity"
        }
        _ => "invalid",
    }
}

pub fn refused(error: &rustls::Error) {
    counter!("corro.gossip.tls.peers.refused", "reason" => refusal_reason(error)).increment(1);
}

/// Counts an open gossip connection by its direction, its mode, and its key
/// exchange group, until the value is dropped.
pub struct OpenConnection {
    gauge: metrics::Gauge,
}

impl OpenConnection {
    pub fn new(conn: &quinn::Connection, role: PeerRole) -> Self {
        let direction = match role {
            PeerRole::Server => "outbound",
            PeerRole::Client => "inbound",
        };
        let (mode, group) = match conn
            .handshake_data()
            .and_then(|data| data.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        {
            Some(data) => ("tls", format!("{:?}", data.negotiated_key_exchange_group)),
            None => ("plaintext", "none".to_string()),
        };
        let gauge = gauge!(
            "corro.gossip.connections",
            "direction" => direction,
            "mode" => mode,
            "group" => group,
        );
        gauge.increment(1.0);
        Self { gauge }
    }
}

impl Drop for OpenConnection {
    fn drop(&mut self) {
        self.gauge.decrement(1.0);
    }
}
