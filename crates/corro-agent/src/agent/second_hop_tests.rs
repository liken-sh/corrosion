//! A copy that applies a writer's versions newest first, as sync sends them,
//! can serve a version with two changes at one seq. cr-sqlite writes the
//! sentinel of a recreated row while it merges a later column change, and
//! gives the sentinel that change's seq. A second copy that receives such a
//! version in chunks has to keep both changes.

use std::time::{Duration, Instant};

use spawn::wait_for_all_pending_handles;
use tokio::sync::mpsc;
use tripwire::Tripwire;

use super::progress_fixture::*;
use crate::{agent::process_multiple_changes, transport::Transport};
use corro_types::{
    actor::ActorId,
    base::{CrsqlDbVersion, CrsqlSeq},
    broadcast::{ChangeSource, ChangeV1, Changeset, Timestamp},
    change::{row_to_change, ChunkedChanges},
};
use rusqlite::OptionalExtension;

// The `FullV2` chunks that `handle_need` sends for one version of a full
// need, with `max_buf_size` as the chunk size.
fn chunk_version(
    conn: &rusqlite::Connection,
    actor_id: ActorId,
    version: CrsqlDbVersion,
    max_buf_size: usize,
) -> eyre::Result<Vec<ChangeV1>> {
    let head: Option<(CrsqlSeq, Timestamp)> = conn
        .query_row(
            "SELECT MAX(seq), MAX(ts) FROM crsql_changes WHERE site_id = ? AND db_version = ? GROUP BY db_version",
            rusqlite::params![actor_id, version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((last_seq, ts)) = head else {
        return Ok(vec![]);
    };
    let mut prepped = conn.prepare(
        r#"SELECT "table", pk, cid, val, col_version, db_version, seq, site_id, cl, ts
            FROM crsql_changes WHERE site_id = ? AND db_version = ? ORDER BY seq ASC"#,
    )?;
    let rows = prepped.query_map(rusqlite::params![actor_id, version], row_to_change)?;
    ChunkedChanges::new(rows, CrsqlSeq(0), last_seq, max_buf_size)
        .map(|chunk| {
            let (changes, seqs) = chunk?;
            Ok(ChangeV1 {
                actor_id,
                changeset: Changeset::FullV2 {
                    actor_id,
                    version,
                    changes,
                    seqs,
                    last_seq,
                    ts,
                },
            })
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_hop_copy_keeps_every_change() -> eyre::Result<()> {
    _ = tracing_subscriber::fmt::try_init();
    let (tripwire, tripwire_worker, tripwire_tx) = Tripwire::new_simple();
    let writer = launch_progress_agent(tripwire.clone()).await?;
    let client = reqwest::Client::new();
    write_progress(&client, &writer, "a", 40, 11).await?;
    write_progress(&client, &writer, "a", 40, 12).await?;

    let middle = launch_progress_agent(tripwire.clone()).await?;
    let (rtt_tx, _rtt_rx) = mpsc::channel(1024);
    let transport = Transport::new(&middle.agent.config().gossip, rtt_tx).await?;
    sync_until_caught_up(&middle, &transport, &writer).await?;
    assert_same_rows(&writer, &middle).await?;

    let actor_id = writer.agent.actor_id();
    let mut changes = vec![];
    {
        let conn = middle.agent.pool().read().await?;
        let max: u64 = conn.query_row(
            "SELECT COALESCE(MAX(db_version), 0) FROM crsql_changes WHERE site_id = ?",
            [actor_id],
            |row| row.get(0),
        )?;
        for version in (1..=max).rev() {
            for change in chunk_version(&conn, actor_id, CrsqlDbVersion(version), 64)? {
                changes.push((change, ChangeSource::Sync, Instant::now()));
            }
        }
    }
    let fresh = launch_progress_agent(tripwire.clone()).await?;
    for batch in changes.chunks(23) {
        process_multiple_changes(
            fresh.agent.clone(),
            fresh.bookie.clone(),
            batch.to_vec(),
            Duration::from_secs(60),
        )
        .await?;
    }
    // Fully buffered versions apply in the background.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_same_rows(&writer, &fresh).await?;

    tripwire_tx.send(()).await.ok();
    tripwire_worker.await;
    wait_for_all_pending_handles().await;
    Ok(())
}
