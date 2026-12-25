//! What was last read and is asked for again: saved titles, and the history
//! of a profile. A series is hundreds of rows, and Home, Activity and
//! background work ask for the same ones every time anything changes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use torflix_core::ProfileId;
use torflix_core::policy::taste::Watched;

use crate::catalog::{CatalogId, SavedCatalog};

/// The rows kept at most, some 250 bytes each. What does not fit is read
/// each time: Home goes over every series in turn, so making room for one
/// would only push out the next.
const ROWS: usize = 50_000;
/// Only a title that was not asked for in so many askings makes room, which
/// are several readings of Home even with thousands of series.
const FORGOTTEN: u64 = 20_000;

fn rows(saved: &SavedCatalog) -> usize {
    let videos = saved.title.videos.as_ref().map_or(0, Vec::len);
    1 + saved.episodes.len() + saved.title.credits.len() + videos
}

struct Kept {
    saved: Arc<SavedCatalog>,
    /// The asking that last found it.
    used: Cell<u64>,
}

#[derive(Default)]
pub(crate) struct Catalogs {
    kept: RefCell<HashMap<CatalogId, Kept>>,
    rows: Cell<usize>,
    /// How often a title was asked for, and when to look for forgotten ones.
    asked: Cell<u64>,
    look: Cell<u64>,
    /// This transaction saves titles: what it reads may yet change, or be
    /// rolled back.
    saving: Cell<bool>,
}

impl Catalogs {
    pub fn get(&self, id: CatalogId) -> Option<Arc<SavedCatalog>> {
        self.asked.set(self.asked.get() + 1);
        let kept = self.kept.borrow();
        let found = kept.get(&id)?;
        found.used.set(self.asked.get());
        Some(found.saved.clone())
    }

    pub fn keep(&self, saved: &Arc<SavedCatalog>) {
        if self.saving.get() {
            return;
        }
        let rows = rows(saved);
        if self.rows.get() + rows > ROWS {
            self.forget();
        }
        if self.rows.get() + rows <= ROWS {
            self.rows.set(self.rows.get() + rows);
            let kept = Kept {
                saved: saved.clone(),
                used: Cell::new(self.asked.get()),
            };
            self.kept.borrow_mut().insert(saved.id, kept);
        }
    }

    /// Make room of what nobody asks for any more: a series that was seen
    /// to its end, a title whose page was open once.
    fn forget(&self) {
        let now = self.asked.get();
        if now < self.look.get() {
            return;
        }
        let mut kept = self.kept.borrow_mut();
        kept.retain(|_, title| now - title.used.get() <= FORGOTTEN);
        self.rows.set(kept.values().map(|t| rows(&t.saved)).sum());
        // None of these is forgotten before that.
        let oldest = kept.values().map(|t| t.used.get()).min();
        let next = oldest.unwrap_or(now) + FORGOTTEN + 1;
        self.look.set(next.max(now + FORGOTTEN / 20));
    }

    /// This title is about to be saved. Nothing is kept until the
    /// transaction is over.
    pub fn outdated(&self, id: Option<CatalogId>) {
        self.saving.set(true);
        let old = id.and_then(|id| self.kept.borrow_mut().remove(&id));
        if let Some(old) = old {
            self.rows.set(self.rows.get() - rows(&old.saved));
        }
    }

    /// The transaction ended.
    pub fn settle(&self) {
        self.saving.set(false);
    }
}

/// How long a history that nothing changed stays true: episodes air, and
/// with them what there is to watch.
const TRUE_MS: i64 = 60_000;

/// The last history read. Home, the marks on titles and suggestions each
/// want it when anything changes.
#[derive(Default)]
pub(crate) struct LastHistory {
    /// Rows this connection had changed when the transaction began.
    began: Cell<u64>,
    kept: RefCell<Option<KeptHistory>>,
}

struct KeptHistory {
    of: ProfileId,
    changes: u64,
    read_ms: i64,
    titles: Vec<Watched>,
}

impl LastHistory {
    pub fn begin(&self, changes: u64) {
        self.began.set(changes);
    }

    /// `changes` counts every row this connection ever changed, so it tells
    /// whether anything did since.
    pub fn get(&self, profile: ProfileId, changes: u64, now: i64) -> Option<Vec<Watched>> {
        let kept = self.kept.borrow();
        let kept = kept.as_ref()?;
        let still = (kept.read_ms..kept.read_ms + TRUE_MS).contains(&now);
        (kept.of == profile && kept.changes == changes && still).then(|| kept.titles.clone())
    }

    /// Not where this transaction changed something: that may be rolled back.
    pub fn keep(&self, profile: ProfileId, changes: u64, now: i64, history: &[Watched]) {
        if changes == self.began.get() {
            *self.kept.borrow_mut() = Some(KeptHistory {
                of: profile,
                changes,
                read_ms: now,
                titles: history.to_vec(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use torflix_core::catalog::{CatalogTitle, Credit, TitleKind};

    use super::*;

    fn saved(id: CatalogId, credits: usize) -> Arc<SavedCatalog> {
        let credit = Credit {
            name: "Ada".into(),
            role: String::new(),
            cast: true,
        };
        Arc::new(SavedCatalog {
            id,
            title: CatalogTitle {
                kind: TitleKind::Series,
                name: "Coastline".into(),
                original_name: None,
                year: None,
                original_language: None,
                overview: String::new(),
                runtime: None,
                status: String::new(),
                genres: Vec::new(),
                poster: None,
                ids: Vec::new(),
                releases: Vec::new(),
                credits: vec![credit; credits],
                seasons: Vec::new(),
                network: None,
                timezone: None,
                videos: None,
            },
            episodes: Vec::new(),
            refreshed_ms: 0,
        })
    }

    #[test]
    fn never_holds_more_than_its_rows() {
        let catalogs = Catalogs::default();
        for id in 0..10 {
            catalogs.keep(&saved(id, ROWS / 4));
            let kept = catalogs.kept.borrow();
            let held: usize = kept.values().map(|t| rows(&t.saved)).sum();
            assert!(held <= ROWS && held == catalogs.rows.get());
        }
        assert!(catalogs.get(0).is_some() && catalogs.get(9).is_none());
        // One saved anew leaves its room.
        catalogs.outdated(Some(0));
        catalogs.keep(&saved(9, ROWS / 4));
        assert!(catalogs.get(9).is_none(), "nothing is kept while saving");
        catalogs.settle();
        catalogs.keep(&saved(9, ROWS / 4));
        assert!(catalogs.get(0).is_none() && catalogs.get(9).is_some());
    }

    /// Three titles are asked for again and again, and one no more: a new
    /// one takes its place after a while, and none of theirs.
    #[test]
    fn a_forgotten_title_makes_room() {
        let catalogs = Catalogs::default();
        for id in 0..4 {
            catalogs.keep(&saved(id, ROWS / 5));
        }
        let ask = |times: u64| {
            for _ in 0..times {
                assert!((0..3).all(|id| catalogs.get(id).is_some()));
                if catalogs.get(9).is_none() {
                    catalogs.keep(&saved(9, ROWS / 4));
                }
            }
        };
        ask(FORGOTTEN / 8);
        assert!(catalogs.get(9).is_none() && catalogs.kept.borrow().contains_key(&3));
        ask(FORGOTTEN / 4);
        assert!(catalogs.get(9).is_some() && !catalogs.kept.borrow().contains_key(&3));
        let held: usize = catalogs
            .kept
            .borrow()
            .values()
            .map(|t| rows(&t.saved))
            .sum();
        assert_eq!(held, catalogs.rows.get());
    }
}
