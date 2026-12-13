//! Versioned migrations, tracked in SQLite's `user_version`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::Connection;

const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_initial.sql")];

pub const SCHEMA_VERSION: usize = MIGRATIONS.len();

fn version(conn: &Connection) -> Result<usize> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? as usize)
}

/// Where the copy taken before migrating from `version` goes.
pub fn backup_path(path: &Path, version: usize) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".v{version}.bak"));
    path.with_file_name(name)
}

pub fn run(conn: &mut Connection, path: Option<&Path>) -> Result<()> {
    apply(conn, path, MIGRATIONS)
}

fn apply(conn: &mut Connection, path: Option<&Path>, migrations: &[&str]) -> Result<()> {
    let latest = migrations.len();
    let current = version(conn)?;
    if current > latest {
        bail!(
            "This database uses schema {current}, which is newer than this version of Torflix \
             supports ({latest}). Update Torflix to open it."
        );
    }
    if current == latest {
        return Ok(());
    }
    if current > 0
        && let Some(path) = path
    {
        let backup = backup_path(path, current);
        let _ = std::fs::remove_file(&backup);
        conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()])
            .context("Cannot back up the database before upgrading it")?;
        log::info!("Backed up schema {current} before migrating");
    }
    for (index, sql) in migrations.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)
            .with_context(|| format!("Migration {} failed", index + 1))?;
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
        tx.commit()?;
    }
    let violations: i64 =
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })?;
    if violations > 0 {
        bail!("The migrated database has {violations} broken references");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_apply_once() {
        let mut conn = Connection::open_in_memory().unwrap();
        run(&mut conn, None).unwrap();
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION);
        run(&mut conn, None).unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name = 'profiles'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 1);
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        let error = run(&mut conn, None).unwrap_err().to_string();
        assert!(error.contains("newer"), "{error}");
    }

    #[test]
    fn upgrades_back_up_existing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("torflix.db");
        let first = "CREATE TABLE notes (text TEXT);";
        let mut conn = Connection::open(&path).unwrap();
        apply(&mut conn, Some(&path), &[first]).unwrap();
        assert!(
            !backup_path(&path, 0).exists(),
            "a new database needs no copy"
        );
        conn.execute("INSERT INTO notes VALUES ('kept')", [])
            .unwrap();
        apply(
            &mut conn,
            Some(&path),
            &[first, "ALTER TABLE notes ADD n INTEGER;"],
        )
        .unwrap();
        assert_eq!(version(&conn).unwrap(), 2);
        let backup = Connection::open(backup_path(&path, 1)).unwrap();
        assert_eq!(version(&backup).unwrap(), 1);
        let text: String = backup
            .query_row("SELECT text FROM notes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(text, "kept");
    }

    #[test]
    fn a_failed_migration_changes_nothing() {
        let mut conn = Connection::open_in_memory().unwrap();
        let error = apply(
            &mut conn,
            None,
            &["CREATE TABLE a (x);", "CREATE TABLE b (; "],
        );
        assert!(error.is_err());
        assert_eq!(
            version(&conn).unwrap(),
            1,
            "the first migration committed alone"
        );
        let b: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name = 'b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b, 0);
    }
}
