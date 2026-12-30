//! Titles as the screens show them, on cards and in lists.

use torflix_app::home::{self, Open, Source};
use torflix_app::status;
use torflix_core::catalog::TitleKind;
use torflix_providers::tmdb::Hit;
use torflix_store::TitleRef;

/// How good or bad a state is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Tone {
    Good,
    Accent,
    Caution,
    Quiet,
}

impl From<status::Tone> for Tone {
    fn from(tone: status::Tone) -> Self {
        match tone {
            status::Tone::Good => Self::Good,
            status::Tone::Accent => Self::Accent,
            status::Tone::Caution => Self::Caution,
            status::Tone::Quiet => Self::Quiet,
        }
    }
}

/// A movie, a series or an episode, to open its page.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Target {
    pub series: bool,
    pub tmdb_id: u64,
    pub name: String,
    pub year: Option<i32>,
    pub overview: String,
    /// TMDB's path of its poster. See `Torflix.poster`.
    pub poster: Option<String>,
    pub genres: Vec<String>,
    /// Its number in the library, once it is saved.
    pub catalog: Option<i64>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
}

impl Target {
    pub(crate) fn of(open: &Open) -> Self {
        let title = &open.title;
        Self {
            series: title.kind == TitleKind::Series,
            tmdb_id: title.tmdb_id,
            name: title.name.clone(),
            year: title.year,
            overview: title.overview.clone(),
            poster: title.poster.clone(),
            genres: title.genres.clone(),
            catalog: open.catalog,
            season: open.episode.map(|e| e.0),
            episode: open.episode.map(|e| e.1),
        }
    }

    pub(crate) fn title(&self) -> TitleRef {
        TitleRef {
            kind: match self.series {
                true => TitleKind::Series,
                false => TitleKind::Movie,
            },
            tmdb_id: self.tmdb_id,
            name: self.name.clone(),
            year: self.year,
            overview: self.overview.clone(),
            poster: self.poster.clone(),
            genres: self.genres.clone(),
        }
    }

    pub(crate) fn number(&self) -> Option<(u32, u32)> {
        Some((self.season?, self.episode?))
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct Card {
    /// The same for as long as it is the same title on the same shelf.
    pub id: u64,
    pub title: String,
    pub detail: String,
    /// What stands under the title in place of the detail.
    pub caption: Option<String>,
    pub badge: Option<String>,
    pub tone: Tone,
    /// From 0 to 1, while it is watched in part.
    pub progress: Option<f32>,
    /// "24 min left".
    pub left: Option<String>,
    pub watched: bool,
    pub poster: Option<String>,
    /// Its page, when the catalog knows it.
    pub target: Option<Target>,
    /// Its number in the library, when it has a source there.
    pub work: Option<i64>,
    /// It was suggested, so it can be turned down.
    pub suggested: bool,
    /// A film the computer has all of, by what opens it there.
    pub kept: Option<Vec<u8>>,
}

impl Card {
    pub(crate) fn of(work: &home::Work) -> Self {
        let playable = matches!(work.source, Some(Source::File(_) | Source::Torrent { .. }));
        let badge = work.badge.as_ref();
        Self {
            id: work.id,
            title: work.title.to_string(),
            detail: work.detail.to_string(),
            caption: work.caption.as_ref().map(|c| c.to_string()),
            badge: badge.map(|b| b.text.to_string()),
            tone: badge.map_or(Tone::Quiet, |b| b.tone.into()),
            progress: work.progress(),
            left: work
                .left()
                .or_else(|| work.left_of_series.as_ref().map(|left| left.to_string())),
            watched: work.watched,
            poster: work.artwork.clone().or_else(|| {
                let open = work.open.as_ref()?;
                open.title.poster.clone()
            }),
            target: work.open.as_ref().map(Target::of),
            work: work.work.filter(|_| playable).map(|id| id.0),
            suggested: work.suggestion,
            kept: None,
        }
    }

    /// A title of a search.
    pub(crate) fn hit(hit: &Hit) -> Self {
        let kind = match hit.kind {
            torflix_providers::Kind::Movie => TitleKind::Movie,
            torflix_providers::Kind::Series => TitleKind::Series,
        };
        let year = hit.year.map(|y| format!(" · {y}")).unwrap_or_default();
        let open = Open {
            title: TitleRef {
                kind,
                tmdb_id: hit.id,
                name: hit.name.clone(),
                year: hit.year,
                overview: hit.overview.clone(),
                poster: hit.poster.clone(),
                genres: Vec::new(),
            },
            catalog: None,
            episode: None,
        };
        let id = home::card_id(14, (kind, hit.id), None);
        let detail = format!("{}{year}", home::kind_name(kind));
        Self::of(&home::Work::opening(id, &hit.name, detail, open))
    }
}
