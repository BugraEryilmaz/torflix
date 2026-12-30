//! What happened and happens by itself: followed series, notifications and
//! the background work.

use torflix_app::background::Command;
use torflix_app::background::readiness::shows;
use torflix_app::home::{Open, card_id};
use torflix_app::status::{ago, now_ms, of};
use torflix_app::words;
use torflix_core::policy::jobs::Job;
use torflix_store::TitleRef;
use torflix_torrent::Cache;

use crate::cards::{Card, Target, Tone};
use crate::core::{Change, Torflix};
use crate::{Result, failed};

/// A followed series and how ready its next episode is.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Follows {
    pub card: Card,
    pub state: String,
    pub detail: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Notice {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub when: String,
    pub new: bool,
    pub target: Option<Target>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Chore {
    pub what: String,
    pub status: String,
    pub trouble: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Activity {
    pub follows: Vec<Follows>,
    pub notices: Vec<Notice>,
    pub chores: Vec<Chore>,
    pub paused: bool,
    /// What films that were streamed take of the phone.
    pub cached: String,
}

/// The episode a notification is about: "release:12:1:3".
fn about(key: &str) -> Option<(i64, (u32, u32))> {
    let mut parts = key.split(':');
    if !matches!(parts.next()?, "release" | "ready") {
        return None;
    }
    let catalog = parts.next()?.parse().ok()?;
    Some((
        catalog,
        (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?),
    ))
}

#[uniffi::export]
impl Torflix {
    /// What there is to see. Notifications count as read from then on.
    pub fn activity(&self) -> Result<Activity> {
        let profile = self.0.someone()?;
        let (device, allowed) = (self.0.device(), self.0.may_transfer());
        let paused = device.background_paused;
        let now = now_ms();
        let (shows, notices, tasks) = self.0.read(move |r| {
            let shows = shows(r, profile, &device, allowed, false, now)?;
            let unread = r.unread_notifications(profile)?;
            let mut notices = Vec::new();
            for n in r.notifications(profile, unread.max(30))? {
                let target = match about(&n.key) {
                    Some((catalog, episode)) => r
                        .catalog(catalog)?
                        .and_then(|saved| TitleRef::of_catalog(&saved.title))
                        .map(|title| {
                            Target::of(&Open {
                                title,
                                catalog: Some(catalog),
                                episode: Some(episode),
                            })
                        }),
                    None => None,
                };
                notices.push(Notice {
                    id: n.id,
                    title: n.title,
                    body: n.body,
                    when: ago(n.created_ms, now),
                    new: !n.read,
                    target,
                });
            }
            let new: Vec<i64> = notices.iter().filter(|n| n.new).map(|n| n.id).collect();
            r.read_listed_notifications(profile, &new)?;
            let mut tasks = Vec::new();
            for queued in r.jobs()? {
                let name = |catalog: i64| -> anyhow::Result<String> {
                    let saved = r.catalog(catalog)?;
                    Ok(saved.map_or_else(|| "a removed title".into(), |c| c.title.name.clone()))
                };
                let what = match &queued.job {
                    Job::Schedule(catalog) => format!("Check {}'s schedule", name(*catalog)?),
                    Job::Lookup {
                        catalog,
                        season,
                        number,
                    } => match (*season, *number) == torflix_core::policy::follow::FILM {
                        true => format!("Look for {}", name(*catalog)?),
                        false => format!("Look for {} S{season} E{number}", name(*catalog)?),
                    },
                    Job::Feed(label) => format!("Check the feed “{label}”"),
                    Job::Prepare { info_hash, file } => {
                        let plan = r.plan(info_hash, *file)?;
                        let work = plan.map_or(Ok(None), |plan| r.work(plan.work))?;
                        format!("Prepare {}", work.map(|w| w.title).unwrap_or_default())
                    }
                };
                tasks.push(Chore {
                    what,
                    trouble: queued.last_error.is_some(),
                    status: match (queued.running, queued.last_error) {
                        (true, _) => "Now".into(),
                        (_, Some(error)) => torflix_app::status::plain(&error),
                        _ => format!("At {}", torflix_app::status::clock(queued.next_ms)),
                    },
                });
            }
            Ok((shows, notices, tasks))
        })?;
        let follows = shows.iter().filter_map(|show| {
            let title = show.title.clone()?;
            let said = of(show, now);
            let id = card_id(17, title.key(), None);
            let open = Open {
                catalog: Some(show.follow.catalog),
                episode: show.next,
                title,
            };
            let name = open.title.name.clone();
            let detail = show.episode.clone();
            let work = torflix_app::home::Work::opening(id, &name, detail, open);
            Some(Follows {
                card: Card::of(&work),
                state: said.short,
                detail: said.detail,
                tone: said.tone.into(),
            })
        });
        let cached = Cache::usage_at(&self.0.config.folder()).map_or(0, |(idle, _)| idle);
        Ok(Activity {
            follows: follows.collect(),
            notices,
            chores: tasks,
            paused,
            cached: words::size(cached),
        })
    }

    pub fn pause_background(&self, paused: bool) -> Result<()> {
        self.0
            .change_device(move |device| device.background_paused = paused)?;
        self.0.seek_wanted();
        self.0.changed(Change::Activity);
        Ok(())
    }

    /// Look at the schedules and the sites now.
    pub fn check_now(&self) {
        self.0.background.send(Command::Recheck);
        self.0.background.send(Command::Reconcile);
    }

    /// Delete the streamed films that are not open now. Answers with what
    /// came free.
    pub fn clear_cache(&self) -> Result<String> {
        let folder = self.0.config.folder();
        let (before, _) = Cache::usage_at(&folder).map_err(failed)?;
        // One that may keep nothing keeps only what is in use.
        Cache::open(&folder, 0).map_err(failed)?;
        let (after, _) = Cache::usage_at(&folder).map_err(failed)?;
        self.0.background.send(Command::Recheck);
        Ok(words::size(before.saturating_sub(after)))
    }
}
