//! Making the profile's suggestions in the background.

use std::collections::HashSet;
use std::sync::Arc;

use torflix_app::recommend::{self, Fetch, With};
use torflix_core::ProfileId;

use crate::core::{Change, Inner, lock};

/// What is known of the suggestions made since the app started.
#[derive(Default)]
pub(crate) struct Suggesting {
    running: bool,
    again: bool,
    /// What they were last made from.
    stamp: Option<u64>,
    /// Whose they are.
    of: Option<ProfileId>,
    with: With,
    /// What TMDB said it does not have.
    gone: HashSet<Fetch>,
}

/// They are made on a thread of their own, which may take its time.
struct Host;

impl recommend::Host for Host {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    async fn work<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> T {
        work()
    }
}

impl Inner {
    /// Make the suggestions again if anything they are made from changed,
    /// and ask TMDB for what is missing. Does not block.
    pub fn suggest(self: &Arc<Self>) {
        let mut state = lock(&self.suggesting);
        if state.running {
            state.again = true;
            return;
        }
        state.running = true;
        drop(state);
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            while let Some(inner) = weak.upgrade() {
                if let Err(e) = inner.make_suggestions() {
                    log::warn!("Suggestions could not be made: {e:#}");
                }
                let mut state = lock(&inner.suggesting);
                if !std::mem::take(&mut state.again) {
                    state.running = false;
                    break;
                }
            }
        });
    }

    /// The model or the catalog behind them is another.
    pub fn suggest_anew(self: &Arc<Self>) {
        lock(&self.suggesting).stamp = None;
        self.suggest();
    }

    fn make_suggestions(&self) -> anyhow::Result<()> {
        let Some(profile) = self.profile() else {
            return Ok(());
        };
        // Nothing is asked for twice, so this comes to an end.
        let mut asked: HashSet<Fetch> = HashSet::new();
        let mut last_round = false;
        loop {
            let stamp = {
                let mut state = lock(&self.suggesting);
                if state.of != Some(profile) {
                    (state.of, state.stamp) = (Some(profile), None);
                }
                state.stamp
            };
            let data = self.paths.data.clone();
            let making = recommend::make(&self.store, &Host, data, profile, stamp);
            if let Some(made) = futures_lite::future::block_on(making)? {
                let mut state = lock(&self.suggesting);
                state.stamp = Some(made.stamp);
                state.with = With {
                    model: made.model,
                    index: made.index.is_some(),
                    unknown: made.unknown,
                    numberless: made.numberless,
                };
                drop(state);
                if let Some(why) = made.failed {
                    log::warn!("The recommendation model was not used: {why}");
                }
                if made.changed {
                    self.changed(Change::Library);
                }
            }
            let Some(key) = self.live.tmdb().filter(|_| !last_round) else {
                return Ok(());
            };
            let (with, mut apart) = {
                let state = lock(&self.suggesting);
                (state.with.clone(), state.gone.clone())
            };
            apart.extend(&asked);
            let now = torflix_store::now_ms();
            let due = move |r: &torflix_store::Repo| recommend::due(r, profile, &with, &apart, now);
            let batch = self.store.run_blocking(due)?;
            if batch.is_empty() || self.profile() != Some(profile) {
                return Ok(());
            }
            asked.extend(&batch);
            let fetched = recommend::fetch(&self.http, &key, &self.store, &batch);
            lock(&self.suggesting).gone.extend(fetched.gone);
            if fetched.saved > 0 {
                self.changed(Change::Library);
            }
            if let Some(why) = fetched.failure {
                log::info!("Suggestions not refreshed: {why}");
                last_round = true;
            }
        }
    }
}
