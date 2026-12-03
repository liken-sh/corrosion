//! Clearing progress deletes a Play and its child rows in one transaction.
//! A copy that misses the delete keeps the rows, and no later sync repairs
//! them, so each copy has to receive it.

use spawn::wait_for_all_pending_handles;
use tokio::sync::mpsc;
use tripwire::Tripwire;

use super::progress_fixture::*;
use crate::transport::Transport;

async fn clear_plays(
    client: &reqwest::Client,
    writer: &corro_tests::TestAgent,
) -> eyre::Result<()> {
    for n in (0..40).step_by(3) {
        transact(client, writer, clear_play(&format!("a-{n:04}"))).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_copy_receives_deletes() -> eyre::Result<()> {
    _ = tracing_subscriber::fmt::try_init();
    let (tripwire, tripwire_worker, tripwire_tx) = Tripwire::new_simple();
    let writer = launch_progress_agent(tripwire.clone()).await?;
    let client = reqwest::Client::new();
    write_progress(&client, &writer, "a", 40, 21).await?;
    clear_plays(&client, &writer).await?;

    let fresh = launch_progress_agent(tripwire.clone()).await?;
    let (rtt_tx, _rtt_rx) = mpsc::channel(1024);
    let transport = Transport::new(&fresh.agent.config().gossip, rtt_tx).await?;
    sync_until_caught_up(&fresh, &transport, &writer).await?;
    assert_same_rows(&writer, &fresh).await?;

    tripwire_tx.send(()).await.ok();
    tripwire_worker.await;
    wait_for_all_pending_handles().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copy_that_holds_the_rows_receives_deletes() -> eyre::Result<()> {
    _ = tracing_subscriber::fmt::try_init();
    let (tripwire, tripwire_worker, tripwire_tx) = Tripwire::new_simple();
    let writer = launch_progress_agent(tripwire.clone()).await?;
    let client = reqwest::Client::new();
    write_progress(&client, &writer, "a", 40, 22).await?;

    let copy = launch_progress_agent(tripwire.clone()).await?;
    let (rtt_tx, _rtt_rx) = mpsc::channel(1024);
    let transport = Transport::new(&copy.agent.config().gossip, rtt_tx).await?;
    sync_until_caught_up(&copy, &transport, &writer).await?;
    assert_same_rows(&writer, &copy).await?;

    clear_plays(&client, &writer).await?;
    sync_until_caught_up(&copy, &transport, &writer).await?;
    assert_same_rows(&writer, &copy).await?;

    tripwire_tx.send(()).await.ok();
    tripwire_worker.await;
    wait_for_all_pending_handles().await;
    Ok(())
}
