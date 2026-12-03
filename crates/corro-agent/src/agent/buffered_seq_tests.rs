use std::time::{Duration, Instant};

use corro_tests::launch_test_agent;
use corro_types::{
    base::{CrsqlDbVersion, CrsqlSeq},
    broadcast::{ChangeSource, ChangeV1, Changeset},
    change::{row_to_change, Change},
};
use spawn::wait_for_all_pending_handles;
use tripwire::Tripwire;

use crate::agent::process_multiple_changes;

// A copy that applied a version out of order can serve two changes of that
// version with one seq: cr-sqlite writes a row's sentinel during the merge of
// a later column change and gives it that change's seq. Every change of such a
// version has to reach a copy that receives it in chunks, which buffers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn buffered_version_keeps_two_changes_with_one_seq() -> eyre::Result<()> {
    _ = tracing_subscriber::fmt::try_init();
    let (tripwire, tripwire_worker, tripwire_tx) = Tripwire::new_simple();
    let writer = launch_test_agent(|conf| conf.build(), tripwire.clone()).await?;
    let receiver = launch_test_agent(|conf| conf.build(), tripwire.clone()).await?;

    writer.agent.pool().write_priority().await?.execute(
        "INSERT INTO tests3 (id, text, text2, num, num2) VALUES (1, 'one', 'two', 3, 4)",
        [],
    )?;
    let mut changes: Vec<Change> = writer
        .agent
        .pool()
        .read()
        .await?
        .prepare(
            r#"SELECT "table", pk, cid, val, col_version, db_version, seq, site_id, cl
                FROM crsql_changes ORDER BY seq"#,
        )?
        .query_map([], row_to_change)?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(changes.len(), 4, "changes: {changes:?}");

    // The second change takes the first change's seq, and seq 1 is a hole.
    changes[1].seq = CrsqlSeq(0);
    let later = changes.split_off(2);
    let chunk = |changes: Vec<Change>, start: u64, end: u64| {
        (
            ChangeV1 {
                actor_id: writer.agent.actor_id(),
                changeset: Changeset::Full {
                    version: CrsqlDbVersion(1),
                    changes,
                    seqs: (CrsqlSeq(start)..=CrsqlSeq(end)).into(),
                    last_seq: CrsqlSeq(3),
                    ts: writer.agent.clock().new_timestamp().into(),
                },
            },
            ChangeSource::Sync,
            Instant::now(),
        )
    };
    process_multiple_changes(
        receiver.agent.clone(),
        receiver.bookie.clone(),
        vec![chunk(changes, 0, 0), chunk(later, 1, 3)],
        Duration::from_secs(5),
    )
    .await?;

    // The complete version applies from the buffer in the background.
    let row = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let row: Option<(String, String, i64, i64)> = receiver
                .agent
                .pool()
                .read()
                .await?
                .query_row(
                    "SELECT text, text2, num, num2 FROM tests3 WHERE id = 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .ok();
            if let Some(row) = row {
                return eyre::Ok(row);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(row, ("one".into(), "two".into(), 3, 4));

    tripwire_tx.send(()).await.ok();
    tripwire_worker.await;
    wait_for_all_pending_handles().await;
    Ok(())
}
