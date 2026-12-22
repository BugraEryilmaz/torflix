//! Matching a saved title to the catalog by hand. The viewer picks the film
//! or series, and the other files of the same show, known by their names,
//! are matched with it: a season added from files becomes one card with a
//! series page in one go.

use anyhow::{Result, anyhow, bail};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::follow::Number;
use torflix_core::policy::names::words;
use torflix_core::policy::torrent::{Named, named};
use torflix_core::{ProfileId, Work, WorkId, WorkKind};
use torflix_store::{CatalogId, CatalogLink, Repo, SavedCatalog};

use crate::sources;

/// What a title is, as far as its file's name says, and what is matched to
/// the catalog along with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guess {
    pub named: Named,
    /// What it is matched to already: the title's name, and the episode.
    pub matched: Option<(String, Option<Number>)>,
    /// How many other files are of the same show.
    pub others: usize,
}

/// What matching did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matched {
    pub work: Work,
    /// Episodes of the same show matched with it.
    pub others: usize,
    /// Those left as they were: the catalog has no such episode, or another
    /// file is that episode already.
    pub left: usize,
}

/// What the file behind `work` says it is. A name without a number, under a
/// title that has one, gives way to the title: the viewer corrected it.
fn name_of(work: &Work) -> Named {
    let path = match &work.kind {
        WorkKind::LocalFile { path, .. } => path.to_string_lossy().into_owned(),
        WorkKind::Torrent { path, .. } => path.clone(),
    };
    let file = named(&path);
    if file.episode.is_none() {
        let title = named(&work.title);
        if title.episode.is_some() {
            return title;
        }
    }
    file
}

/// The other files of the show `work` is of, with their numbers: those not
/// matched, or matched to the title it is matched to now. These keep the
/// number they are matched to, which the viewer may have put right.
fn others(r: &Repo, profile: ProfileId, work: &Work) -> Result<Vec<(WorkId, Number)>> {
    let own = name_of(work);
    let show = words(&own.title);
    if own.episode.is_none() || show.is_empty() {
        return Ok(Vec::new());
    }
    let now = r.work_link(work.id)?.map(|link| link.id);
    let titles = r.work_titles()?;
    let mut found = Vec::new();
    for (other, _) in r.library(profile)? {
        let link = titles.get(&other.id).map(|(link, _)| link);
        if other.id == work.id || link.is_some_and(|link| Some(link.id) != now) {
            continue;
        }
        let name = name_of(&other);
        let number = link.and_then(|link| link.episode).or(name.episode);
        if let Some(number) = number.filter(|_| words(&name.title) == show) {
            found.push((other.id, number));
        }
    }
    found.sort_by_key(|(id, number)| (*number, id.0));
    Ok(found)
}

pub fn guess(r: &Repo, profile: ProfileId, work: WorkId) -> Result<Guess> {
    let work = r
        .work(work)?
        .ok_or_else(|| anyhow!("That title no longer exists"))?;
    let matched = r
        .work_titles()?
        .remove(&work.id)
        .map(|(link, title)| (title.name, link.episode));
    Ok(Guess {
        named: name_of(&work),
        matched,
        others: others(r, profile, &work)?.len(),
    })
}

/// Several of `works` are episodes of one show that nothing is matched to
/// yet: its name.
pub fn unmatched_show(r: &Repo, works: &[WorkId]) -> Result<Option<String>> {
    let mut show: Option<Named> = None;
    for &id in works {
        let Some(work) = r.work(id)? else {
            return Ok(None);
        };
        let name = name_of(&work);
        let same = show
            .as_ref()
            .is_none_or(|s| words(&s.title) == words(&name.title));
        if name.episode.is_none()
            || words(&name.title).is_empty()
            || !same
            || r.work_link(id)?.is_some()
        {
            return Ok(None);
        }
        show.get_or_insert(name);
    }
    Ok(show.filter(|_| works.len() > 1).map(|s| s.title))
}

/// Match `work` to `saved`: for a series, to its episode `number`, and the
/// other files of the show to theirs.
pub fn apply(
    r: &Repo,
    profile: ProfileId,
    work: WorkId,
    saved: &SavedCatalog,
    number: Option<Number>,
) -> Result<Matched> {
    let work = r
        .work(work)?
        .ok_or_else(|| anyhow!("That title no longer exists"))?;
    if saved.title.kind == TitleKind::Movie {
        let link = CatalogLink {
            id: saved.id,
            episode: None,
        };
        return Ok(Matched {
            work: r.link_work(work.id, &link, &sources::work_title(&saved.title, None))?,
            others: 0,
            left: 0,
        });
    }
    let Some(number) = number else {
        bail!("Say which episode it is, such as S1 E2");
    };
    // Read before its own link changes.
    let others = others(r, profile, &work)?;
    let Some(matched) = link_episode(r, work.id, saved, number)? else {
        bail!(
            "TMDB lists no S{} E{} of “{}”",
            number.0,
            number.1,
            saved.title.name
        );
    };
    let mut linked = 0;
    for (other, number) in &others {
        let link = CatalogLink {
            id: saved.id,
            episode: Some(*number),
        };
        let free = r.work_for(&link)?.is_none_or(|taken| taken.id == *other);
        if free && link_episode(r, *other, saved, *number)?.is_some() {
            linked += 1;
        }
    }
    Ok(Matched {
        work: matched,
        others: linked,
        left: others.len() - linked,
    })
}

/// Link a work to an episode of a saved series, if it has that episode.
fn link_episode(
    r: &Repo,
    work: WorkId,
    saved: &SavedCatalog,
    number: Number,
) -> Result<Option<Work>> {
    let Some(episode) = saved
        .episodes
        .iter()
        .find(|e| (e.season, e.number) == (number.0, Some(number.1)))
    else {
        return Ok(None);
    };
    let id: CatalogId = saved.id;
    let link = CatalogLink {
        id,
        episode: Some(number),
    };
    let title = sources::work_title(&saved.title, Some(episode));
    r.link_work(work, &link, &title).map(Some)
}
