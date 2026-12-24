//! Saved titles as they were last read. A series is hundreds of rows, and
//! Home, Activity and background work ask for the same ones every time
//! anything changes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use crate::catalog::{CatalogId, SavedCatalog};

/// The rows kept at most, some 250 bytes each. What does not fit is read
/// each time: Home goes over every series in turn, so making room for one
/// would only push out the next.
const ROWS: usize = 50_000;

fn rows(saved: &SavedCatalog) -> usize {
    1 + saved.episodes.len() + saved.title.credits.len()
}

#[derive(Default)]
pub(crate) struct Catalogs {
    kept: RefCell<HashMap<CatalogId, Arc<SavedCatalog>>>,
    rows: Cell<usize>,
    /// This transaction saves titles: what it reads may yet change, or be
    /// rolled back.
    saving: Cell<bool>,
}

impl Catalogs {
    pub fn get(&self, id: CatalogId) -> Option<Arc<SavedCatalog>> {
        self.kept.borrow().get(&id).cloned()
    }

    pub fn keep(&self, saved: &Arc<SavedCatalog>) {
        if self.saving.get() {
            return;
        }
        let rows = rows(saved);
        if self.rows.get() + rows <= ROWS {
            self.rows.set(self.rows.get() + rows);
            self.kept.borrow_mut().insert(saved.id, saved.clone());
        }
    }

    /// This title is about to be saved. Nothing is kept until the
    /// transaction is over.
    pub fn outdated(&self, id: Option<CatalogId>) {
        self.saving.set(true);
        let old = id.and_then(|id| self.kept.borrow_mut().remove(&id));
        if let Some(old) = old {
            self.rows.set(self.rows.get() - rows(&old));
        }
    }

    /// The transaction ended.
    pub fn settle(&self) {
        self.saving.set(false);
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
            let held: usize = catalogs.kept.borrow().values().map(|s| rows(s)).sum();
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
}
