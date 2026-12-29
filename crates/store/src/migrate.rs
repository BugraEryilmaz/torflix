//! Versioned migrations, tracked in SQLite's `user_version`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::Connection;

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_torrents.sql"),
    include_str!("../migrations/0003_catalog.sql"),
    include_str!("../migrations/0004_languages_downloads.sql"),
    include_str!("../migrations/0005_following.sql"),
    include_str!("../migrations/0006_home.sql"),
    include_str!("../migrations/0007_sync.sql"),
    include_str!("../migrations/0008_answer_times.sql"),
    include_str!("../migrations/0009_watchlist.sql"),
    include_str!("../migrations/0010_wanted_downloads.sql"),
    include_str!("../migrations/0011_title_marks.sql"),
    include_str!("../migrations/0012_taste.sql"),
    include_str!("../migrations/0013_release_numbers.sql"),
    include_str!("../migrations/0014_follow_offers.sql"),
    include_str!("../migrations/0015_rating_declines.sql"),
    include_str!("../migrations/0016_automatic_preparation.sql"),
    include_str!("../migrations/0017_trailers.sql"),
    include_str!("../migrations/0018_pick_rounds.sql"),
    include_str!("../migrations/0019_title_ratings.sql"),
    include_str!("../migrations/0020_shared_lists.sql"),
];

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
    // Rebuilding a table drops the old one, which with foreign keys on
    // would cascade to every row referring to it. SQLite's documented
    // procedure turns them off, which only works outside a transaction, and
    // checks the references afterwards.
    let enforced: bool = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
    conn.pragma_update(None, "foreign_keys", false)?;
    let result = migrations
        .iter()
        .enumerate()
        .skip(current)
        .try_for_each(|(index, sql)| {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)
                .with_context(|| format!("Migration {} failed", index + 1))?;
            let violations: i64 =
                tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                    r.get(0)
                })?;
            if violations > 0 {
                bail!(
                    "Migration {} left {violations} broken references",
                    index + 1
                );
            }
            tx.pragma_update(None, "user_version", (index + 1) as i64)?;
            tx.commit()?;
            Ok(())
        });
    conn.pragma_update(None, "foreign_keys", enforced)?;
    result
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
    fn the_torrent_migration_keeps_existing_history() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        apply(&mut conn, None, &MIGRATIONS[..1]).unwrap();
        conn.execute_batch(
            "INSERT INTO profiles (id, name, created_ms) VALUES (1, 'Ada', 0);
             INSERT INTO works (id, kind, title, created_ms) VALUES (7, 'local', 'Film', 0);
             INSERT INTO local_files VALUES (7, '/films/Film.mkv', 10);
             INSERT INTO progress (profile_id, work_id, position_ms) VALUES (1, 7, 5000);
             INSERT INTO watch_events (profile_id, work_id, kind, at_ms)
                 VALUES (1, 7, 'started', 0);",
        )
        .unwrap();
        run(&mut conn, None).unwrap();
        assert_eq!(version(&conn).unwrap(), SCHEMA_VERSION);
        let kept: (String, i64, i64, i64, i64) = conn
            .query_row(
                "SELECT w.title, w.provisional, f.size, p.position_ms,
                        (SELECT count(*) FROM watch_events)
                 FROM works w JOIN local_files f ON f.work_id = w.id
                 JOIN progress p ON p.work_id = w.id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(kept, ("Film".into(), 1, 10, 5000, 1));
        let enforced: bool = conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert!(enforced, "foreign keys are back on");
        // References to the rebuilt table still cascade.
        conn.execute("DELETE FROM works WHERE id = 7", []).unwrap();
        let left: i64 = conn
            .query_row("SELECT count(*) FROM progress", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn the_language_migration_turns_single_languages_into_lists() {
        let mut conn = Connection::open_in_memory().unwrap();
        apply(&mut conn, None, &MIGRATIONS[..3]).unwrap();
        conn.execute_batch(
            r#"INSERT INTO profiles (id, name, created_ms) VALUES (1, 'Ada', 0), (2, 'Grace', 0), (3, 'Lin', 0);
               INSERT INTO profile_settings VALUES
                   (1, '{"audio_language": "fr", "subtitle_language": "de", "volume": 40}'),
                   (2, '{"audio_language": null}'),
                   (3, 'not json');"#,
        )
        .unwrap();
        run(&mut conn, None).unwrap();
        let json = |id: i64| -> String {
            conn.query_row(
                "SELECT json FROM profile_settings WHERE profile_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        let ada: serde_json::Value = serde_json::from_str(&json(1)).unwrap();
        assert_eq!(ada["audio_languages"], serde_json::json!(["fr"]));
        assert_eq!(ada["subtitle_languages"], serde_json::json!(["de"]));
        assert_eq!(ada["volume"], 40);
        assert!(ada.get("audio_language").is_none());
        // Original audio was the absence of a language: the default list.
        assert_eq!(json(2), "{}");
        assert_eq!(json(3), "not json", "unreadable settings are left to load");
    }

    /// Ratings and what was turned down stay as they were, and marks that an
    /// older version could not read are asked for once more.
    #[test]
    fn the_taste_migration_keeps_what_was_said() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        apply(&mut conn, None, &MIGRATIONS[..11]).unwrap();
        conn.execute_batch(
            "INSERT INTO profiles (id, name, created_ms) VALUES (1, 'Ada', 0);
             INSERT INTO title_marks VALUES
                 (1, 'series', 70523, -1, -1, 'rating', 9, 5, 6, 1, 'Dark', 2017),
                 (1, 'series', 70523, 1, 2, 'rating', 7, 5, 6, 0, NULL, NULL);",
        )
        .unwrap();
        run(&mut conn, None).unwrap();
        let kept: (i64, i64, i64, String) = conn
            .query_row(
                "SELECT count(*), max(value), sum(sent), max(name) FROM title_marks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(kept, (2, 9, 1, "Dark".into()));
        conn.execute_batch(
            "INSERT INTO title_marks VALUES
                 (1, 'series', 1, -1, -1, 'opinion', 4, 5, 6, 0, NULL, NULL);
             DELETE FROM profiles;",
        )
        .unwrap();
        let left: i64 = conn
            .query_row("SELECT count(*) FROM title_marks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "they go with their profile");
    }

    /// A series that had an episode announced and is not followed any more
    /// was stopped on purpose, before stopping was kept.
    #[test]
    fn the_follow_offer_migration_keeps_what_was_stopped() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        apply(&mut conn, None, &MIGRATIONS[..13]).unwrap();
        conn.execute_batch(
            "INSERT INTO profiles (id, name, created_ms) VALUES (1, 'Ada', 0), (2, 'Bo', 0);
             INSERT INTO catalog_titles (id, kind, name, refreshed_ms) VALUES
                 (7, 'series', 'Dark', 0), (71, 'series', 'Harbour', 0), (8, 'series', 'Tide', 0);
             INSERT INTO follows (profile_id, catalog_id, added_ms) VALUES (1, 71, 0);
             INSERT INTO notifications (profile_id, key, kind, title, body, created_ms) VALUES
                 (1, 'release:7:1:1', 'release', '', '', 3), (1, 'ready:7:1:1', 'ready', '', '', 4),
                 (1, 'release:71:1:1', 'release', '', '', 5),
                 (2, 'release:71:1:1', 'release', '', '', 6);",
        )
        .unwrap();
        run(&mut conn, None).unwrap();
        let declined: Vec<(i64, i64)> = conn
            .prepare("SELECT profile_id, catalog_id FROM follow_declines ORDER BY 1, 2")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(declined, [(1, 7), (2, 71)]);
    }

    /// Every profile starts from the automatic amount, whatever number an
    /// older version saved. A number chosen afterwards stays.
    #[test]
    fn the_preparation_migration_moves_profiles_to_automatic_once() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        apply(&mut conn, None, &MIGRATIONS[..15]).unwrap();
        // As version 15 wrote them, with preparation on and off.
        conn.execute_batch(
            r#"INSERT INTO profiles (id, name, created_ms)
                   VALUES (1, 'Ada', 0), (2, 'Bo', 0), (3, 'Cy', 0);
               INSERT INTO profile_settings VALUES
                   (1, '{"volume":40,"prepare":true,"prepare_minutes":10,"notify_ready":false}'),
                   (2, '{"prepare":false,"prepare_minutes":3}'),
                   (3, 'not json');
               INSERT INTO catalog_titles (id, kind, name, refreshed_ms)
                   VALUES (7, 'series', 'Dark', 0);
               INSERT INTO follows (profile_id, catalog_id, prepare, added_ms)
                   VALUES (1, 7, 1, 5);"#,
        )
        .unwrap();
        run(&mut conn, None).unwrap();
        let json = |conn: &Connection, id: i64| -> String {
            conn.query_row(
                "SELECT json FROM profile_settings WHERE profile_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            json(&conn, 1),
            r#"{"volume":40,"prepare":true,"notify_ready":false}"#
        );
        assert_eq!(json(&conn, 2), r#"{"prepare":false}"#);
        assert_eq!(json(&conn, 3), "not json");
        let follow: (i64, Option<i64>) = conn
            .query_row("SELECT added_ms, opened_ms FROM follows", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(follow, (5, None));

        // As this version saves a number the viewer chose.
        let chosen = r#"{"prepare":true,"prepare_minutes":5}"#;
        conn.execute(
            "UPDATE profile_settings SET json = ?1 WHERE profile_id = 1",
            [chosen],
        )
        .unwrap();
        run(&mut conn, None).unwrap();
        assert_eq!(json(&conn, 1), chosen);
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

    /// What was followed and listed before devices shared it goes out too.
    #[test]
    fn lists_kept_before_are_shared() {
        let mut conn = Connection::open_in_memory().unwrap();
        apply(&mut conn, None, &MIGRATIONS[..19]).unwrap();
        conn.execute_batch(
            "INSERT INTO profiles (id, name, created_ms) VALUES (1, 'Ada', 0);
             INSERT INTO catalog_titles (id, kind, name, refreshed_ms)
                 VALUES (7, 'series', 'Dark', 0), (8, 'series', 'Known to TVmaze alone', 0);
             INSERT INTO catalog_ids VALUES (7, 'tmdb-tv', '70523'), (8, 'tvmaze', '5');
             INSERT INTO follows (profile_id, catalog_id, notify, added_ms)
                 VALUES (1, 7, 0, 40), (1, 8, 1, 41);
             INSERT INTO title_feedback (profile_id, kind, tmdb_id, favorite, name, updated_ms,
                                         watchlist_ms)
                 VALUES (1, 'movie', 603, 1, 'Film', 50, 60);
             INSERT INTO title_marks (profile_id, kind, tmdb_id, what, value, at_ms, changed_ms,
                                      sent)
                 VALUES (1, 'movie', 603, 'rating', 8, 1, 2, 1);",
        )
        .unwrap();
        run(&mut conn, None).unwrap();
        let marks: Vec<(i64, String, i64, i64, bool)> = conn
            .prepare("SELECT tmdb_id, what, value, changed_ms, sent FROM title_marks ORDER BY what")
            .unwrap()
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            marks,
            [
                (603, "favorite".into(), 1, 50, false),
                (70523, "follow".into(), 2, 40, false),
                (603, "rating".into(), 8, 2, true),
                (603, "watchlist".into(), 1, 60, false),
            ]
        );
    }
}
