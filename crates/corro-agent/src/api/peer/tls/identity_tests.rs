use std::time::Duration;

use corro_types::config::{GossipConfig, DEFAULT_GOSSIP_CLIENT_ADDR};

use super::testca::{gossip_config, Mounts, TestCa, CATALOG, OTHER_NAMESPACE, PROGRESS};
use super::GossipTls;
use crate::api::peer::{gossip_client_endpoint, gossip_server_endpoint};

const DAY: time::Duration = time::Duration::days(1);

/// Connects a client with the client configuration to a server with the
/// server configuration, and reports whether both sides completed the
/// handshake.
async fn joins(server: &GossipConfig, client: &GossipConfig) -> bool {
    let server = gossip_server_endpoint(server).await.unwrap();
    let addr = server.local_addr().unwrap();
    let client = gossip_client_endpoint(client, DEFAULT_GOSSIP_CLIENT_ADDR)
        .await
        .unwrap();
    let accepted = async {
        let incoming = server.accept().await?;
        incoming.await.ok()
    };
    let connected = async { client.connect(addr, "127.0.0.1").unwrap().await.ok() };
    let (accepted, connected) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(accepted, connected)
    })
    .await
    .expect("the handshake neither finished nor failed");
    accepted.is_some() && connected.is_some()
}

fn mutual(credential: &str, ca: &TestCa) -> (Mounts, GossipConfig) {
    let mounts = Mounts::new(credential, &ca.pem, CATALOG);
    let config = gossip_config(Some(mounts.tls.clone()));
    (mounts, config)
}

#[tokio::test]
async fn a_peer_with_the_store_identity_joins() {
    let ca = TestCa::p384();
    let (_s, server) = mutual(&ca.credential(CATALOG, DAY), &ca);
    let (_c, client) = mutual(&ca.credential(CATALOG, DAY), &ca);
    assert!(joins(&server, &client).await);
}

#[tokio::test]
async fn an_ml_dsa_87_ca_verifies_p384_leaves() {
    let ca = TestCa::ml_dsa_87();
    let (_s, server) = mutual(&ca.credential(CATALOG, DAY), &ca);
    let (_c, client) = mutual(&ca.credential(CATALOG, DAY), &ca);
    assert!(joins(&server, &client).await);
}

#[tokio::test]
async fn a_client_of_another_store_is_refused() {
    let ca = TestCa::p384();
    let (_s, server) = mutual(&ca.credential(CATALOG, DAY), &ca);
    let (_c, client) = mutual(&ca.credential(PROGRESS, DAY), &ca);
    assert!(!joins(&server, &client).await);
}

#[tokio::test]
async fn a_client_of_another_namespace_is_refused() {
    let ca = TestCa::p384();
    let (_s, server) = mutual(&ca.credential(CATALOG, DAY), &ca);
    let (_c, client) = mutual(&ca.credential(OTHER_NAMESPACE, DAY), &ca);
    assert!(!joins(&server, &client).await);
}

#[tokio::test]
async fn a_server_of_another_namespace_is_refused() {
    let ca = TestCa::p384();
    let (_s, server) = mutual(&ca.credential(OTHER_NAMESPACE, DAY), &ca);
    let (_c, client) = mutual(&ca.credential(CATALOG, DAY), &ca);
    assert!(!joins(&server, &client).await);
}

#[tokio::test]
async fn a_client_of_another_ca_is_refused() {
    let ca = TestCa::p384();
    let other = TestCa::p384();
    let (_s, server) = mutual(&ca.credential(CATALOG, DAY), &ca);
    let (_c, client) = mutual(&other.credential(CATALOG, DAY), &ca);
    assert!(!joins(&server, &client).await);
}

#[tokio::test]
async fn a_client_with_an_expired_certificate_is_refused() {
    let ca = TestCa::p384();
    let (_s, server) = mutual(&ca.credential(CATALOG, DAY), &ca);
    let (_c, client) = mutual(&ca.credential(CATALOG, -DAY), &ca);
    assert!(!joins(&server, &client).await);
}

#[test]
fn mutual_mode_refuses_to_start_without_a_ca() {
    let ca = TestCa::p384();
    let mounts = Mounts::new(&ca.credential(CATALOG, DAY), &ca.pem, CATALOG);
    let mut tls = mounts.tls.clone();
    tls.ca_file = None;
    assert!(GossipTls::new(&tls).is_err());
}

#[test]
fn mutual_mode_refuses_to_start_insecure() {
    let ca = TestCa::p384();
    let mounts = Mounts::new(&ca.credential(CATALOG, DAY), &ca.pem, CATALOG);
    let mut tls = mounts.tls.clone();
    tls.insecure = true;
    assert!(GossipTls::new(&tls).is_err());
}

#[test]
fn mutual_mode_refuses_to_start_without_an_identity() {
    let ca = TestCa::p384();
    let mounts = Mounts::new(&ca.credential(CATALOG, DAY), &ca.pem, CATALOG);
    let mut tls = mounts.tls.clone();
    tls.peer_uri_san = None;
    assert!(GossipTls::new(&tls).is_err());
}
