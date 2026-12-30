//! What the viewer says of titles, and what is suggested from it.

use std::sync::Arc;

use torflix_app::taste::TurnDown;
use torflix_app::{history, recommend};
use torflix_core::policy::taste::{RATINGS, SERIES_TRIED, rating_name};
use torflix_store::{Mark, What, now_ms};

use crate::cards::Target;
use crate::core::{Inner, Torflix};
use crate::{Result, failed, said};

/// Why a suggestion is turned down. Only a dislike counts against titles
/// like it.
#[derive(Clone, Copy, Debug, uniffi::Enum)]
pub enum Refusal {
    /// Ask again in a month.
    NotNow,
    Seen,
    Hide,
    Dislike,
}

impl From<Refusal> for TurnDown {
    fn from(why: Refusal) -> Self {
        match why {
            Refusal::NotNow => Self::NotNow,
            Refusal::Seen => Self::Seen,
            Refusal::Hide => Self::Hide,
            Refusal::Dislike => Self::Dislike,
        }
    }
}

/// How a history from another service was taken in.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Imported {
    pub said: String,
}

#[uniffi::export]
impl Torflix {
    /// The words for a rating from 1 to 10. Does not block.
    pub fn rating_name(&self, rating: u8) -> String {
        match RATINGS.contains(&rating) {
            true => rating_name(rating).into(),
            false => String::new(),
        }
    }

    /// Rate a title, or the episode the target names. 0 takes it back.
    pub fn rate(&self, target: Target, rating: u8) -> Result<()> {
        self.0
            .say(&target, target.number(), What::Rating, rating.into())
    }

    pub fn set_seen(&self, target: Target, on: bool) -> Result<()> {
        self.0.set_seen(&target, on)
    }

    pub fn set_stopped(&self, target: Target, on: bool) -> Result<()> {
        self.0.say(&target, None, What::Stopped, on.into())
    }

    /// Turn a suggestion down. Answers with what that means.
    pub fn turn_down(&self, target: Target, why: Refusal) -> Result<String> {
        let why = TurnDown::from(why);
        let (what, value) = why.mark(target.title().kind);
        self.0.say(&target, None, what, value)?;
        Ok(why.done(&target.name))
    }

    /// Take back what [`Torflix::turn_down`] said.
    pub fn bring_back(&self, target: Target, why: Refusal) -> Result<()> {
        let (what, _) = TurnDown::from(why).mark(target.title().kind);
        self.0.say(&target, None, what, 0)
    }

    pub fn set_favorite(&self, target: Target, on: bool) -> Result<()> {
        self.0.known(&target)?;
        let title = target.title();
        self.0
            .write(move |r, profile| r.set_feedback(profile, &title, Some(on), None))?;
        self.0.suggest();
        Ok(())
    }

    pub fn set_watchlist(&self, target: Target, on: bool) -> Result<()> {
        self.0.known(&target)?;
        let title = target.title();
        self.0
            .write(move |r, profile| r.set_watchlist(profile, &title, on))
    }

    /// The suggestions these cards stood for were in sight: those passed
    /// over day after day make room for others.
    pub fn saw(&self, targets: Vec<Target>) -> Result<()> {
        let profile = self.0.someone()?;
        let keys: Vec<_> = targets.iter().map(|t| t.title().key()).collect();
        self.0.read(move |r| r.expose(profile, &keys, now_ms()))
    }

    /// Take in histories other services export.
    pub fn import_history(&self, paths: Vec<String>) -> Result<Imported> {
        let paths: Vec<_> = paths.into_iter().map(Into::into).collect();
        let data = &self.0.paths.data;
        let index = recommend::catalog_folder(data).in_use();
        let model = recommend::model_file(data);
        let mut found = history::read(&paths, &model, index.as_deref()).map_err(failed)?;
        if let Ok(key) = self.0.tmdb()
            && let Err(e) = found.ask(&self.0.http, &key, |_, _| {})
        {
            log::warn!("TMDB did not name every title: {e}");
        }
        let marks = found.marks();
        let changed = self
            .0
            .write(move |r, profile| r.import_marks(profile, &marks))?;
        self.0.suggest();
        Ok(Imported {
            said: found.outcome(changed).said(6),
        })
    }

    /// Suggest with this model file from now on. Answers with what
    /// it knows.
    pub fn use_model(&self, path: String) -> Result<String> {
        let about = recommend::keep_model(path.as_ref(), &self.0.paths.data).map_err(failed)?;
        self.0.suggest_anew();
        Ok(format!("{} films and {} series", about.films, about.series))
    }

    /// Read the catalog of series that suggestions choose from. Takes
    /// minutes.
    pub fn refresh_catalog(&self) -> Result<String> {
        let report = recommend::refresh_catalog(&self.0.paths.data, |step| log::info!("{step}"))
            .map_err(failed)?;
        self.0.suggest_anew();
        Ok(match report.complete {
            true => "The catalog is up to date.".into(),
            false => "Not everything was read yet: do it again to go on.".into(),
        })
    }
}

impl Inner {
    /// Only what TMDB numbers can be told apart on the other devices.
    pub fn known(&self, target: &Target) -> Result<()> {
        match target.tmdb_id {
            0 => Err(said("Only titles of the TMDB catalog can be kept or rated")),
            _ => Ok(()),
        }
    }

    pub fn set_seen(self: &Arc<Self>, target: &Target, on: bool) -> Result<()> {
        let seen = if target.series { SERIES_TRIED } else { 1 };
        self.say(target, None, What::Seen, if on { seen } else { 0 })
    }

    fn say(
        self: &Arc<Self>,
        target: &Target,
        episode: Option<(u32, u32)>,
        what: What,
        value: u32,
    ) -> Result<()> {
        self.known(target)?;
        let mark = Mark {
            key: target.title().key(),
            episode,
            what,
            value,
            at_ms: now_ms(),
            name: Some(target.name.clone()),
            year: target.year,
        };
        self.write(move |r, profile| r.set_mark(profile, &mark))?;
        self.suggest();
        Ok(())
    }
}
