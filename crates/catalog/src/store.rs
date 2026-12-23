//! The working database of the catalog: everything read so far, and how far
//! each source was read. The app never opens it; it reads the index made
//! from it.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::research::Record;
use crate::sources::{Facts, Label, Link, Listed};

const SCHEMA: i64 = 1;

const TABLES: &str = "
CREATE TABLE shows (
    maze INTEGER PRIMARY KEY,
    data TEXT NOT NULL,
    first_seen TEXT NOT NULL,
    changed TEXT NOT NULL,
    seen TEXT NOT NULL,
    gone INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE links (
    item TEXT NOT NULL,
    tmdb INTEGER NOT NULL,
    maze INTEGER,
    imdb INTEGER,
    tvdb INTEGER
) STRICT;
CREATE TABLE facts (
    item TEXT PRIMARY KEY,
    data TEXT NOT NULL,
    fetched TEXT NOT NULL
) STRICT;
CREATE TABLE labels (
    item TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    code TEXT NOT NULL
) STRICT;
CREATE TABLE records (
    maze INTEGER PRIMARY KEY,
    data TEXT NOT NULL,
    taken TEXT NOT NULL
) STRICT;
CREATE TABLE queue (
    maze INTEGER PRIMARY KEY,
    why TEXT NOT NULL,
    worth REAL NOT NULL,
    tries INTEGER NOT NULL DEFAULT 0,
    after TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT ''
) STRICT;
CREATE TABLE vectors (
    maze INTEGER NOT NULL,
    encoder TEXT NOT NULL,
    input TEXT NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (maze, encoder)
) STRICT, WITHOUT ROWID;
CREATE TABLE marks (
    name TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
CREATE TABLE runs (
    id INTEGER PRIMARY KEY,
    period TEXT NOT NULL,
    started TEXT NOT NULL,
    ended TEXT,
    state TEXT NOT NULL,
    report TEXT NOT NULL DEFAULT ''
) STRICT;
";

pub struct Store {
    db: Connection,
}

/// What a page of the listing changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub new: usize,
    pub changed: usize,
    pub same: usize,
}

/// A series waiting for research.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Waiting {
    pub maze: u32,
    pub why: String,
    pub worth: f64,
    pub tries: u32,
    pub note: String,
}

/// A series as listed, and since when it is known.
#[derive(Clone, Debug)]
pub struct Known {
    pub listed: Listed,
    pub first_seen: String,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db =
            Connection::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
        Self::with(db)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::with(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn with(mut db: Connection) -> Result<Self> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            version <= SCHEMA,
            "The catalog was written by a newer version of Torflix"
        );
        if version == 0 {
            let change = db.transaction()?;
            change.execute_batch(TABLES)?;
            change.pragma_update(None, "user_version", SCHEMA)?;
            change.commit()?;
        }
        Ok(Self { db })
    }

    pub fn mark(&self, name: &str) -> Result<Option<String>> {
        let mut get = self
            .db
            .prepare_cached("SELECT value FROM marks WHERE name = ?1")?;
        Ok(get.query_row([name], |r| r.get(0)).optional()?)
    }

    pub fn set_mark(&self, name: &str, value: &str) -> Result<()> {
        set_mark(&self.db, name, value)
    }

    pub fn clear_mark(&self, name: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM marks WHERE name = ?1", [name])?;
        Ok(())
    }

    /// Put away a page of the listing together with where to go on, so that
    /// a run that stops here goes on after it.
    pub fn put_listed(
        &mut self,
        page: &[Listed],
        today: &str,
        next: (&str, &str),
    ) -> Result<Changes> {
        let change = self.db.transaction()?;
        let mut changes = Changes::default();
        for listed in page {
            let data = serde_json::to_string(listed)?;
            let old: Option<String> = change
                .prepare_cached("SELECT data FROM shows WHERE maze = ?1")?
                .query_row([listed.id], |r| r.get(0))
                .optional()?;
            match old {
                None => changes.new += 1,
                Some(old) if differs(&old, listed) => changes.changed += 1,
                Some(_) => changes.same += 1,
            }
            change
                .prepare_cached(
                    "INSERT INTO shows (maze, data, first_seen, changed, seen) VALUES (?1, ?2, ?3, ?3, ?3)
                     ON CONFLICT (maze) DO UPDATE SET
                        changed = CASE WHEN data = excluded.data THEN changed ELSE excluded.changed END,
                        data = excluded.data, seen = excluded.seen, gone = 0",
                )?
                .execute(params![listed.id, data, today])?;
        }
        set_mark(&change, next.0, next.1)?;
        change.commit()?;
        Ok(changes)
    }

    /// What was not listed since `since` is no longer there. TVmaze deletes
    /// series that were entered twice.
    pub fn sweep(&self, since: &str) -> Result<usize> {
        let gone = "UPDATE shows SET gone = 1 WHERE gone = 0 AND seen < ?1";
        Ok(self.db.execute(gone, [since])?)
    }

    pub fn shows(&self) -> Result<Vec<Known>> {
        let mut get = self
            .db
            .prepare("SELECT data, first_seen FROM shows WHERE gone = 0 ORDER BY maze")?;
        let rows = get.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
        rows.map(|row| {
            let (data, first_seen) = row?;
            Ok(Known {
                listed: serde_json::from_str(&data)?,
                first_seen,
            })
        })
        .collect()
    }

    pub fn show(&self, maze: u32) -> Result<Option<Listed>> {
        let mut get = self
            .db
            .prepare_cached("SELECT data FROM shows WHERE maze = ?1 AND gone = 0")?;
        let data: Option<String> = get.query_row([maze], |r| r.get(0)).optional()?;
        Ok(data.map(|d| serde_json::from_str(&d)).transpose()?)
    }

    /// Wikidata's numbers, all of them at once: one taken back is gone.
    pub fn put_links(&mut self, links: &[Link]) -> Result<()> {
        let change = self.db.transaction()?;
        change.execute("DELETE FROM links", [])?;
        for link in links {
            change
                .prepare_cached("INSERT INTO links VALUES (?1, ?2, ?3, ?4, ?5)")?
                .execute(params![
                    link.item, link.tmdb, link.maze, link.imdb, link.tvdb
                ])?;
        }
        Ok(change.commit()?)
    }

    pub fn links(&self) -> Result<Vec<Link>> {
        let mut get = self
            .db
            .prepare("SELECT * FROM links ORDER BY item, tmdb, maze, imdb, tvdb")?;
        let rows = get.query_map([], |r| {
            Ok(Link {
                item: r.get(0)?,
                tmdb: r.get(1)?,
                maze: r.get(2)?,
                imdb: r.get(3)?,
                tvdb: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn put_facts(&mut self, facts: &BTreeMap<String, Facts>, today: &str) -> Result<()> {
        let change = self.db.transaction()?;
        for (item, facts) in facts {
            change
                .prepare_cached("INSERT OR REPLACE INTO facts VALUES (?1, ?2, ?3)")?
                .execute(params![item, serde_json::to_string(facts)?, today])?;
        }
        Ok(change.commit()?)
    }

    /// The facts of every item, with the day they were read.
    pub fn facts(&self) -> Result<HashMap<String, (Facts, String)>> {
        let mut get = self.db.prepare("SELECT item, data, fetched FROM facts")?;
        let rows = get.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?)))?;
        rows.map(|row| {
            let (item, data, fetched) = row?;
            Ok((item, (serde_json::from_str(&data)?, fetched)))
        })
        .collect()
    }

    pub fn put_labels(&mut self, labels: &BTreeMap<String, Label>) -> Result<()> {
        let change = self.db.transaction()?;
        for (item, label) in labels {
            change
                .prepare_cached("INSERT OR REPLACE INTO labels VALUES (?1, ?2, ?3)")?
                .execute(params![item, label.name, label.code])?;
        }
        Ok(change.commit()?)
    }

    pub fn labels(&self) -> Result<HashMap<String, Label>> {
        let mut get = self.db.prepare("SELECT item, name, code FROM labels")?;
        let rows = get.query_map([], |r| {
            let label = Label {
                name: r.get(1)?,
                code: r.get(2)?,
            };
            Ok((r.get(0)?, label))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Take a record in, and the series off the queue.
    pub fn put_record(&mut self, record: &Record, today: &str) -> Result<()> {
        let change = self.db.transaction()?;
        change.execute(
            "INSERT OR REPLACE INTO records VALUES (?1, ?2, ?3)",
            params![record.maze, serde_json::to_string(record)?, today],
        )?;
        change.execute("DELETE FROM queue WHERE maze = ?1", [record.maze])?;
        Ok(change.commit()?)
    }

    pub fn records(&self) -> Result<HashMap<u32, Record>> {
        let mut get = self.db.prepare("SELECT maze, data FROM records")?;
        let rows = get.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (maze, data) = row?;
            Ok((maze, serde_json::from_str(&data)?))
        })
        .collect()
    }

    /// Queue these series and no others. What waits already keeps its
    /// tries, and gets its new worth.
    pub fn enqueue(&mut self, wanted: &[(u32, &str, f64)]) -> Result<usize> {
        let change = self.db.transaction()?;
        let mut new = 0;
        let keep = serde_json::to_string(&wanted.iter().map(|w| w.0).collect::<Vec<_>>())?;
        change.execute(
            "DELETE FROM queue WHERE maze NOT IN (SELECT value FROM json_each(?1))",
            [keep],
        )?;
        for (maze, why, worth) in wanted {
            let known: bool = change
                .prepare_cached("SELECT EXISTS (SELECT 1 FROM queue WHERE maze = ?1)")?
                .query_row([maze], |r| r.get(0))?;
            new += usize::from(!known);
            change
                .prepare_cached(
                    "INSERT INTO queue (maze, why, worth) VALUES (?1, ?2, ?3)
                     ON CONFLICT (maze) DO UPDATE SET worth = excluded.worth",
                )?
                .execute(params![maze, why, worth])?;
        }
        change.commit()?;
        Ok(new)
    }

    /// The series most worth researching now.
    pub fn waiting(&self, most: usize, today: &str) -> Result<Vec<Waiting>> {
        let mut get = self.db.prepare(
            "SELECT maze, why, worth, tries, note FROM queue WHERE after <= ?1
             ORDER BY worth DESC, maze LIMIT ?2",
        )?;
        let rows = get.query_map(params![today, most as i64], |r| {
            Ok(Waiting {
                maze: r.get(0)?,
                why: r.get(1)?,
                worth: r.get(2)?,
                tries: r.get(3)?,
                note: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn queued(&self) -> Result<usize> {
        Ok(self
            .db
            .query_row("SELECT count(*) FROM queue", [], |r| r.get(0))?)
    }

    /// Research of a series came to nothing. It is tried again later, and
    /// after three times not at all until something about it changes.
    pub fn defer(&self, maze: u32, after: &str, note: &str) -> Result<()> {
        self.db.execute(
            "UPDATE queue SET tries = tries + 1, note = ?3,
                after = CASE WHEN tries >= 2 THEN '9999-12-31' ELSE ?2 END WHERE maze = ?1",
            params![maze, after, note],
        )?;
        Ok(())
    }

    /// What each vector of an encoder was made from.
    pub fn inputs(&self, encoder: &str) -> Result<HashMap<u32, String>> {
        let mut get = self
            .db
            .prepare("SELECT maze, input FROM vectors WHERE encoder = ?1")?;
        let rows = get.query_map([encoder], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn put_vectors(&mut self, encoder: &str, made: &[(u32, String, Vec<f32>)]) -> Result<()> {
        let change = self.db.transaction()?;
        for (maze, input, vector) in made {
            let data: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
            change
                .prepare_cached("INSERT OR REPLACE INTO vectors VALUES (?1, ?2, ?3, ?4)")?
                .execute(params![maze, encoder, input, data])?;
        }
        Ok(change.commit()?)
    }

    /// The vectors of one encoder, never of two.
    pub fn vectors(&self, encoder: &str) -> Result<HashMap<u32, Vec<f32>>> {
        let mut get = self
            .db
            .prepare("SELECT maze, data FROM vectors WHERE encoder = ?1")?;
        let rows = get.query_map([encoder], |r| {
            let data: Vec<u8> = r.get(1)?;
            let floats = data.as_chunks::<4>().0.iter();
            Ok((r.get(0)?, floats.map(|b| f32::from_le_bytes(*b)).collect()))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn start_run(&self, period: &str, now: &str) -> Result<i64> {
        // One that never ended was cut short.
        self.db.execute(
            "UPDATE runs SET state = 'cut short', ended = ?1 WHERE ended IS NULL",
            [now],
        )?;
        self.db.execute(
            "INSERT INTO runs (period, started, state) VALUES (?1, ?2, 'running')",
            [period, now],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn end_run(&self, id: i64, now: &str, state: &str, report: &str) -> Result<()> {
        self.db.execute(
            "UPDATE runs SET ended = ?2, state = ?3, report = ?4 WHERE id = ?1",
            params![id, now, state, report],
        )?;
        Ok(())
    }

    /// Whether a period has a run that did all it set out to.
    pub fn done(&self, period: &str) -> Result<bool> {
        let any = "SELECT EXISTS (SELECT 1 FROM runs WHERE period = ?1 AND state = 'done')";
        Ok(self.db.query_row(any, [period], |r| r.get(0))?)
    }

    /// The last runs, the newest first: period, start, state.
    pub fn runs(&self, most: usize) -> Result<Vec<(String, String, String)>> {
        let mut get = self
            .db
            .prepare("SELECT period, started, state FROM runs ORDER BY id DESC LIMIT ?1")?;
        let rows = get.query_map([most as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn set_mark(db: &Connection, name: &str, value: &str) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO marks VALUES (?1, ?2)")?
        .execute([name, value])?;
    Ok(())
}

/// Whether a series changed in what it is, not only in how many look at it.
fn differs(old: &str, new: &Listed) -> bool {
    let Ok(old) = serde_json::from_str::<Listed>(old) else {
        return true;
    };
    let still = Listed {
        fame: new.fame,
        rating: new.rating,
        updated: new.updated,
        ..old
    };
    still != *new
}
