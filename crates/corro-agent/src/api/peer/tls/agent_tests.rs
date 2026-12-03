//! Agents in one process, in different gossip modes, replicate a row.

use std::time::Duration;

use corro_tests::{launch_test_agent, TestAgent};
use corro_types::api::Statement;
use corro_types::config::TlsMode;
use serde_json::json;
use spawn::wait_for_all_pending_handles;
use tripwire::Tripwire;

use super::testca::{Mounts, TestCa, CATALOG};

const DAY: time::Duration = time::Duration::days(1);

fn mounts(ca: &TestCa, mode: TlsMode) -> Mounts {
    let mut mounts = Mounts::new(&ca.credential(CATALOG, DAY), &ca.pem, CATALOG);
    mounts.tls.mode = Some(mode);
    mounts
}

async fn insert(agent: &TestAgent, id: i64, text: &str) {
    let statements: Vec<Statement> = serde_json::from_value(json!([[
        "INSERT INTO tests (id,text) VALUES (?,?)",
        [id, text]
    ]]))
    .unwrap();
    let res = reqwest::Client::new()
        .post(format!("http://{}/v1/transactions", agent.agent.api_addr()))
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(&statements).unwrap())
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
}

/// Waits up to 20 seconds for the agent to have the row. The agent reports
/// no event for a row that gossip applied, so the test reads the table again
/// every 100 ms.
async fn replicated(agent: &TestAgent, id: i64) -> bool {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let found: Option<i64> = agent
                .agent
                .pool()
                .read()
                .await
                .unwrap()
                .query_row("SELECT id FROM tests WHERE id = ?", [id], |row| row.get(0))
                .ok();
            if found.is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .is_ok()
}

// A permissive agent gossips with a plaintext agent and with a mutual agent,
// and carries each one's rows to the other, which cannot reach each other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permissive_agent_gossips_with_plaintext_and_mutual_agents() {
    _ = tracing_subscriber::fmt::try_init();
    let (tripwire, tripwire_worker, tripwire_tx) = Tripwire::new_simple();
    let ca = TestCa::p384();
    let permissive_mounts = mounts(&ca, TlsMode::Permissive);
    let mutual_mounts = mounts(&ca, TlsMode::Mutual);

    let permissive = launch_test_agent(
        |conf| conf.tls_config(permissive_mounts.tls.clone()).build(),
        tripwire.clone(),
    )
    .await
    .unwrap();
    let bootstrap = vec![permissive.agent.gossip_addr().to_string()];
    let plaintext = launch_test_agent(
        |conf| conf.bootstrap(bootstrap.clone()).build(),
        tripwire.clone(),
    )
    .await
    .unwrap();
    let mutual = launch_test_agent(
        |conf| {
            conf.bootstrap(bootstrap.clone())
                .tls_config(mutual_mounts.tls.clone())
                .build()
        },
        tripwire.clone(),
    )
    .await
    .unwrap();

    insert(&plaintext, 1, "from the plaintext agent").await;
    insert(&mutual, 2, "from the mutual agent").await;

    assert!(replicated(&permissive, 1).await);
    assert!(replicated(&permissive, 2).await);
    assert!(replicated(&mutual, 1).await);
    assert!(replicated(&plaintext, 2).await);

    tripwire_tx.send(()).await.ok();
    tripwire_worker.await;
    wait_for_all_pending_handles().await;
}
