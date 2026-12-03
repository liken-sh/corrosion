use camino::Utf8PathBuf;
use corro_types::config::{
    default_key_exchange_groups, BroadcastConfig, GossipConfig, TlsConfig,
    DEFAULT_GOSSIP_CLIENT_ADDR,
};
use corro_types::tls::{generate_ca, generate_server_cert};
use rustls::NamedGroup;
use tempfile::TempDir;

use crate::api::peer::{gossip_client_endpoint, gossip_server_endpoint};

struct Files {
    _dir: TempDir,
    tls: TlsConfig,
}

/// A CA and a server certificate for 127.0.0.1, in files, and a
/// `TlsConfig` that names them and the given key exchange groups.
async fn files(groups: &str) -> Files {
    let ca = generate_ca().unwrap();
    let server = generate_server_cert(
        &ca.cert.pem(),
        &ca.signing_key.serialize_pem(),
        "127.0.0.1".parse().unwrap(),
    )
    .unwrap();
    let dir = TempDir::new().unwrap();
    let base = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let tls = TlsConfig {
        cert_file: base.join("cert.pem"),
        key_file: base.join("cert.key"),
        ca_file: Some(base.join("ca.pem")),
        insecure: false,
        client: None,
        key_exchange_groups: groups.into(),
        mode: None,
        peer_uri_san: None,
    };
    tokio::fs::write(&tls.cert_file, server.cert.pem())
        .await
        .unwrap();
    tokio::fs::write(&tls.key_file, server.signing_key.serialize_pem())
        .await
        .unwrap();
    tokio::fs::write(tls.ca_file.as_ref().unwrap(), ca.cert.pem())
        .await
        .unwrap();
    Files { _dir: dir, tls }
}

fn gossip_config(tls: TlsConfig) -> GossipConfig {
    GossipConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        external_addr: None,
        client_addr: None,
        client_addr_v4: None,
        client_addr_v6: None,
        bootstrap: vec![],
        allow_mixed_ip: false,
        tls: Some(tls),
        plaintext: false,
        max_mtu: None,
        idle_timeout_secs: 30,
        remove_down_after_secs: 60,
        restore_members: true,
        disable_gso: false,
        member_id: None,
        compression: None,
        broadcast: BroadcastConfig::Gossip,
    }
}

/// Connects a client with `client_groups` to a server with
/// `server_groups`, and returns the group that the client negotiated.
async fn negotiate(server_groups: &str, client_groups: &str) -> Option<NamedGroup> {
    let files = files(server_groups).await;
    let server = gossip_server_endpoint(&gossip_config(files.tls.clone()))
        .await
        .unwrap();
    let addr = server.local_addr().unwrap();
    tokio::spawn(async move {
        while let Some(incoming) = server.accept().await {
            if let Ok(conn) = incoming.await {
                tokio::spawn(async move { conn.closed().await });
            }
        }
    });

    let client_tls = TlsConfig {
        key_exchange_groups: client_groups.into(),
        ..files.tls.clone()
    };
    let client = gossip_client_endpoint(&gossip_config(client_tls), DEFAULT_GOSSIP_CLIENT_ADDR)
        .await
        .unwrap();
    let conn = client.connect(addr, "127.0.0.1").unwrap().await.ok()?;
    let data = conn
        .handshake_data()?
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .ok()?;
    Some(data.negotiated_key_exchange_group)
}

#[tokio::test]
async fn default_groups_negotiate_x25519mlkem768() {
    let groups = default_key_exchange_groups();
    assert_eq!(
        negotiate(&groups, &groups).await,
        Some(NamedGroup::X25519MLKEM768)
    );
}

#[tokio::test]
async fn server_groups_choose_the_group() {
    assert_eq!(
        negotiate("SECP256R1MLKEM768", &default_key_exchange_groups()).await,
        Some(NamedGroup::secp256r1MLKEM768)
    );
}

#[tokio::test]
async fn disjoint_groups_refuse_the_handshake() {
    assert_eq!(negotiate("X25519MLKEM768", "SECP256R1MLKEM768").await, None);
}
