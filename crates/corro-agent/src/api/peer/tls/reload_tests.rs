use std::sync::Arc;
use std::time::Duration;

use corro_types::config::{GossipConfig, DEFAULT_GOSSIP_CLIENT_ADDR};
use quinn::ConnectionError;

use super::testca::{gossip_config, Mounts, TestCa, CATALOG};
use super::{Generation, GossipTls, PeerRole, CLOSE_PEER_UNTRUSTED};
use crate::api::peer::{gossip_client_endpoint, gossip_server_endpoint};

const DAY: time::Duration = time::Duration::days(1);

// inotify refuses an empty path, so a file named relative to the agent's
// working directory is watched through ".".
#[test]
fn a_file_is_watched_through_its_directory() {
    for (file, dir) in [
        ("cert.pem", "."),
        ("tls/cert.pem", "tls"),
        ("/var/run/tls/cert.pem", "/var/run/tls"),
    ] {
        assert_eq!(super::reload::watched_dir(file.into()), dir, "{file}");
    }
}

/// A server endpoint and the shared `GossipTls` behind it, which tracks each
/// connection it accepts the way the agent's gossip server does.
struct Server {
    endpoint: quinn::Endpoint,
    tls: Arc<GossipTls>,
    accepted: tokio::sync::mpsc::UnboundedReceiver<Option<quinn::Connection>>,
}

async fn serve(config: &GossipConfig) -> Server {
    let endpoint = gossip_server_endpoint(config).await.unwrap();
    let tls = GossipTls::for_config(config).unwrap().unwrap();
    let (tx, accepted) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn({
        let endpoint = endpoint.clone();
        let tls = tls.clone();
        async move {
            while let Some(incoming) = endpoint.accept().await {
                let conn = incoming.await.ok();
                if let Some(conn) = &conn {
                    tls.track(conn.clone(), PeerRole::Client);
                }
                let _ = tx.send(conn);
            }
        }
    });
    Server {
        endpoint,
        tls,
        accepted,
    }
}

impl Server {
    /// Dials the server from a client with this configuration, and returns
    /// both sides of the connection when both sides complete the handshake:
    /// the client's side first.
    async fn admit(
        &mut self,
        client: &GossipConfig,
    ) -> Option<(quinn::Connection, quinn::Connection)> {
        let addr = self.endpoint.local_addr().unwrap();
        let client = gossip_client_endpoint(client, DEFAULT_GOSSIP_CLIENT_ADDR)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let connected = client.connect(addr, "127.0.0.1").unwrap().await.ok();
            let accepted = self.accepted.recv().await.flatten();
            connected.zip(accepted)
        })
        .await
        .expect("the handshake neither finished nor failed")
    }

    /// Waits for the watch to read the files and count the next change
    /// that `done` reports.
    async fn reloaded(&self, done: impl Fn(&Generation) -> bool) {
        let mut generation = self.tls.subscribe();
        tokio::time::timeout(Duration::from_secs(5), generation.wait_for(|g| done(g)))
            .await
            .expect("the agent did not read its files again")
            .unwrap();
    }
}

fn mutual(credential: &str, ca_pem: &str) -> (Mounts, GossipConfig) {
    let mounts = Mounts::new(credential, ca_pem, CATALOG);
    let config = gossip_config(Some(mounts.tls.clone()));
    (mounts, config)
}

/// Waits for the server to close its side of the connection, and reports
/// whether the client saw the server close it as untrusted.
async fn closed_as_untrusted((client, server): &(quinn::Connection, quinn::Connection)) -> bool {
    let reason = tokio::time::timeout(Duration::from_secs(10), client.closed())
        .await
        .expect("the connection stayed open");
    matches!(server.close_reason(), Some(ConnectionError::LocallyClosed))
        && matches!(&reason, ConnectionError::ApplicationClosed(close)
            if close.error_code == CLOSE_PEER_UNTRUSTED.into())
}

#[tokio::test]
async fn a_new_bundle_admits_a_peer_of_the_new_ca_at_the_next_handshake() {
    let old = TestCa::p384();
    let new = TestCa::p384();
    let (mut server_mounts, server_config) = mutual(&old.credential(CATALOG, DAY), &old.pem);
    let (_c, client) = mutual(
        &new.credential(CATALOG, DAY),
        &format!("{}{}", old.pem, new.pem),
    );
    let mut server = serve(&server_config).await;
    assert!(server.admit(&client).await.is_none());

    let before = *server.tls.subscribe().borrow();
    server_mounts
        .trust
        .update(&[("ca.pem", &format!("{}{}", old.pem, new.pem))]);
    server.reloaded(|g| g.bundles > before.bundles).await;

    assert!(server.admit(&client).await.is_some());
}

#[tokio::test]
async fn a_new_credential_is_presented_at_the_next_handshake() {
    let old = TestCa::p384();
    let new = TestCa::p384();
    let (mut server_mounts, server_config) = mutual(&old.credential(CATALOG, DAY), &old.pem);
    let (_c, client) = mutual(&new.credential(CATALOG, DAY), &new.pem);
    let mut server = serve(&server_config).await;

    // The server trusts both CAs, and presents a certificate from the old
    // CA, which the client does not trust.
    server_mounts
        .trust
        .update(&[("ca.pem", &format!("{}{}", old.pem, new.pem))]);
    server.reloaded(|g| g.bundles > 0).await;
    assert!(server.admit(&client).await.is_none());

    let before = *server.tls.subscribe().borrow();
    server_mounts
        .credentials
        .update(&[("credentials.pem", &new.credential(CATALOG, DAY))]);
    server.reloaded(|g| g.reloads > before.reloads).await;

    assert!(server.admit(&client).await.is_some());
}

#[tokio::test]
async fn a_new_bundle_closes_a_connection_whose_peer_no_longer_verifies() {
    let old = TestCa::p384();
    let new = TestCa::p384();
    let both = format!("{}{}", old.pem, new.pem);
    let (mut server_mounts, server_config) = mutual(&new.credential(CATALOG, DAY), &both);
    let (_c, client) = mutual(&old.credential(CATALOG, DAY), &both);
    let mut server = serve(&server_config).await;
    let conns = server
        .admit(&client)
        .await
        .expect("the old CA's peer joins");

    server_mounts.trust.update(&[("ca.pem", &new.pem)]);

    assert!(closed_as_untrusted(&conns).await);
}

#[tokio::test]
async fn a_connection_closes_when_the_peer_certificate_expires() {
    let ca = TestCa::p384();
    let (_s, server_config) = mutual(&ca.credential(CATALOG, DAY), &ca.pem);
    let (_c, client) = mutual(&ca.credential(CATALOG, time::Duration::seconds(3)), &ca.pem);
    let mut server = serve(&server_config).await;
    let conns = server.admit(&client).await.expect("the peer joins");

    assert!(closed_as_untrusted(&conns).await);
}

#[tokio::test]
async fn a_bundle_that_does_not_parse_keeps_the_old_one() {
    let ca = TestCa::p384();
    let (mut server_mounts, server_config) = mutual(&ca.credential(CATALOG, DAY), &ca.pem);
    let (_c, client) = mutual(&ca.credential(CATALOG, DAY), &ca.pem);
    let mut server = serve(&server_config).await;

    let before = *server.tls.subscribe().borrow();
    server_mounts
        .trust
        .update(&[("ca.pem", "-----BEGIN CERTIFICATE-----\nnot base64\n")]);
    server.reloaded(|g| g.failures > before.failures).await;

    assert!(server.admit(&client).await.is_some());
}
