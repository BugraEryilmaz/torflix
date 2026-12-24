//! What the Activity page and the title page show for followed series: each
//! one's next episode for a profile and how ready it is, from the stored
//! follows, finds, jobs and prepared starts.

use torflix_core::policy::download::State as DownloadState;
use torflix_core::policy::follow::{
    Left, Number, Readiness, available_from, find, left, next_episode,
};
use torflix_core::policy::jobs::Job;
use torflix_core::policy::prefetch;
use torflix_core::{DeviceSettings, ProfileId, WorkId};
use torflix_store::{CatalogLink, Follow, PlanState, Repo, TitleRef};

/// One followed series for a profile.
#[derive(Clone, Debug, PartialEq)]
pub struct Show {
    pub follow: Follow,
    /// The series, for its artwork and its page.
    pub title: Option<TitleRef>,
    /// The episode to watch next.
    pub next: Option<Number>,
    pub episode: String,
    /// How many aired episodes it is behind.
    pub left: Option<Left>,
    pub readiness: Readiness,
    /// The library title of the next episode, which Play opens.
    pub work: Option<WorkId>,
    /// The date the next episode was listed with before it moved.
    pub moved_from: Option<String>,
    /// Preparation is on for this series.
    pub prepare: bool,
    /// The source being saved took the place of one that gave out.
    pub replaced: bool,
    /// This viewer started the next episode, so Play goes on from there.
    pub resumes: bool,
    /// When the search for a source of the next episode runs again, while
    /// it has none that plays.
    pub again_ms: Option<i64>,
    /// The episodes this viewer watched.
    pub watched: std::sync::Arc<std::collections::HashSet<Number>>,
}

/// Every series `profile` follows and its next episode's readiness.
pub fn shows(
    r: &Repo,
    profile: ProfileId,
    device: &DeviceSettings,
    transfers_allowed: bool,
    now: i64,
) -> anyhow::Result<Vec<Show>> {
    let settings = r.profile_settings(profile)?;
    let mut shows = Vec::new();
    for follow in r.follows(profile)? {
        let Some(catalog) = r.catalog(follow.catalog)? else {
            continue;
        };
        let prepare = follow.prepare.unwrap_or(settings.prepare);
        let watched = r.watched_episodes(profile, catalog.id)?;
        let next = next_episode(&catalog.episodes, &watched);
        let episode = next.and_then(|n| find(&catalog.episodes, n));
        let mut show = Show {
            title: TitleRef::of_catalog(&catalog.title),
            next,
            episode: episode.map(|e| e.name.clone()).unwrap_or_default(),
            left: left(&catalog.episodes, &watched, now),
            readiness: Readiness::CaughtUp,
            work: None,
            moved_from: next.and_then(|n| r.revisions(catalog.id).ok()?.remove(&n)),
            prepare,
            replaced: false,
            resumes: false,
            again_ms: None,
            watched: watched.into(),
            follow,
        };
        let (Some(number), Some(episode)) = (next, episode) else {
            shows.push(show);
            continue;
        };
        show.readiness = match available_from(episode) {
            None => Readiness::Unannounced,
            Some(at) if at > now => Readiness::Scheduled {
                at_ms: at,
                date_only: episode.stamp_ms.is_none(),
            },
            Some(_) => {
                let link = CatalogLink {
                    id: catalog.id,
                    episode: Some(number),
                };
                let work = r.work_for(&link)?;
                show.work = work.as_ref().map(|w| w.id);
                if let Some(work) = &work {
                    show.replaced = r.sources(work.id)?.len() > 1;
                }
                // Where this viewer goes on from, when it was started.
                let resume = match &work {
                    Some(work) => r.progress(profile, work.id)?.resume_at(),
                    None => 0.,
                };
                show.resumes = resume > 0.;
                aired(
                    r,
                    &show,
                    work.map(|w| w.id),
                    number,
                    resume,
                    device,
                    transfers_allowed,
                )?
            }
        };
        // With no source that plays, the viewer is told when one is looked
        // for again.
        let looking = match &show.readiness {
            Readiness::Searching { .. } | Readiness::Unavailable(_) => true,
            Readiness::Waiting(why) => why.starts_with("retrying: "),
            _ => false,
        };
        if looking {
            show.again_ms = r
                .queued_job(&Job::Lookup {
                    catalog: catalog.id,
                    season: number.0,
                    number: number.1,
                })?
                .map(|job| job.next_ms);
        }
        shows.push(show);
    }
    Ok(shows)
}

fn aired(
    r: &Repo,
    show: &Show,
    work: Option<WorkId>,
    number: Number,
    resume: f64,
    device: &DeviceSettings,
    transfers_allowed: bool,
) -> anyhow::Result<Readiness> {
    let catalog = show.follow.catalog;
    if let Some(work) = work {
        if r.download_for_work(work)?
            .is_some_and(|d| d.state == DownloadState::Complete)
        {
            return Ok(Readiness::Downloaded);
        }
        // Prepared bytes serve every profile, whoever asked for them.
        if let Some(plan) = r.plan_for_work(work)? {
            let waiting = || {
                Readiness::Waiting(
                    plan.error
                        .clone()
                        .unwrap_or_else(|| hold(device, transfers_allowed).into()),
                )
            };
            // A saved start says nothing of the place the viewer goes on
            // from: past what is saved it is a known source like any other,
            // on every page alike.
            let past = |seconds: u32| resume > 0. && resume >= f64::from(seconds);
            return Ok(match plan.state {
                PlanState::Ready | PlanState::Partial if past(plan.ready_seconds) => {
                    Readiness::Found {
                        release: String::new(),
                    }
                }
                PlanState::Ready => Readiness::Ready {
                    seconds: plan.ready_seconds,
                },
                PlanState::Partial => Readiness::Partial {
                    seconds: plan.ready_seconds,
                },
                // Until it plays at once, how much of what that takes is
                // there: its first minute and the end of the file.
                PlanState::Running => Readiness::Preparing {
                    done: plan.done,
                    total: prefetch::to_play(&plan.plan),
                },
                PlanState::Stale => Readiness::Stale,
                PlanState::Failed => {
                    Readiness::Unavailable(plan.error.unwrap_or_else(|| "it failed".into()))
                }
                // Part of it is there and the rest waits for its turn.
                PlanState::Waiting if plan.error.is_none() && plan.done > 0 => {
                    Readiness::Preparing {
                        done: plan.done,
                        total: prefetch::to_play(&plan.plan),
                    }
                }
                PlanState::Waiting => waiting(),
            });
        }
    }
    let lookup = r.queued_job(&Job::Lookup {
        catalog,
        season: number.0,
        number: number.1,
    })?;
    let found = r.finds(catalog)?.remove(&number);
    Ok(match found {
        // The viewer's own source for it is in the library: one is known,
        // whatever the background has found.
        None if work.is_some() => Readiness::Found {
            release: String::new(),
        },
        None => Readiness::Searching {
            checked_ms: lookup.and_then(|j| j.last_run_ms),
        },
        Some(find) if show.prepare && work.is_none() => {
            match lookup.filter(|j| j.attempts > 0).and_then(|j| j.last_error) {
                Some(error) => Readiness::Waiting(format!("retrying: {error}")),
                None if !transfers_allowed => {
                    Readiness::Waiting("allow torrent transfers to prepare it".into())
                }
                None if device.background_paused => {
                    Readiness::Waiting("background work is paused".into())
                }
                None => Readiness::Found {
                    release: find.release,
                },
            }
        }
        Some(_) if show.prepare => Readiness::Waiting(hold(device, transfers_allowed).into()),
        Some(find) => Readiness::Found {
            release: find.release,
        },
    })
}

/// Why a wanted preparation has not started.
fn hold(device: &DeviceSettings, transfers_allowed: bool) -> &'static str {
    if !transfers_allowed {
        "allow torrent transfers to prepare it"
    } else if device.background_paused {
        "background work is paused"
    } else {
        "queued"
    }
}
