//! A version can carry two changes with one seq. cr-sqlite gives the sentinel
//! that it writes during a merge the seq of the column change it merged, so a
//! copy that applied a version out of order serves both changes at that seq.
//! The chunker has to send both, and has to put them in the same chunk, so
//! that a chunk's seq range names every change that it carries.

use super::*;
use crate::base::dbsr;

fn change(seq: u64, cid: &str) -> Change {
    Change {
        cid: cid.into(),
        seq: CrsqlSeq(seq),
        ..Default::default()
    }
}

fn changeset(changes: &[Change]) -> (ChangesetPerTable, usize) {
    let mut changeset = ChangesetPerTable::default();
    let size = changes.iter().map(|c| changeset.insert(c.clone())).sum();
    (changeset, size)
}

#[test]
fn chunker_sends_every_change_at_the_last_seq() {
    let changes = [change(0, "a"), change(1, "-1"), change(1, "b")];
    let mut chunker = ChunkedChanges::new(
        changes.iter().cloned().map(Ok),
        CrsqlSeq(0),
        CrsqlSeq(1),
        100_000,
    );

    assert_eq!(
        chunker.next(),
        Some(Ok((changeset(&changes).0, dbsr!(0, 1))))
    );
    assert_eq!(chunker.next(), None);
}

#[test]
fn chunker_keeps_changes_with_one_seq_in_one_chunk() {
    let changes = [
        change(0, "a"),
        change(1, "-1"),
        change(1, "b"),
        change(2, "c"),
    ];
    // The size limit falls between the two changes at seq 1.
    let (_, size) = changeset(&changes[..2]);
    let mut chunker = ChunkedChanges::new(
        changes.iter().cloned().map(Ok),
        CrsqlSeq(0),
        CrsqlSeq(2),
        size,
    );

    assert_eq!(
        chunker.next(),
        Some(Ok((changeset(&changes[..3]).0, dbsr!(0, 1))))
    );
    assert_eq!(
        chunker.next(),
        Some(Ok((changeset(&changes[3..]).0, dbsr!(2, 2))))
    );
    assert_eq!(chunker.next(), None);
}
