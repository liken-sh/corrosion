use std::time::Duration;

use bytes::Bytes;
use corro_types::config::{GossipConfig, TlsMode, DEFAULT_GOSSIP_CLIENT_ADDR};
use quinn::ConnectionError;

use super::testca::{gossip_config, Mounts, TestCa, CATALOG};
use crate::api::peer::{gossip_client_endpoint, gossip_server_endpoint};
use crate::transport::Transport;

const DAY: time::Duration = time::Duration::days(1);

/// An agent's gossip configuration in a mode, with its own mounts, or in
/// plaintext when the mode is none.
fn agent(ca: &TestCa, mode: Option<TlsMode>) -> (Option<Mounts>, GossipConfig) {
    let Some(mode) = mode else {
        return (None, gossip_config(None));
    };
    let mut mounts = Mounts::new(&ca.credential(CATALOG, DAY), &ca.pem, CATALOG);
    mounts.tls.mode = Some(mode);
    let config = gossip_config(Some(mounts.tls.clone()));
    (Some(mounts), config)
}

/// Starts a server and returns its address and the connections it accepts.
async fn serve(
    config: &GossipConfig,
) -> (
    std::net::SocketAddr,
    tokio::sync::mpsc::UnboundedReceiver<quinn::Connection>,
) {
    let endpoint = gossip_server_endpoint(config).await.unwrap();
    let addr = endpoint.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            if let Ok(conn) = incoming.await {
                let _ = tx.send(conn);
            }
        }
    });
    (addr, rx)
}

/// Dials the server with a client endpoint, which does not fall back.
async fn dial(
    client: &GossipConfig,
    addr: std::net::SocketAddr,
) -> Result<quinn::Connection, ConnectionError> {
    let endpoint = gossip_client_endpoint(client, DEFAULT_GOSSIP_CLIENT_ADDR)
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        endpoint.connect(addr, "127.0.0.1").unwrap(),
    )
    .await
    .expect("the dial neither finished nor failed")
}

fn is_tls(conn: &quinn::Connection) -> bool {
    conn.peer_identity().is_some()
}

#[tokio::test]
async fn permissive_accepts_plaintext() {
    let ca = TestCa::p384();
    let (_s, server) = agent(&ca, Some(TlsMode::Permissive));
    let (_c, client) = agent(&ca, None);
    let (addr, _) = serve(&server).await;
    assert!(!is_tls(&dial(&client, addr).await.unwrap()));
}

#[tokio::test]
async fn permissive_accepts_tls() {
    let ca = TestCa::p384();
    let (_s, server) = agent(&ca, Some(TlsMode::Permissive));
    let (_c, client) = agent(&ca, Some(TlsMode::Mutual));
    let (addr, _) = serve(&server).await;
    assert!(is_tls(&dial(&client, addr).await.unwrap()));
}

#[tokio::test]
async fn mutual_refuses_plaintext() {
    let ca = TestCa::p384();
    let (_s, server) = agent(&ca, Some(TlsMode::Mutual));
    let (_c, client) = agent(&ca, None);
    let (addr, _) = serve(&server).await;
    assert!(matches!(
        dial(&client, addr).await,
        Err(ConnectionError::VersionMismatch)
    ));
}

#[tokio::test]
async fn plaintext_refuses_mutual() {
    let ca = TestCa::p384();
    let (_s, server) = agent(&ca, None);
    let (_c, client) = agent(&ca, Some(TlsMode::Mutual));
    let (addr, _) = serve(&server).await;
    assert!(matches!(
        dial(&client, addr).await,
        Err(ConnectionError::VersionMismatch)
    ));
}

// `plaintext = true` turns TLS off, and `tls.mode` turns it on, so an agent
// with both refuses to start rather than pick one of them.
#[tokio::test]
async fn plaintext_with_a_mode_refuses_to_start() {
    let ca = TestCa::p384();
    for mode in [TlsMode::Permissive, TlsMode::Mutual] {
        let (_m, mut config) = agent(&ca, Some(mode));
        config.plaintext = true;
        let server = gossip_server_endpoint(&config).await.map(|_| ());
        let client = gossip_client_endpoint(&config, DEFAULT_GOSSIP_CLIENT_ADDR)
            .await
            .map(|_| ());
        assert!(server.is_err(), "{mode:?} server started");
        assert!(client.is_err(), "{mode:?} client started");
    }
}

/// Sends a SWIM datagram through an agent's transport, and returns the
/// connection that the server accepted for it.
async fn transport_dial(client: &GossipConfig, server: &GossipConfig) -> quinn::Connection {
    let (addr, mut accepted) = serve(server).await;
    let (rtt_tx, _rtt_rx) = tokio::sync::mpsc::channel(16);
    let transport = Transport::new(client, rtt_tx).await.unwrap();
    transport
        .send_datagram(addr, Bytes::from_static(b"ping"))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), accepted.recv())
        .await
        .expect("the server accepted no connection")
        .unwrap()
}

#[tokio::test]
async fn permissive_dials_plaintext_to_a_plaintext_agent() {
    let ca = TestCa::p384();
    let (_s, server) = agent(&ca, None);
    let (_c, client) = agent(&ca, Some(TlsMode::Permissive));
    assert!(!is_tls(&transport_dial(&client, &server).await));
}

#[tokio::test]
async fn permissive_dials_tls_to_a_mutual_agent() {
    let ca = TestCa::p384();
    let (_s, server) = agent(&ca, Some(TlsMode::Mutual));
    let (_c, client) = agent(&ca, Some(TlsMode::Permissive));
    assert!(is_tls(&transport_dial(&client, &server).await));
}

#[tokio::test]
async fn permissive_dials_tls_to_a_permissive_agent() {
    let ca = TestCa::p384();
    let (_s, server) = agent(&ca, Some(TlsMode::Permissive));
    let (_c, client) = agent(&ca, Some(TlsMode::Permissive));
    assert!(is_tls(&transport_dial(&client, &server).await));
}
