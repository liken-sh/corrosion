//! Gossip over TLS: the crypto provider and the key exchange groups.

use std::sync::Arc;

mod identity;
mod metrics;
mod reload;
mod version;

pub use identity::{GossipTls, PeerRole};
pub use reload::{Generation, CLOSE_PEER_UNTRUSTED};
pub use version::{
    client_endpoint, mode, refuse_plaintext_with_mode, server_endpoint, TlsClientCrypto,
    VersionedServerConfig, PLAINTEXT_QUIC_VERSION, TLS_QUIC_VERSION,
};

use rustls::crypto::{aws_lc_rs, CryptoProvider, SupportedKxGroup};

/// Installs aws-lc-rs as the process's default crypto provider. reqwest
/// reads the default provider to build its TLS, and it panics when none is
/// installed. A call after the first one changes nothing.
pub fn install_default_crypto_provider() {
    let _ = aws_lc_rs::default_provider().install_default();
}

/// Every key exchange group that aws-lc-rs implements. A configuration
/// names its groups from this list.
static KNOWN_KX_GROUPS: &[&dyn SupportedKxGroup] = &[
    aws_lc_rs::kx_group::X25519MLKEM768,
    aws_lc_rs::kx_group::SECP256R1MLKEM768,
    aws_lc_rs::kx_group::X25519,
    aws_lc_rs::kx_group::SECP256R1,
    aws_lc_rs::kx_group::SECP384R1,
    aws_lc_rs::kx_group::MLKEM768,
    aws_lc_rs::kx_group::MLKEM1024,
];

/// Parses `tls.key_exchange_groups`, a comma-separated list of the names
/// that rustls gives the groups, such as `X25519MLKEM768`. Case does not
/// matter, so `SECP256R1MLKEM768` names rustls's `secp256r1MLKEM768`.
pub fn kx_groups(names: &str) -> eyre::Result<Vec<&'static dyn SupportedKxGroup>> {
    let mut groups = Vec::new();
    for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let group = KNOWN_KX_GROUPS
            .iter()
            .find(|g| format!("{:?}", g.name()).eq_ignore_ascii_case(name))
            .ok_or_else(|| eyre::eyre!("tls.key_exchange_groups names an unknown group: {name}"))?;
        groups.push(*group);
    }
    if groups.is_empty() {
        eyre::bail!("tls.key_exchange_groups names no group");
    }
    Ok(groups)
}

/// The aws-lc-rs provider with only the configured key exchange groups, so
/// a handshake fails when the peer offers none of them.
pub fn crypto_provider(kx_group_names: &str) -> eyre::Result<Arc<CryptoProvider>> {
    Ok(Arc::new(CryptoProvider {
        kx_groups: kx_groups(kx_group_names)?,
        ..aws_lc_rs::default_provider()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_groups_are_hybrid() {
        let groups = kx_groups(&corro_types::config::default_key_exchange_groups()).unwrap();
        let names: Vec<_> = groups.iter().map(|g| format!("{:?}", g.name())).collect();
        assert_eq!(names, ["X25519MLKEM768", "secp256r1MLKEM768"]);
    }

    #[test]
    fn unknown_group_is_an_error() {
        assert!(kx_groups("X25519MLKEM768,FFDHE2048").is_err());
    }

    #[test]
    fn empty_list_is_an_error() {
        assert!(kx_groups(" , ").is_err());
    }
}

#[cfg(test)]
mod agent_tests;
#[cfg(test)]
mod group_tests;
#[cfg(test)]
mod identity_tests;
#[cfg(test)]
mod metrics_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
pub(crate) mod testca;
#[cfg(test)]
mod version_tests;
