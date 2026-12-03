//! The key of `__corro_buffered_changes`.
//!
//! A version can carry two changes with one seq: cr-sqlite gives the sentinel
//! that it writes during a merge the seq of the column change it merged, so a
//! copy that applied a version out of order serves both changes at that seq.
//! A buffer keyed on `(site_id, db_version, seq)` keeps only the first of the
//! two, and the version counts as complete without the other. The key adds
//! the change's table, primary key, and column, so the buffer keeps every
//! change, and stores once the same change that two peers send.

use rusqlite::Transaction;

pub fn key_buffered_changes_by_change(tx: &Transaction) -> rusqlite::Result<()> {
    // The check lets the migration run on a table that already has the key.
    let key_columns: i64 = tx.query_row(
        "SELECT count(*) FROM pragma_table_info('__corro_buffered_changes') WHERE pk > 0",
        [],
        |row| row.get(0),
    )?;
    if key_columns == 6 {
        return Ok(());
    }

    // The buffer is transient, so copying it into a table with the new key
    // keeps every change that a running agent had buffered.
    tx.execute_batch(&format!(
        r#"
            {CREATE_BUFFERED_CHANGES_NEW}

            INSERT INTO __corro_buffered_changes_new
                ("table", pk, cid, val, col_version, db_version, site_id, seq, cl, ts)
            SELECT "table", pk, cid, val, col_version, db_version, site_id, seq, cl, ts
                FROM __corro_buffered_changes;

            DROP TABLE __corro_buffered_changes;
            ALTER TABLE __corro_buffered_changes_new RENAME TO __corro_buffered_changes;
        "#
    ))
}

const CREATE_BUFFERED_CHANGES_NEW: &str = r#"
    CREATE TABLE __corro_buffered_changes_new (
        "table" TEXT NOT NULL,
        pk BLOB NOT NULL,
        cid TEXT NOT NULL,
        val ANY,
        col_version INTEGER NOT NULL,
        db_version INTEGER NOT NULL,
        site_id BLOB NOT NULL,
        seq INTEGER NOT NULL,
        cl INTEGER NOT NULL,
        ts TEXT NOT NULL,

        PRIMARY KEY (site_id, db_version, seq, "table", pk, cid)
    ) WITHOUT ROWID;
"#;

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    const OLD_TABLE: &str = r#"
        CREATE TABLE __corro_buffered_changes (
            "table" TEXT NOT NULL,
            pk BLOB NOT NULL,
            cid TEXT NOT NULL,
            val ANY,
            col_version INTEGER NOT NULL,
            db_version INTEGER NOT NULL,
            site_id BLOB NOT NULL,
            seq INTEGER NOT NULL,
            cl INTEGER NOT NULL,
            ts TEXT NOT NULL,
            PRIMARY KEY (site_id, db_version, seq)
        ) WITHOUT ROWID;
        INSERT INTO __corro_buffered_changes VALUES ('t', X'01', 'a', 1, 1, 7, X'AA', 0, 1, '0');
    "#;

    const INSERT_CHANGE: &str = r#"
        INSERT INTO __corro_buffered_changes
            ("table", pk, cid, val, col_version, db_version, site_id, seq, cl, ts)
        VALUES ('t', X'01', ?1, NULL, 1, 7, X'AA', 0, 1, '0')
        ON CONFLICT DO NOTHING
    "#;

    #[test]
    fn migration_keeps_buffered_rows_and_two_changes_with_one_seq() -> rusqlite::Result<()> {
        let mut conn = Connection::open_in_memory()?;
        conn.execute_batch(OLD_TABLE)?;

        let tx = conn.transaction()?;
        key_buffered_changes_by_change(&tx)?;
        key_buffered_changes_by_change(&tx)?;
        tx.commit()?;

        conn.execute(INSERT_CHANGE, ["-1"])?;
        conn.execute(INSERT_CHANGE, ["-1"])?;
        let cids: Vec<String> = conn
            .prepare("SELECT cid FROM __corro_buffered_changes ORDER BY cid")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(cids, ["-1", "a"]);
        Ok(())
    }

    #[test]
    fn migrate_twice_on_a_fresh_database_keys_the_buffer_by_change() -> rusqlite::Result<()> {
        let mut conn = crate::sqlite::CrConn::init(Connection::open_in_memory()?)?;
        crate::sqlite::setup_conn(&conn)?;
        let clock = std::sync::Arc::new(uhlc::HLC::default());
        crate::agent::migrate(clock.clone(), &mut conn)?;
        crate::agent::migrate(clock, &mut conn)?;

        conn.execute(INSERT_CHANGE, ["-1"])?;
        conn.execute(INSERT_CHANGE, ["id"])?;
        conn.execute(INSERT_CHANGE, ["id"])?;
        let count: i64 =
            conn.query_row("SELECT count(*) FROM __corro_buffered_changes", [], |row| {
                row.get(0)
            })?;
        assert_eq!(count, 2);
        Ok(())
    }
}
