use std::time::Duration;

use corro_types::config::{GossipConfig, DEFAULT_GOSSIP_CLIENT_ADDR};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};

use super::testca::{gossip_config, Mounts, TestCa, CATALOG, PROGRESS};
use super::{GossipTls, PeerRole};
use crate::api::peer::{gossip_client_endpoint, gossip_server_endpoint};

const DAY: time::Duration = time::Duration::days(1);

fn mutual(ca: &TestCa, san: &str) -> (Mounts, GossipConfig) {
    let mounts = Mounts::new(&ca.credential(san, DAY), &ca.pem, CATALOG);
    let config = gossip_config(Some(mounts.tls.clone()));
    (mounts, config)
}

/// Dials the server, and tracks the connection that it accepts the way the
/// agent's gossip server does. A connection stays open while the caller
/// keeps both of its sides.
async fn dial(
    server: &quinn::Endpoint,
    tls: &std::sync::Arc<GossipTls>,
    client: &GossipConfig,
) -> (
    Result<quinn::Connection, quinn::ConnectionError>,
    Option<quinn::Connection>,
) {
    let addr = server.local_addr().unwrap();
    let client = gossip_client_endpoint(client, DEFAULT_GOSSIP_CLIENT_ADDR)
        .await
        .unwrap();
    let connecting = client.connect(addr, "127.0.0.1").unwrap();
    let accepted = async {
        let conn = server.accept().await?.await.ok()?;
        tls.track(conn.clone(), PeerRole::Client);
        Some(conn)
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(connecting, accepted)
    })
    .await
    .unwrap()
}

/// A metric's name, its labels, and its value.
type Sample = (String, Vec<(String, String)>, DebugValue);

fn value(snapshot: &[Sample], name: &str, labels: &[(&str, &str)]) -> Option<f64> {
    snapshot
        .iter()
        .find(|(n, l, _)| {
            n == name
                && labels
                    .iter()
                    .all(|(k, v)| l.iter().any(|(lk, lv)| lk == k && lv == v))
        })
        .map(|(_, _, value)| match value {
            DebugValue::Counter(c) => *c as f64,
            DebugValue::Gauge(g) => g.into_inner(),
            DebugValue::Histogram(_) => f64::NAN,
        })
}

// The recorder is local to the test's thread, and `#[tokio::test]` runs the
// endpoints' tasks on that thread, so the metrics of other tests in the same
// process do not reach it.
#[tokio::test]
async fn gossip_tls_reports_certificates_refusals_and_connections() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);

    let ca = TestCa::p384();
    let (_s, server_config) = mutual(&ca, CATALOG);
    let server = gossip_server_endpoint(&server_config).await.unwrap();
    let tls = GossipTls::for_config(&server_config).unwrap().unwrap();

    let (_c, client) = mutual(&ca, CATALOG);
    let _open = dial(&server, &tls, &client).await;
    let (_p, progress) = mutual(&ca, PROGRESS);
    let _refused = dial(&server, &tls, &progress).await;

    let snapshot: Vec<_> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .map(|(key, _, _, value)| {
            let key = key.key();
            (
                key.name().to_string(),
                key.labels()
                    .map(|l| (l.key().to_string(), l.value().to_string()))
                    .collect(),
                value,
            )
        })
        .collect();

    let now = time::OffsetDateTime::now_utc().unix_timestamp() as f64;
    let not_after = value(
        &snapshot,
        "corro.gossip.tls.certificate.not_after.seconds",
        &[],
    );
    assert!(not_after.is_some_and(|t| t > now));
    assert_eq!(value(&snapshot, "corro.gossip.tls.cas", &[]), Some(1.0));
    assert_eq!(
        value(
            &snapshot,
            "corro.gossip.tls.peers.refused",
            &[("reason", "wrong_identity")]
        ),
        Some(1.0)
    );
    assert_eq!(
        value(
            &snapshot,
            "corro.gossip.connections",
            &[
                ("direction", "inbound"),
                ("mode", "tls"),
                ("group", "X25519MLKEM768")
            ]
        ),
        Some(1.0)
    );
}
