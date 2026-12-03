//! Agents with the progress schema of liken's library-operator, and the
//! transactions its progress store sends, for tests of how a copy refills.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use rand::{Rng, SeedableRng};
use serde_json::json;
use tokio::time::timeout;
use tripwire::Tripwire;

use crate::{agent::run_root::start_with_config, api::peer::parallel_sync, transport::Transport};
use corro_tests::{test_config, TestAgent};
use corro_types::{
    api::{ExecResponse, Statement},
    sync::generate_sync,
};

// A wide table, a table of primary keys only, and a table with one column
// beside its primary key.
const PROGRESS_SCHEMA: &str = r#"
CREATE TABLE plays (
    play TEXT NOT NULL DEFAULT '',
    player TEXT NOT NULL DEFAULT '',
    library TEXT NOT NULL DEFAULT '',
    watch TEXT NOT NULL DEFAULT '',
    started INTEGER NOT NULL DEFAULT 0,
    ended INTEGER NOT NULL DEFAULT 0,
    item INTEGER NOT NULL DEFAULT 0,
    position INTEGER NOT NULL DEFAULT 0,
    duration INTEGER NOT NULL DEFAULT 0,
    phase TEXT NOT NULL DEFAULT '',
    season INTEGER NOT NULL DEFAULT 0,
    episode INTEGER NOT NULL DEFAULT 0,
    recorded INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (play)
);
CREATE TABLE play_people (
    play TEXT NOT NULL DEFAULT '',
    person TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (play, person)
);
CREATE TABLE play_aliases (
    play TEXT NOT NULL DEFAULT '',
    provider TEXT NOT NULL DEFAULT '',
    id TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (play, provider)
);
"#;

pub async fn launch_progress_agent(tripwire: Tripwire) -> eyre::Result<TestAgent> {
    let (tmpdir, conf) = test_config(|conf| conf.build())?;
    std::fs::write(
        tmpdir.path().join("schema").join("progress.sql"),
        PROGRESS_SCHEMA,
    )?;
    let (agent, bookie, _, _) = start_with_config(conf.clone(), tripwire).await?;
    Ok(TestAgent {
        agent,
        bookie,
        tmpdir: Arc::new(tmpdir),
        config: conf,
    })
}

pub async fn transact(
    client: &reqwest::Client,
    ta: &TestAgent,
    statements: serde_json::Value,
) -> eyre::Result<()> {
    let body: Vec<Statement> = serde_json::from_value(statements)?;
    let res = timeout(
        Duration::from_secs(10),
        client
            .post(format!("http://{}/v1/transactions", ta.agent.api_addr()))
            .header(hyper::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&body)?)
            .send(),
    )
    .await??;
    let status = res.status();
    let body: ExecResponse = serde_json::from_slice(&res.bytes().await?)?;
    eyre::ensure!(status.is_success(), "transaction failed: {body:?}");
    Ok(())
}

fn start_play(play: &str, at: i64) -> serde_json::Value {
    json!([
        "INSERT INTO plays (play, started, recorded) VALUES (?, ?, ?) ON CONFLICT (play) DO NOTHING",
        [play, at, at]
    ])
}

fn record_position(play: &str, at: i64, position: i64) -> serde_json::Value {
    json!([
        start_play(play, at),
        [
            "UPDATE plays SET item = ?, position = ?, duration = ?, phase = ?, recorded = ? WHERE play = ? AND ended = 0",
            [1, position, 3600, "running", at, play]
        ]
    ])
}

fn record_audience(
    play: &str,
    at: i64,
    people: &[&str],
    aliases: &[(&str, &str)],
) -> serde_json::Value {
    let mut statements = vec![
        start_play(play, at),
        json!([
            "UPDATE plays SET player = ?, library = ?, season = ?, episode = ? WHERE play = ?",
            ["player-a", "library-a", 1, 2, play]
        ]),
        json!(["DELETE FROM play_people WHERE play = ?", [play]]),
        json!(["DELETE FROM play_aliases WHERE play = ?", [play]]),
    ];
    for person in people {
        statements.push(json!([
            "INSERT INTO play_people (play, person) VALUES (?, ?)",
            [play, person]
        ]));
    }
    for (provider, id) in aliases {
        statements.push(json!([
            "INSERT INTO play_aliases (play, provider, id) VALUES (?, ?, ?)",
            [play, provider, id]
        ]));
    }
    json!(statements)
}

pub fn clear_play(play: &str) -> serde_json::Value {
    json!([
        ["DELETE FROM play_people WHERE play = ?", [play]],
        ["DELETE FROM play_aliases WHERE play = ?", [play]],
        ["DELETE FROM plays WHERE play = ?", [play]]
    ])
}

/// Records `plays` Plays named `{prefix}-{n}`: positions, the audience, the
/// audience again, and a clear of some of them. A second call with the same
/// prefix records the cleared Plays again, which raises their causal length.
pub async fn write_progress(
    client: &reqwest::Client,
    writer: &TestAgent,
    prefix: &str,
    plays: i64,
    seed: u64,
) -> eyre::Result<()> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let people = ["alice", "bob", "carol"];
    for n in 0..plays {
        let play = format!("{prefix}-{n:04}");
        let at = 1000 + n * 10;
        let audience = &people[..rng.random_range(1..=3)];
        let (tmdb, imdb) = (format!("{n}"), format!("tt{n}"));
        let aliases = [("imdb", imdb.as_str()), ("tmdb", tmdb.as_str())];
        transact(client, writer, record_position(&play, at, 0)).await?;
        transact(
            client,
            writer,
            record_audience(&play, at, audience, &aliases),
        )
        .await?;
        for p in 0..rng.random_range(0..5) {
            transact(client, writer, record_position(&play, at + 1 + p, 60 * p)).await?;
        }
        if rng.random_bool(0.3) {
            let audience = record_audience(&play, at + 7, audience, &aliases[1..]);
            transact(client, writer, audience).await?;
        }
        if rng.random_bool(0.15) {
            transact(client, writer, clear_play(&play)).await?;
        }
    }
    Ok(())
}

/// Every row of the three tables, as one string each.
pub async fn table_rows(ta: &TestAgent) -> eyre::Result<BTreeSet<String>> {
    let conn = ta.agent.pool().read().await?;
    let mut rows = BTreeSet::new();
    for query in [
        "SELECT 'plays ' || play || ' ' || player || ' ' || library || ' ' || item || ' ' || position || ' ' || duration || ' ' || phase || ' ' || recorded || ' ' || ended FROM plays",
        "SELECT 'play_people ' || play || ' ' || person FROM play_people",
        "SELECT 'play_aliases ' || play || ' ' || provider || ' ' || id FROM play_aliases",
    ] {
        let mut prepped = conn.prepare(query)?;
        for row in prepped.query_map([], |row| row.get::<_, String>(0))? {
            rows.insert(row?);
        }
    }
    Ok(rows)
}

pub async fn assert_same_rows(expected: &TestAgent, actual: &TestAgent) -> eyre::Result<()> {
    let expected = table_rows(expected).await?;
    let actual = table_rows(actual).await?;
    let missing: Vec<_> = expected.difference(&actual).collect();
    let extra: Vec<_> = actual.difference(&expected).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "the copy differs: {} rows missing, {} rows extra\nmissing: {missing:#?}\nextra: {extra:#?}",
        missing.len(),
        extra.len()
    );
    Ok(())
}

/// Syncs `receiver` from `source` until it needs nothing and has the source's
/// head of the source's own versions.
pub async fn sync_until_caught_up(
    receiver: &TestAgent,
    transport: &Transport,
    source: &TestAgent,
) -> eyre::Result<()> {
    let source_id = source.agent.actor_id();
    for _ in 0..10 {
        parallel_sync(
            &receiver.agent,
            transport,
            vec![(source_id, source.agent.gossip_addr())],
            generate_sync(&receiver.bookie, receiver.agent.actor_id()).await,
        )
        .await?;
        // Fully buffered versions apply in the background.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let state = generate_sync(&receiver.bookie, receiver.agent.actor_id()).await;
        let source_head = generate_sync(&source.bookie, source_id)
            .await
            .heads
            .get(&source_id)
            .copied();
        if state.need.values().all(|n| n.is_empty())
            && state.partial_need.values().all(|p| p.is_empty())
            && state.heads.get(&source_id).copied() == source_head
        {
            return Ok(());
        }
    }
    eyre::bail!(
        "{} did not catch up with {source_id}",
        receiver.agent.actor_id()
    )
}
