//! Plaintext and TLS gossip on one port, told apart by QUIC version.
//!
//! quinn chooses a connection's initial keys from the QUIC version of its
//! first packet, before the application sees the connection, so the version
//! is the only signal that can choose the crypto. A plaintext agent sends
//! version 1. TLS gossip sends `TLS_QUIC_VERSION`, which is outside the
//! versions that quinn accepts by default. So a plaintext agent answers a
//! TLS dial with Version Negotiation, and a `mutual` agent answers a
//! plaintext dial the same way, and neither side runs the other's crypto.

use std::net::SocketAddr;
use std::sync::Arc;

use corro_types::config::{GossipConfig, TlsMode};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn_plaintext::PlaintextServerConfig;
use quinn_proto::crypto::{self, Keys, UnsupportedVersion};
use quinn_proto::transport_parameters::TransportParameters;
use quinn_proto::{ConnectError, ConnectionId};

/// The QUIC version of TLS gossip. It is not an IETF version and not of the
/// form 0x?a?a?a?a that RFC 9000 reserves to exercise version negotiation.
pub const TLS_QUIC_VERSION: u32 = 0x6c6b_6e31;

/// The QUIC version of plaintext gossip.
pub const PLAINTEXT_QUIC_VERSION: u32 = 1;

/// rustls derives a connection's initial keys from version 1's salt, and
/// quinn's rustls glue accepts only the IETF versions, so TLS gossip runs
/// QUIC version 1's cryptography under its own version number.
const TLS_CRYPTO_VERSION: u32 = 1;

/// The `tls.mode` of an agent's gossip, which is none when gossip is
/// plaintext or uses upstream's TLS settings.
pub fn mode(config: &GossipConfig) -> Option<TlsMode> {
    if config.plaintext {
        return None;
    }
    config.tls.as_ref().and_then(|tls| tls.mode)
}

/// Refuses a configuration that sets both `plaintext = true` and
/// `tls.mode`. The two settings ask for opposite things, and an agent that
/// chose one of them would run gossip in a way that its operator did not
/// ask for.
pub fn refuse_plaintext_with_mode(config: &GossipConfig) -> eyre::Result<()> {
    match config.tls.as_ref().and_then(|tls| tls.mode) {
        Some(mode) if config.plaintext => eyre::bail!(
            "gossip sets both plaintext = true and tls.mode = {mode:?}; remove one of them"
        ),
        _ => Ok(()),
    }
}

/// The QUIC versions that an endpoint of the mode accepts and dials.
fn supported_versions(mode: TlsMode) -> Vec<u32> {
    match mode {
        TlsMode::Mutual => vec![TLS_QUIC_VERSION],
        TlsMode::Permissive => vec![TLS_QUIC_VERSION, PLAINTEXT_QUIC_VERSION],
    }
}

fn endpoint_config(mode: TlsMode) -> quinn::EndpointConfig {
    let mut config = quinn::EndpointConfig::default();
    config.supported_versions(supported_versions(mode));
    config
}

pub fn server_endpoint(
    mode: TlsMode,
    server_config: quinn::ServerConfig,
    addr: SocketAddr,
) -> eyre::Result<quinn::Endpoint> {
    let runtime = quinn::default_runtime().ok_or_else(|| eyre::eyre!("no async runtime"))?;
    Ok(quinn::Endpoint::new(
        endpoint_config(mode),
        Some(server_config),
        std::net::UdpSocket::bind(addr)?,
        runtime,
    )?)
}

/// A client endpoint, which is dual-stack when it binds an IPv6 address, as
/// `quinn::Endpoint::client` is.
pub fn client_endpoint(mode: TlsMode, addr: SocketAddr) -> eyre::Result<quinn::Endpoint> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() {
        let _ = socket.set_only_v6(false);
    }
    socket.bind(&addr.into())?;
    let runtime = quinn::default_runtime().ok_or_else(|| eyre::eyre!("no async runtime"))?;
    Ok(quinn::Endpoint::new(
        endpoint_config(mode),
        None,
        socket.into(),
        runtime,
    )?)
}

/// The crypto of a gossip server in a mode: TLS for `TLS_QUIC_VERSION`, and
/// plaintext for version 1 when the mode is `permissive`.
pub struct VersionedServerConfig {
    tls: Arc<QuicServerConfig>,
    plaintext: Option<Arc<PlaintextServerConfig>>,
}

impl VersionedServerConfig {
    pub fn new(mode: TlsMode, tls: rustls::ServerConfig) -> eyre::Result<Self> {
        Ok(Self {
            tls: Arc::new(QuicServerConfig::try_from(tls)?),
            plaintext: (mode == TlsMode::Permissive)
                .then(|| Arc::new(PlaintextServerConfig::new())),
        })
    }
}

impl crypto::ServerConfig for VersionedServerConfig {
    fn initial_keys(
        &self,
        version: u32,
        dst_cid: &ConnectionId,
    ) -> Result<Keys, UnsupportedVersion> {
        match (version, &self.plaintext) {
            (TLS_QUIC_VERSION, _) => self.tls.initial_keys(TLS_CRYPTO_VERSION, dst_cid),
            (PLAINTEXT_QUIC_VERSION, Some(plaintext)) => plaintext.initial_keys(version, dst_cid),
            _ => Err(UnsupportedVersion),
        }
    }

    // quinn calls retry_tag and start_session only for a version that
    // initial_keys accepted.
    fn retry_tag(&self, version: u32, orig_dst_cid: &ConnectionId, packet: &[u8]) -> [u8; 16] {
        match (version, &self.plaintext) {
            (PLAINTEXT_QUIC_VERSION, Some(plaintext)) => {
                plaintext.retry_tag(version, orig_dst_cid, packet)
            }
            _ => self.tls.retry_tag(TLS_CRYPTO_VERSION, orig_dst_cid, packet),
        }
    }

    fn start_session(
        self: Arc<Self>,
        version: u32,
        params: &TransportParameters,
    ) -> Box<dyn crypto::Session> {
        match (version, &self.plaintext) {
            (PLAINTEXT_QUIC_VERSION, Some(plaintext)) => {
                plaintext.clone().start_session(version, params)
            }
            _ => self.tls.clone().start_session(TLS_CRYPTO_VERSION, params),
        }
    }
}

/// The TLS crypto of a gossip client, which it uses under `TLS_QUIC_VERSION`.
pub struct TlsClientCrypto(Arc<QuicClientConfig>);

impl TlsClientCrypto {
    /// The client configuration of a TLS dial.
    pub fn client_config(tls: rustls::ClientConfig) -> eyre::Result<quinn::ClientConfig> {
        let crypto = Self(Arc::new(QuicClientConfig::try_from(tls)?));
        let mut config = quinn::ClientConfig::new(Arc::new(crypto));
        config.version(TLS_QUIC_VERSION);
        Ok(config)
    }
}

impl crypto::ClientConfig for TlsClientCrypto {
    fn start_session(
        self: Arc<Self>,
        version: u32,
        server_name: &str,
        params: &TransportParameters,
    ) -> Result<Box<dyn crypto::Session>, ConnectError> {
        if version != TLS_QUIC_VERSION {
            return Err(ConnectError::UnsupportedVersion);
        }
        self.0
            .clone()
            .start_session(TLS_CRYPTO_VERSION, server_name, params)
    }
}
