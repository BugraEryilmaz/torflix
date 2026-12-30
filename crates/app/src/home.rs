//! The cards shown on Home. Saved local files and torrents come from the
//! database with the active profile's history. With `--samples`, generated
//! cards exercise layout, long titles, delayed artwork and virtualization.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

pub use gpui_shared_string::SharedString;
use torflix_core::policy::follow::Number;

use crate::status::Tone;
use torflix_core::{Progress, WorkId, WorkKind};
use torflix_store::{CatalogId, TitleRef};

mod load;
pub use load::{
    Active, CONTINUING, artwork_name, cached_artwork, card_id, kind_name, load_active, load_saved,
    poster,
};

/// What a card plays.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    File(PathBuf),
    /// File `file` of a saved torrent.
    Torrent {
        info_hash: String,
        file: usize,
    },
    /// The trailer that is this video on YouTube.
    Trailer(String),
}

/// Card IDs at or above this are not database works.
pub const TRANSIENT: u64 = 1 << 40;

/// A catalog movie or episode a card opens on its title page.
#[derive(Clone, Debug, PartialEq, Hash)]
pub struct Open {
    pub title: TitleRef,
    /// The saved catalog title, which opens without the network.
    pub catalog: Option<CatalogId>,
    pub episode: Option<Number>,
}

/// A few words over a card's poster: Ready to play, New, Fri 14 Jan.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Badge {
    pub text: SharedString,
    pub tone: Tone,
}

impl Badge {
    pub fn new(text: impl Into<SharedString>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }
}

#[derive(Clone)]
pub struct Work {
    /// Stable card ID. Selects the poster and keys its cache entry. For a
    /// saved work it is the work's ID.
    pub id: u64,
    /// The saved work, whose history this card shows.
    pub work: Option<WorkId>,
    pub title: SharedString,
    pub detail: SharedString,
    /// What the card says under its title when the detail is too long for
    /// it. The accessible name keeps the whole detail.
    pub caption: Option<SharedString>,
    /// Samples have none.
    pub source: Option<Source>,
    /// The title came from a file or release name and is not confirmed.
    pub provisional: bool,
    /// Seconds played and total, updated live while playing.
    pub played: f64,
    pub duration: Option<f64>,
    pub watched: bool,
    /// The title page this card opens, or opens with T when it plays.
    pub open: Option<Open>,
    /// The TMDB poster path, from the artwork cache.
    pub artwork: Option<String>,
    /// A suggestion the viewer can dismiss.
    pub suggestion: bool,
    /// Its state, shown over the poster.
    pub badge: Option<Badge>,
    /// The finished download whose own file is to play, and nothing else.
    pub copy: Option<i64>,
    /// How many episodes of its series are left to watch, on the card of the
    /// one the viewer is at: "8 left in season 2".
    pub left_of_series: Option<SharedString>,
}

/// What a card stands for on its shelf.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    Episode(CatalogId, Number),
    Card(u64),
}

impl Hash for Work {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Every field by name, so a new one is not forgotten.
        let Self {
            id,
            work,
            title,
            detail,
            caption,
            source,
            provisional,
            played,
            duration,
            watched,
            open,
            artwork,
            suggestion,
            badge,
            copy,
            left_of_series,
        } = self;
        (id, work, title, detail, caption, source, provisional).hash(state);
        (played.to_bits(), duration.map(f64::to_bits), watched).hash(state);
        (open, artwork, suggestion, badge, copy, left_of_series).hash(state);
    }
}

impl Work {
    /// An episode is the same one once it is saved, when its card gets the
    /// ID of its work.
    pub fn subject(&self) -> Subject {
        let episode = self
            .open
            .as_ref()
            .and_then(|open| Some(Subject::Episode(open.catalog?, open.episode?)));
        episode.unwrap_or(Subject::Card(self.id))
    }

    /// YouTube's ID of it, when it is a trailer.
    pub fn trailer(&self) -> Option<String> {
        match &self.source {
            Some(Source::Trailer(key)) => Some(key.clone()),
            _ => None,
        }
    }

    pub fn progress(&self) -> Option<f32> {
        let total = self.duration.filter(|d| *d > 0.)?;
        Some((self.played / total).clamp(0., 1.) as f32)
    }

    /// How much is left of a title that was started: "32 min left".
    pub fn left(&self) -> Option<String> {
        let total = self.duration.filter(|d| *d > 0.)?;
        if self.watched || self.played <= 0. || self.played >= total {
            return None;
        }
        Some(format!(
            "{} left",
            crate::status::duration(total - self.played)
        ))
    }

    /// The episode a saved work holds, with the series it belongs to.
    fn episode(&self) -> Option<(&str, Number)> {
        self.work?;
        let open = self.open.as_ref()?;
        Some((open.title.name.as_str(), open.episode?))
    }

    /// The title to show and the fact under it. A saved episode shows its
    /// series, then its number and name. Without `room`, a started one
    /// drops the name, so how much is left fits beside the number.
    pub fn heading(&self, room: bool) -> (SharedString, String) {
        match self.episode() {
            Some((series, (season, number))) if self.detail.is_empty() => {
                let code = format!("S{season} E{number}");
                let name = self.title.split_once(" · ").map(|(_, name)| name);
                let fact = match name {
                    Some(name) if room || self.left().is_none() => format!("{code} · {name}"),
                    _ => code,
                };
                (SharedString::from(series.to_owned()), fact)
            }
            _ => (self.title.clone(), self.detail.to_string()),
        }
    }

    /// The two lines under the poster: the title, then its fact and how
    /// much is left of it.
    pub fn lines(&self) -> (SharedString, SharedString) {
        let (title, fact) = self.heading(false);
        let fact = self.caption.as_ref().map_or(fact, |c| c.to_string());
        let caption = match (fact.is_empty(), self.left()) {
            (_, None) => fact,
            (true, Some(left)) => left,
            (false, Some(left)) => format!("{fact} · {left}"),
        };
        (title, caption.into())
    }

    /// The accessible name: the full title, never the truncated one.
    pub fn label(&self) -> SharedString {
        let mut label = self.title.to_string();
        if !self.detail.is_empty() {
            label += &format!(", {}", self.detail);
        } else if let Some(caption) = &self.caption {
            label += &format!(", {caption}");
        }
        if let Some(badge) = &self.badge {
            label += &format!(", {}", badge.text);
        }
        if let Some(progress) = self.progress().filter(|p| *p > 0.) {
            label += &format!(", {:.0}% watched", progress * 100.);
        }
        if let Some(left) = &self.left_of_series {
            label += &format!(", {left}");
        }
        if self.watched {
            label += ", watched";
        }
        if self.provisional {
            label += ", title from its file name, press E to correct";
        }
        if self.source.is_none() {
            label += if self.open.is_some() {
                ", opens its page"
            } else {
                ", sample"
            };
        }
        label.into()
    }

    /// A card that opens a title page rather than playing.
    pub fn opening(id: u64, title: &str, detail: String, open: Open) -> Self {
        Self {
            id,
            work: None,
            title: title.to_owned().into(),
            detail: detail.into(),
            caption: None,
            source: None,
            provisional: false,
            played: 0.,
            duration: None,
            watched: false,
            artwork: open.title.poster.clone(),
            open: Some(open),
            suggestion: false,
            badge: None,
            copy: None,
            left_of_series: None,
        }
    }

    pub fn saved(work: &torflix_core::Work, progress: &Progress) -> Self {
        let source = match &work.kind {
            WorkKind::LocalFile { path, .. } => Source::File(path.clone()),
            WorkKind::Torrent {
                info_hash, file, ..
            } => Source::Torrent {
                info_hash: info_hash.clone(),
                file: *file,
            },
        };
        Self {
            id: work.id.0 as u64,
            work: Some(work.id),
            title: work.title.clone().into(),
            // The poster says Watched, and a started title how much is left.
            detail: SharedString::default(),
            caption: None,
            source: Some(source),
            provisional: work.provisional,
            played: progress.resume_at(),
            duration: progress.duration_ms.map(|d| d as f64 / 1000.),
            watched: progress.watched,
            open: None,
            artwork: None,
            suggestion: false,
            badge: None,
            copy: None,
            left_of_series: None,
        }
    }
}

pub struct ShelfData {
    pub title: &'static str,
    /// What it is called, where that changes: "More Like Dark".
    pub called: Option<SharedString>,
    pub works: Vec<Work>,
    /// Cards the shelf stands for without showing: the episodes a series'
    /// card holds. They still play from Activity, Downloads and title pages.
    pub folded: Vec<Work>,
}

/// The active profile's saved works and what Home suggests.
#[derive(Default)]
pub struct Saved {
    pub continuing: Vec<(torflix_core::Work, Progress)>,
    pub library: Vec<(torflix_core::Work, Progress)>,
    /// What was begun on another device and has no source here, the one
    /// played last first, with when that was.
    pub elsewhere: Vec<(Option<i64>, Work)>,
    /// The catalog titles of linked works.
    pub titles: std::collections::HashMap<WorkId, (torflix_store::CatalogLink, TitleRef)>,
    /// How ready a followed series' episode is to go on, for the cards of
    /// Continue Watching.
    pub badges: std::collections::HashMap<WorkId, Badge>,
    /// How many episodes are left to watch of each series that has any.
    pub left: std::collections::HashMap<CatalogId, SharedString>,
    /// Series to offer following of, the one played last first.
    pub follow_offers: Vec<(CatalogId, String)>,
    /// The title finished last that has no rating.
    pub unrated: Option<torflix_store::Unrated>,
    /// When the next episode of a started or followed series airs.
    pub airs: Option<i64>,
    pub up_next: Vec<Work>,
    pub newly: Vec<Work>,
    pub coming: Vec<Work>,
    pub recommended: Vec<Work>,
    /// New releases that go with what was watched.
    pub new: Vec<Work>,
    /// Suggestions few people have watched.
    pub lesser: Vec<Work>,
    /// Series like each of the strongest interests, with what the shelf is
    /// called.
    pub interests: Vec<(SharedString, Vec<Work>)>,
    /// Suggestions unlike what is usually watched.
    pub different: Vec<Work>,
    pub watchlist: Vec<Work>,
    pub favorites: Vec<Work>,
    /// Titles the viewer stopped, and has not watched again since.
    pub stopped: std::collections::HashSet<torflix_core::policy::suggest::Key>,
    /// A new profile that has not chosen what it likes yet.
    pub fresh: bool,
}

impl Saved {
    /// The same for two readings that show the same Home.
    pub fn digest(&self) -> u64 {
        /// A map or a set, whose order is not its own.
        fn unordered<T: Hash>(items: impl IntoIterator<Item = T>) -> u64 {
            items.into_iter().fold(0, |sum: u64, item| {
                let mut one = DefaultHasher::new();
                item.hash(&mut one);
                sum.wrapping_add(one.finish())
            })
        }
        let Self {
            continuing,
            library,
            elsewhere,
            titles,
            badges,
            left,
            follow_offers,
            unrated,
            // Not shown: when to read again.
            airs: _,
            up_next,
            newly,
            coming,
            recommended,
            new,
            lesser,
            interests,
            different,
            watchlist,
            favorites,
            stopped,
            fresh,
        } = self;
        let mut all = DefaultHasher::new();
        (continuing, library, elsewhere).hash(&mut all);
        (up_next, newly, coming, recommended).hash(&mut all);
        (new, lesser, interests, different, watchlist, favorites).hash(&mut all);
        (unordered(titles), unordered(badges), unordered(stopped)).hash(&mut all);
        (unordered(left), follow_offers, unrated).hash(&mut all);
        fresh.hash(&mut all);
        all.finish()
    }
}

/// Titles that stress wrapping, shaping and fallback fonts.
const TITLES: &[&str] = &[
    "Night Train",
    "The Remarkably Long and Winding Account of a Lighthouse Keeper Who Kept Every Letter",
    "Ω",
    "Donaudampfschifffahrtsgesellschaftskapitänsmütze",
    "千と千尋の神隠し",
    "Harbour Lights: Part Two — The Return of the Tide",
    "M",
    "Le Fabuleux Destin d’une Très Longue Phrase Sans Retour à la Ligne",
    "Coastline",
    "A Season of Small Hours (Extended Director’s Cut, Remastered in 4K HDR)",
];

/// The trailer of the title called `name`, YouTube's video `key`. No shelf
/// has this card, and it stands for no saved work.
pub fn trailer(name: &str, key: String) -> Work {
    Work {
        source: Some(Source::Trailer(key)),
        ..sample(TRANSIENT - 2, &format!("{name} · Trailer"), String::new())
    }
}

fn sample(id: u64, title: &str, detail: String) -> Work {
    Work {
        id,
        work: None,
        title: title.to_owned().into(),
        detail: detail.into(),
        caption: None,
        source: None,
        provisional: false,
        played: 0.,
        duration: None,
        watched: false,
        open: None,
        artwork: None,
        suggestion: false,
        badge: None,
        copy: None,
        left_of_series: None,
    }
}

/// The library with each series once: its card is the episode to watch
/// next (the first not watched, else the last saved), and says how many of
/// its episodes are saved. The series' page lists them all.
fn one_per_series(cards: Vec<Work>) -> (Vec<Work>, Vec<Work>) {
    use std::collections::HashMap;
    let series = |card: &Work| {
        let open = card.open.as_ref()?;
        Some((open.catalog?, open.episode?))
    };
    let mut groups: HashMap<CatalogId, Vec<Work>> = HashMap::new();
    let mut order: Vec<Result<CatalogId, Work>> = Vec::new();
    for card in cards {
        match series(&card) {
            Some((catalog, _)) => {
                let group = groups.entry(catalog).or_default();
                if group.is_empty() {
                    order.push(Ok(catalog));
                }
                group.push(card);
            }
            None => order.push(Err(card)),
        }
    }
    let mut folded = Vec::new();
    let shown = order
        .into_iter()
        .filter_map(|entry| match entry {
            Err(card) => Some(card),
            Ok(catalog) => {
                let mut group = groups.remove(&catalog)?;
                group.sort_by_key(|card| series(card).map(|(_, number)| number));
                let count = group.len();
                let at = group
                    .iter()
                    .position(|card| !card.watched)
                    .unwrap_or(count - 1);
                let mut card = group.swap_remove(at);
                if count > 1
                    && let Some((_, (season, number))) = series(&card)
                {
                    card.caption = Some(format!("S{season} E{number} · {count} episodes").into());
                }
                folded.extend(group);
                Some(card)
            }
        })
        .collect();
    (shown, folded)
}

/// Home's shelves.
pub fn shelves(saved: &Saved, samples: usize) -> Vec<ShelfData> {
    let mut id = TRANSIENT;
    let mut next = || {
        id += 1;
        id
    };
    let card = |(work, progress): &(torflix_core::Work, Progress)| {
        let mut card = Work::saved(work, progress);
        if let Some((link, title)) = saved.titles.get(&work.id) {
            card.artwork = title.poster.clone();
            card.open = Some(Open {
                title: title.clone(),
                catalog: Some(link.id),
                episode: link.episode,
            });
        }
        card.badge = saved.badges.get(&work.id).cloned();
        card
    };
    let here = saved.continuing.iter();
    let mut begun: Vec<(Option<i64>, Work)> = here
        .map(|saved| (saved.1.last_played_ms, card(saved)))
        .chain(saved.elsewhere.iter().cloned())
        .collect();
    begun.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let mut continuing: Vec<Work> = begun.into_iter().map(|(_, card)| card).collect();
    // One card per series: the episode watched last (the list comes most
    // recent first), as Netflix keeps one row per show.
    let mut series = std::collections::HashSet::new();
    continuing.retain(|work| {
        match work
            .open
            .as_ref()
            .filter(|open| open.episode.is_some())
            .and_then(|open| open.catalog)
        {
            Some(catalog) => series.insert(catalog),
            None => true,
        }
    });
    for work in &mut continuing {
        let open = work.open.as_ref().filter(|open| open.episode.is_some());
        let catalog = open.and_then(|open| open.catalog);
        work.left_of_series = catalog.and_then(|id| saved.left.get(&id).cloned());
    }
    let (library, folded) = one_per_series(saved.library.iter().map(card).collect());
    let mut shelves = Vec::new();
    if samples == 0 {
        let mut interests = saved.interests.iter();
        let mut interest = || match interests.next() {
            Some((called, works)) => (Some(called.clone()), works.clone()),
            None => (None, Vec::new()),
        };
        let (first, second) = (interest(), interest());
        for (title, works) in [
            ("Continue Watching", continuing),
            ("Up Next", saved.up_next.clone()),
            ("Newly Available", saved.newly.clone()),
            ("Watchlist", saved.watchlist.clone()),
            ("Coming Soon", saved.coming.clone()),
            ("Recommended", saved.recommended.clone()),
            ("New for You", saved.new.clone()),
            ("Interest", first.1),
            ("Another Interest", second.1),
            ("Lesser Known", saved.lesser.clone()),
            ("Something Different", saved.different.clone()),
            ("Favorites", saved.favorites.clone()),
        ] {
            if !works.is_empty() {
                let called = match title {
                    "Interest" => first.0.clone(),
                    "Another Interest" => second.0.clone(),
                    _ => None,
                };
                shelves.push(ShelfData {
                    title,
                    called,
                    works,
                    folded: Vec::new(),
                });
            }
        }
        shelves.push(ShelfData {
            title: "Library",
            called: None,
            works: library,
            folded,
        });
        return shelves;
    }
    continuing.extend((0..3).map(|i| {
        let mut work = sample(next(), TITLES[i + 5], format!("S1 E{}", i + 3));
        work.played = 600. * (i + 1) as f64;
        work.duration = Some(2700.);
        work
    }));
    let pick = |i: usize| TITLES[i % TITLES.len()];
    let up_next = (0..8)
        .map(|i| sample(next(), pick(i + 1), format!("S{} E{}", i % 3 + 1, i + 1)))
        .collect();
    let newly = (0..24)
        .map(|i| {
            let quality = ["4K HDR", "1080p", "4K SDR", "720p"][i % 4];
            sample(next(), pick(i + 3), format!("Ready · {quality}"))
        })
        .collect();
    let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let coming = (0..14)
        .map(|i| {
            sample(
                next(),
                pick(i + 7),
                format!("{} {} Jan · Episode {}", days[i % 7], i + 4, i + 1),
            )
        })
        .collect();
    let recommended = (0..samples)
        .map(|i| {
            let n = next();
            let title = format!("{} {}", pick(i), i + 1);
            sample(
                n,
                &title,
                format!("{} · Because you watched Night Train", 1950 + i % 75),
            )
        })
        .collect();
    shelves.push(ShelfData {
        title: "Continue Watching",
        called: None,
        works: continuing,
        folded: Vec::new(),
    });
    shelves.push(ShelfData {
        title: "Up Next",
        called: None,
        works: up_next,
        folded: Vec::new(),
    });
    shelves.push(ShelfData {
        title: "Newly Available",
        called: None,
        works: newly,
        folded: Vec::new(),
    });
    shelves.push(ShelfData {
        title: "Coming Soon",
        called: None,
        works: coming,
        folded: Vec::new(),
    });
    if !library.is_empty() {
        shelves.push(ShelfData {
            title: "Library",
            called: None,
            works: library,
            folded: Vec::new(),
        });
    }
    // The bench and tests scroll the last, largest shelf.
    shelves.push(ShelfData {
        title: "Recommended",
        called: None,
        works: recommended,
        folded: Vec::new(),
    });
    shelves
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn saved_work(
        id: i64,
        title: &str,
        position_ms: u64,
        watched: bool,
    ) -> (torflix_core::Work, Progress) {
        (
            torflix_core::Work {
                id: WorkId(id),
                title: title.into(),
                kind: WorkKind::LocalFile {
                    path: PathBuf::from(format!("/films/{title}.mkv")),
                    size: 1,
                },
                provisional: false,
            },
            Progress {
                position_ms,
                duration_ms: Some(100_000),
                watched,
                ..Default::default()
            },
        )
    }

    #[test]
    fn saved_works_fill_continue_watching_and_library() {
        let mut torrent = saved_work(3, "C", 0, true);
        torrent.0.kind = WorkKind::Torrent {
            info_hash: "a".repeat(40),
            file: 2,
            path: "Pack/C.mkv".into(),
            size: 1,
        };
        torrent.0.provisional = true;
        let saved = Saved {
            continuing: vec![saved_work(2, "B", 25_000, false)],
            library: vec![
                saved_work(1, "A", 0, true),
                saved_work(2, "B", 25_000, false),
                torrent,
            ],
            ..Default::default()
        };
        let shelves = shelves(&saved, 0);
        let titles: Vec<_> = shelves.iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Continue Watching", "Library"]);
        let first = &shelves[0].works;
        assert_eq!(first[0].work, Some(WorkId(2)));
        assert_eq!(first[0].id, 2);
        assert!(first[0].label().contains("25% watched"));
        assert!(shelves[1].works[0].label().ends_with(", watched"));
        assert_eq!(first[0].lines().1, "1 min left");
        let torrent = &shelves[1].works[2];
        assert_eq!(
            torrent.label(),
            "C, watched, title from its file name, press E to correct"
        );
        assert_eq!(
            torrent.source,
            Some(Source::Torrent {
                info_hash: "a".repeat(40),
                file: 2
            })
        );
        assert!(torrent.label().contains("press E to correct"));
    }

    #[test]
    fn an_empty_library_still_has_a_shelf() {
        let shelves = shelves(&Saved::default(), 0);
        assert_eq!(shelves.len(), 1);
        assert_eq!(shelves[0].title, "Library");
        assert!(shelves[0].works.is_empty());
    }

    #[test]
    fn samples_keep_the_probe_layout() {
        let shelves = shelves(&Saved::default(), 50);
        assert!(
            shelves
                .iter()
                .flat_map(|s| &s.works)
                .all(|w| w.source.is_none())
        );
        assert_eq!(shelves[4].works.len(), 50);
        let mut ids: Vec<_> = shelves
            .iter()
            .flat_map(|s| &s.works)
            .map(|w| w.id)
            .collect();
        let count = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count, "ids are unique");
    }

    #[test]
    fn a_saved_episode_shows_its_series_then_its_number() {
        let (work, mut progress) = saved_work(7, "Bosch S04E01 · Ask the Dust", 0, false);
        let mut card = Work::saved(&work, &progress);
        card.open = Some(Open {
            title: TitleRef {
                kind: torflix_core::catalog::TitleKind::Series,
                tmdb_id: 1,
                name: "Bosch".into(),
                year: Some(2014),
                overview: String::new(),
                poster: None,
                genres: Vec::new(),
            },
            catalog: Some(1),
            episode: Some((4, 1)),
        });
        assert_eq!(
            card.lines(),
            ("Bosch".into(), "S4 E1 · Ask the Dust".into())
        );
        // Started: how much is left matters more than the name.
        progress.position_ms = 40_000;
        let mut started = Work::saved(&work, &progress);
        started.open = card.open.clone();
        assert_eq!(started.lines().1, "S4 E1 · 1 min left");
        // The whole library title stays the accessible name.
        assert!(started.label().starts_with("Bosch S04E01 · Ask the Dust"));
        // A card that says its own detail keeps it.
        started.detail = "S4 E1 · Ask the Dust".into();
        started.badge = Some(Badge::new("Ready to play", Tone::Good));
        assert_eq!(started.lines().1, "S4 E1 · Ask the Dust · 1 min left");
        assert!(started.label().contains(", Ready to play, "));
    }

    #[test]
    fn label_keeps_full_title_and_progress() {
        let mut work = sample(1, TITLES[1], "S1 E1".into());
        work.played = 450.;
        work.duration = Some(1800.);
        let label = work.label();
        assert!(label.starts_with(TITLES[1]));
        assert!(label.contains("25% watched"));
        assert!(label.ends_with("sample"));
    }
}
