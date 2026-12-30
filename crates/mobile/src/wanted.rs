//! What waits for a source, looked for by the computer while this phone may
//! not torrent: the background work asks nobody then.

use std::collections::HashSet;
use std::sync::Arc;

use torflix_app::{downloads, seasons};
use torflix_store::now_ms;
use torflix_torrent::Cancel;

use crate::core::{Change, Inner, lock};
use crate::title::TitlePage;
use crate::{PhoneError, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Seeking {
    #[default]
    Idle,
    Running,
    /// Asked for again since it started.
    Again,
}

impl Inner {
    /// Look for all of it once. Does not block.
    pub fn seek_wanted(self: &Arc<Self>) {
        let alone = lock(&self.state).phone.alone;
        if self.may_transfer() || alone || !self.way.is_paired() {
            return;
        }
        {
            let mut seeking = lock(&self.seeking);
            if *seeking != Seeking::Idle {
                *seeking = Seeking::Again;
                return;
            }
            *seeking = Seeking::Running;
        }
        let inner = self.clone();
        std::thread::spawn(move || {
            loop {
                if let Err(e) = inner.seek_all() {
                    log::warn!("What waits for a source is looked for later: {e}");
                }
                let mut seeking = lock(&inner.seeking);
                if *seeking != Seeking::Again {
                    *seeking = Seeking::Idle;
                    return;
                }
                *seeking = Seeking::Running;
            }
        });
    }

    fn seek_all(self: &Arc<Self>) -> Result<()> {
        let mut tried = HashSet::new();
        while !self.device().background_paused {
            // Read again each time: a season pack brings the others too.
            let wanted = self.read(|r| r.wanted_downloads())?;
            let next = wanted
                .into_iter()
                .find(|w| tried.insert((w.profile, w.catalog, w.episode)));
            let Some(next) = next else {
                return Ok(());
            };
            let id = next.catalog;
            let Some(saved) = self.read(move |r| r.catalog(id))? else {
                continue;
            };
            let now = now_ms();
            if seasons::due(&saved, now).is_none_or(|at| at > now) {
                continue;
            }
            let page = TitlePage::unseen(self.clone(), saved, next.episode);
            match page.find_to_download(&Cancel::new()) {
                Ok(()) => {
                    let root = downloads::root(&self.device());
                    self.read(move |r| {
                        let waiting = r.wanted_downloads()?.into_iter();
                        let same = waiting.filter(|w| w.profile == next.profile && w.catalog == id);
                        let numbers: Vec<_> = same.map(|w| w.episode).collect();
                        seasons::ask(r, next.profile, id, &numbers, &root).map(drop)
                    })?;
                    self.pump();
                    self.changed(Change::Downloads);
                }
                // Nobody would find the others either.
                Err(off @ PhoneError::TransfersOff(_)) => return Err(off),
                Err(why) => log::info!("No source to download yet: {why}"),
            }
        }
        Ok(())
    }
}
