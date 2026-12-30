//! The providers background work uses in the app: TMDB and TVmaze for
//! schedules, and the source providers and feeds enabled in Settings. Keys
//! and feed addresses come from the credential store through the window,
//! which updates them when Settings change.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use torflix_core::DeviceSettings;
use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind, ids};
use torflix_providers::Http;
use torflix_providers::search::{self, Event as SearchEvent, Request};
use torflix_store::SavedCatalog;

use super::Providers;
use crate::platform::credentials::Credentials;
use crate::{TMDB, sources};

/// As long as the source search on a title page waits.
const SEARCH_DEADLINE: Duration = Duration::from_secs(75);

#[derive(Default)]
struct Keys {
    tmdb: Option<String>,
    saved: sources::Saved,
    device: DeviceSettings,
    subtitles: torflix_providers::subtitles::Keys,
}

pub struct Live {
    http: Arc<Http>,
    keys: Mutex<Keys>,
}

impl Live {
    pub fn new(http: Arc<Http>, credentials: &Credentials, device: &DeviceSettings) -> Self {
        let live = Self {
            http,
            keys: Mutex::default(),
        };
        live.update(credentials, device);
        live
    }

    /// Take the current keys, feeds and enabled providers.
    pub fn update(&self, credentials: &Credentials, device: &DeviceSettings) {
        *self.keys.lock().unwrap() = Keys {
            tmdb: credentials.get(TMDB).filter(|k| !k.trim().is_empty()),
            saved: sources::Saved::load(credentials),
            device: device.clone(),
            subtitles: crate::subtitles::keys(credentials),
        };
    }

    pub fn http(&self) -> &Arc<Http> {
        &self.http
    }

    /// This device's settings now.
    pub fn device(&self) -> DeviceSettings {
        self.keys.lock().unwrap().device.clone()
    }

    pub fn tmdb(&self) -> Option<String> {
        self.keys.lock().unwrap().tmdb.clone()
    }

    pub fn saved(&self) -> sources::Saved {
        self.keys.lock().unwrap().saved.clone()
    }

    pub fn subtitles(&self) -> torflix_providers::subtitles::Keys {
        self.keys.lock().unwrap().subtitles.clone()
    }

    /// Search the enabled providers but those named in `skip`. Events come
    /// as they answer.
    pub fn searching(&self, request: Request, skip: Vec<String>) -> mpsc::Receiver<SearchEvent> {
        let enabled = {
            let keys = self.keys.lock().unwrap();
            sources::sources(&keys.device, &keys.saved)
        };
        search::search(
            self.http.clone(),
            enabled,
            request,
            SEARCH_DEADLINE,
            move |provider| skip.iter().any(|s| s == provider),
        )
    }

    /// Look a title up by its TMDB number. `None` without a TMDB token.
    pub fn title(&self, kind: TitleKind, id: u64) -> Option<crate::sync::LookedUp> {
        let key = self.keys.lock().unwrap().tmdb.clone()?;
        let found = torflix_providers::meta::lookup(&self.http, &key, kind, id);
        Some(found.map_err(|e| e.to_string()))
    }
}

impl Providers for Live {
    fn lookup(&self, saved: &SavedCatalog) -> Result<(CatalogTitle, Vec<CatalogEpisode>), String> {
        let key =
            self.keys.lock().unwrap().tmdb.clone().ok_or(
                "Add a TMDB API read access token in Settings to refresh followed schedules",
            )?;
        let id = saved
            .title
            .id(ids::tmdb(saved.title.kind))
            .and_then(|id| id.parse().ok())
            .ok_or("This title has no TMDB ID")?;
        torflix_providers::meta::lookup(&self.http, &key, saved.title.kind, id)
            .map_err(|e| e.to_string())
    }

    fn trusted(&self) -> Vec<String> {
        sources::trusted(&self.keys.lock().unwrap().saved)
    }

    fn search(&self, request: &Request, skip: &[String]) -> Vec<SearchEvent> {
        self.searching(request.clone(), skip.to_vec())
            .into_iter()
            .take_while(|event| !matches!(event, SearchEvent::Done))
            .collect()
    }

    fn feeds(&self) -> Vec<String> {
        let keys = self.keys.lock().unwrap();
        keys.saved.feeds.iter().map(|f| f.label.clone()).collect()
    }

    fn feed(
        &self,
        label: &str,
        etag: Option<&str>,
        modified: Option<&str>,
    ) -> Result<Option<(Vec<String>, Option<String>, Option<String>)>, String> {
        let url = {
            let keys = self.keys.lock().unwrap();
            keys.saved
                .feeds
                .iter()
                .find(|f| f.label == label)
                .map(|f| f.url.clone())
                .ok_or("That feed was removed")?
        };
        // The address can carry a key: report the failure by its kind only.
        match torflix_providers::torznab::feed_conditional(&self.http, &url, etag, modified) {
            Ok(None) => Ok(None),
            Ok(Some((items, etag, modified))) => Ok(Some((
                items.into_iter().map(|i| i.title).collect(),
                etag,
                modified,
            ))),
            Err(e) => Err(match e.failure {
                torflix_providers::Failure::Unauthorized => "The feed refused its key".into(),
                torflix_providers::Failure::Timeout(_) => "The feed did not answer".into(),
                torflix_providers::Failure::RateLimited(_) => "Too many requests".into(),
                _ => "The feed could not be read".into(),
            }),
        }
    }
}
