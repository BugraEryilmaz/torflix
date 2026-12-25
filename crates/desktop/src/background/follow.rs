//! Following: planning what background work the follows need, refreshing
//! schedules, checking feeds and searching for aired episodes. Episodes and
//! films a viewer asked to download are searched for the same way, followed or
//! not, and so is the episode after the one that plays (see `ahead`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::Result;
use torflix_core::catalog::{CatalogEpisode, TitleKind};
use torflix_core::policy::follow::{
    FEED_EVERY_MS, FILM, FILM_DATES_EVERY_MS, Number, RECENT_MS, available_from, episode_after,
    find, latest_aired, lookup_delay, next_episode, release_key, schedule_delay,
};
use torflix_core::policy::habit::{Habit, History};
use torflix_core::policy::health::Health;
use torflix_core::policy::jobs::{Job, retry_delay};
use torflix_core::policy::names::contains_title;
use torflix_core::policy::prefetch::{self, Amount, LEAST, Rank, Want, allot, room};
use torflix_core::policy::release::{
    Candidate, Capability, Verified, automatic, confident, merge, rank,
};
use torflix_core::{ProfileId, ProfileSettings, Work, WorkKind};
use torflix_providers::search::Event as SearchEvent;
use torflix_store::{CatalogLink, Find, Follow, PlanState, Repo, SavedCatalog, now_ms};
use torflix_torrent::Cancel;

use super::ahead::Upcoming;
use super::{Env, Event, Outcome, prepare};
use crate::{downloads, seasons, sources, torrents};

/// A source whose start failed this many times for another reason than
/// its swarm gives way to another.
const REPLACE_AFTER: u32 = 2;
/// How far behind the others an episode goes for each source of it that was
/// given up, in the seconds preparations are ordered by: further than any
/// two dates lie apart, so no series watched or aired however long ago goes
/// behind it. Its next source waits for the starts that have not had a
/// turn, so one title with only slow sources never holds the others up.
const REPLACED_BEHIND: i64 = 100_000_000_000;
/// A start whose swarm has not answered yet counts as this much less urgent:
/// behind every start still on its first source, also one of a series last
/// watched or aired years before, and ahead of the ones whose source was
/// given up.
pub(super) const SILENT_BEHIND: i64 = REPLACED_BEHIND / 2;
/// An episode after the next one counts as this much less urgent: behind the
/// next episode of every other series.
const LATER_BEHIND: i64 = REPLACED_BEHIND / 4;
/// Why an episode waits that gets no room in the cache.
pub(super) const NO_ROOM: &str = "Waiting for room: other episodes take what the media cache has";
/// With this many episodes of a season wanted, a season pack goes before the
/// releases of single ones: it settles them all, in one quality.
const PACK_FROM: usize = 3;
/// What puts a pack before them, above any score of [`rank`].
const PACK_FIRST: i64 = 1 << 40;

/// The order a start is prepared in, higher first: the series watched most
/// recently, then the newest release, each behind the ones whose first
/// source still stands.
pub(super) fn urgency(recent_ms: i64, sources: usize) -> i64 {
    recent_ms / 1000 - sources.saturating_sub(1) as i64 * REPLACED_BEHIND
}

/// Whether the source `work` plays from could not be prepared and another
/// should take its place: nobody sent its start, or its swarm is too slow
/// to play it, or it is not the video it claims to be, or it failed
/// repeatedly. Another source only takes its place once one answers, so
/// a connection that is down replaces nothing.
fn needs_replacing(r: &Repo, work: &Work) -> Result<bool> {
    let WorkKind::Torrent {
        info_hash, file, ..
    } = &work.kind
    else {
        return Ok(false);
    };
    let Some(plan) = r.plan(info_hash, *file)? else {
        return Ok(false);
    };
    if plan.state != PlanState::Failed {
        return Ok(false);
    }
    if plan
        .error
        .as_deref()
        .is_some_and(|e| e.starts_with(prefetch::TOO_SLOW) || e.starts_with(prefetch::NO_DATA))
    {
        return Ok(true);
    }
    let job = Job::Prepare {
        info_hash: info_hash.clone(),
        file: *file,
    };
    // A start that is not a video fails once and has no retry queued.
    Ok(r.queued_job(&job)?
        .is_none_or(|job| job.attempts >= REPLACE_AFTER))
}

/// Who follows a series and what each one is at. Whoever watches an episode
/// of it now counts as one more, for the episode after it.
struct Follower {
    profile: ProfileId,
    /// Watching the episode before `coming` at this moment.
    watching: bool,
    /// The episodes to see to: the next one, and while the viewer watches in
    /// a row the ones after it too, each once the one before is here whole.
    coming: Vec<Number>,
    /// Preparation is on for this series.
    prepare: bool,
    /// How much of each to prepare.
    amount: Amount,
    habit: Habit,
    last_played: Option<i64>,
}

fn followers(
    r: &Repo,
    catalog: &SavedCatalog,
    follows: &[Follow],
    upcoming: Option<&Upcoming>,
) -> Result<Vec<Follower>> {
    let mut list = Vec::new();
    let now = now_ms();
    if let Some(next) = upcoming.filter(|next| next.catalog == catalog.id) {
        // The series' own choice when it is followed, else the profile's.
        let settings = r.profile_settings(next.profile)?;
        let chosen = r
            .follow_of(next.profile, catalog.id)?
            .and_then(|f| f.prepare);
        // The episode that plays counts as finished: it is by the time the
        // next one is wanted.
        let playing = r.work_link(next.playing)?.and_then(|link| link.episode);
        let mut watched = r.watched_episodes(next.profile, catalog.id)?;
        watched.extend(playing);
        let mut finished = r.last_finished(next.profile, catalog.id, playing)?;
        finished.insert(0, now);
        let history = History {
            episodes: &catalog.episodes,
            watched: &watched,
            finished: &finished,
            touched: Some(now),
        };
        let habit = Habit::of(&history, next.number, now);
        list.push(Follower {
            profile: next.profile,
            watching: true,
            coming: vec![next.number],
            prepare: chosen.unwrap_or(settings.prepare),
            amount: amount(&settings, habit),
            habit,
            last_played: Some(now),
        });
    }
    for follow in follows.iter().filter(|f| f.catalog == catalog.id) {
        let settings = r.profile_settings(follow.profile)?;
        let watched = r.watched_episodes(follow.profile, catalog.id)?;
        let prepare = follow.prepare.unwrap_or(settings.prepare);
        let next = next_episode(&catalog.episodes, &watched);
        let (mut habit, mut coming) = (Habit::Other, Vec::new());
        if let Some(next) = next {
            let history = History {
                episodes: &catalog.episodes,
                watched: &watched,
                finished: &r.last_finished(follow.profile, catalog.id, None)?,
                touched: r.last_touched(follow.profile, catalog.id)?,
            };
            habit = Habit::of(&history, next, now);
            coming.push(next);
            // A number of minutes the viewer chose is about the next one.
            if prepare && settings.prepare_minutes.is_none() {
                add_later(r, catalog, &mut coming, habit.episodes(), now)?;
            }
        }
        list.push(Follower {
            profile: follow.profile,
            watching: false,
            coming,
            prepare,
            amount: amount(&settings, habit),
            habit,
            last_played: r.last_played(follow.profile, catalog.id)?,
        });
    }
    Ok(list)
}

/// How much of an episode to prepare: what the viewer chose, else what the
/// way they watch the series asks for.
fn amount(settings: &ProfileSettings, habit: Habit) -> Amount {
    match settings.prepare_minutes {
        Some(minutes) => Amount::Seconds(u32::from(minutes) * 60),
        None => habit.amount(),
    }
}

/// Go on from the next episode in `coming` to the ones after it that are out,
/// up to `most` in all. Each is only seen to once the one before is on this
/// computer whole, so a source is looked for and a transfer made for one at a
/// time.
fn add_later(
    r: &Repo,
    catalog: &SavedCatalog,
    coming: &mut Vec<Number>,
    most: usize,
    now: i64,
) -> Result<()> {
    while coming.len() < most
        && let Some(&last) = coming.last()
        && here_whole(r, catalog.id, last)?
        && let Some(after) = episode_after(&catalog.episodes, last)
        && find(&catalog.episodes, after).is_some_and(|e| aired(e, now))
    {
        coming.push(after);
    }
    Ok(())
}

/// Whether all of an episode is on this computer.
fn here_whole(r: &Repo, catalog: i64, number: Number) -> Result<bool> {
    let link = CatalogLink {
        id: catalog,
        episode: Some(number),
    };
    let Some(work) = r.work_for(&link)? else {
        return Ok(false);
    };
    let downloaded = r
        .download_for_work(work.id)?
        .is_some_and(|d| d.state == torflix_core::policy::download::State::Complete);
    Ok(downloaded
        || match &work.kind {
            WorkKind::LocalFile { .. } => true,
            WorkKind::Torrent {
                info_hash, file, ..
            } => r.plan(info_hash, *file)?.is_some_and(|plan| plan.whole()),
        })
}

fn aired(episode: &CatalogEpisode, now: i64) -> bool {
    available_from(episode).is_some_and(|at| at <= now)
}

/// An episode some profiles want prepared.
struct Wanted {
    work: torflix_core::WorkId,
    size: u64,
    runtime: Option<u64>,
    /// The most any of them wants of it as the next episode, and the best
    /// reason for it.
    amount: Amount,
    rank: Rank,
    /// How far after the next episode it comes for one who wants it then.
    later: Option<usize>,
    owners: BTreeSet<ProfileId>,
    priority: i64,
}

/// Bring the queue and the prepared starts in line with the follows: a
/// schedule check per followed series, a search for each next or newly
/// aired episode without a source, a feed check per feed, and a plan per
/// release file that a preparing profile watches next, shared by every
/// profile that wants the same bytes. How much of each is prepared follows
/// how its viewers watch the series (`policy::habit`) and the room the cache
/// has (`prefetch::allot`). The episode after the one that
/// plays is wanted as well, once it is time: its source from the torrent
/// that plays, if that holds it, or from a search, and its start where the
/// viewer has preparation on. Work nobody needs any more is dropped, and a
/// preparation in progress for it stops.
pub fn reconcile(env: &Env) -> Result<()> {
    let feeds = env.providers.feeds();
    let allowed = env.transfers_allowed();
    let root = downloads::root(&env.device);
    let now = now_ms();
    let watching = env.shared.watching();
    let playing = watching.as_ref().map(|w| w.work);
    let limit = prepare::target(env);
    let room = room(limit, prepare::free(env));
    env.store
        .run_blocking(move |r| {
            // What is wanted for downloading: whatever has a source by now
            // starts, whoever found it.
            let settled = seasons::settle(r, &root)?;
            let follows = r.all_follows()?;
            let followed: BTreeSet<i64> = follows.iter().map(|f| f.catalog).collect();
            let upcoming = match &watching {
                Some(watching) if allowed => watching.upcoming(r, now)?,
                _ => None,
            };
            // What waits for a later try is tried now, once.
            let hurry = watching.is_some_and(|w| w.first);
            let (mut next_search, mut next_start) = (None, None);
            let mut catalogs = followed.clone();
            catalogs.extend(upcoming.iter().map(|next| next.catalog));
            let mut keep: BTreeSet<String> = BTreeSet::new();
            let mut wanted: BTreeMap<(String, usize), Wanted> = BTreeMap::new();
            for &id in &catalogs {
                let Some(catalog) = r.catalog(id)? else {
                    continue;
                };
                if followed.contains(&id) {
                    let schedule = Job::Schedule(id);
                    let due = catalog.refreshed_ms + schedule_delay(&catalog.episodes, now);
                    r.ensure_job(&schedule, due, 0)?;
                    keep.insert(schedule.key());
                }
                let people = followers(r, &catalog, &follows, upcoming.as_ref())?;
                let finds = r.finds(id)?;
                let mut episodes: BTreeMap<Number, Vec<&Follower>> = BTreeMap::new();
                // The episode before each one that is not the next: the
                // torrent that one plays from may hold it too.
                let mut before: BTreeMap<Number, Number> = BTreeMap::new();
                for person in &people {
                    for number in &person.coming {
                        episodes.entry(*number).or_default().push(person);
                    }
                    before.extend(person.coming.windows(2).map(|pair| (pair[1], pair[0])));
                }
                let latest =
                    latest_aired(&catalog.episodes, now).filter(|_| followed.contains(&id));
                if let Some(latest) = latest {
                    episodes.entry(latest).or_default();
                }
                for (number, next_for) in episodes {
                    let Some(episode) = find(&catalog.episodes, number) else {
                        continue;
                    };
                    let link = CatalogLink {
                        id,
                        episode: Some(number),
                    };
                    let mut work = r.work_for(&link)?;
                    // Watched up to right now: it is played in minutes, so it
                    // gets a source also without preparation.
                    let soon = upcoming.as_ref().filter(|next| next.link() == link);
                    if work.is_none() {
                        let beside = match (soon, before.get(&number)) {
                            (Some(next), _) => Some(next.playing),
                            (None, Some(before)) => {
                                let link = CatalogLink {
                                    id,
                                    episode: Some(*before),
                                };
                                r.work_for(&link)?.map(|work| work.id)
                            }
                            (None, None) => None,
                        };
                        if let Some(beside) = beside.filter(|_| allowed) {
                            work = seasons::from_playing(r, &catalog, number, beside)?;
                        }
                    }
                    let preparers: Vec<&&Follower> =
                        next_for.iter().filter(|p| p.prepare).collect();
                    let wants = !preparers.is_empty() || soon.is_some();
                    let found = finds.contains_key(&number);
                    // A saved source that cannot be prepared gives way to
                    // another one.
                    let replace = match &work {
                        Some(work) if wants && allowed => needs_replacing(r, work)?,
                        _ => false,
                    };
                    // Search until a source is found, and until a preparing
                    // profile has a library title to prepare. Before it airs,
                    // the search waits for the air time.
                    // One that is only wanted to play next, or after the next,
                    // needs no search once it has a source.
                    let news = latest == Some(number)
                        || next_for
                            .iter()
                            .any(|p| !p.watching && p.coming.first() == Some(&number));
                    let search = replace
                        || (!found && (news || work.is_none()))
                        || (wants && work.is_none() && allowed);
                    if search && let Some(at) = available_from(episode) {
                        let job = Job::Lookup {
                            catalog: id,
                            season: number.0,
                            number: number.1,
                        };
                        r.ensure_job(&job, at, 0)?;
                        keep.insert(job.key());
                        if soon.is_some() {
                            if hurry {
                                r.enqueue(&job, now, 0)?;
                            }
                            next_search = Some(job);
                        }
                    }
                    let Some(work) = work else {
                        continue;
                    };
                    if preparers.is_empty() || !(aired(episode, now) || soon.is_some()) {
                        continue;
                    }
                    if r.download_for_work(work.id)?
                        .is_some_and(|d| d.state == torflix_core::policy::download::State::Complete)
                    {
                        continue;
                    }
                    let WorkKind::Torrent {
                        info_hash,
                        file,
                        size,
                        ..
                    } = &work.kind
                    else {
                        continue;
                    };
                    let sources = r.sources(work.id)?;
                    let tried = sources.len();
                    let runtime = sources
                        .into_iter()
                        .find(|s| s.current)
                        .and_then(|s| s.duration_ms)
                        .map(|ms| ms / 1000)
                        .or(catalog.title.runtime.map(|m| u64::from(m) * 60))
                        // A series with no stated runtime: a usual episode,
                        // as the source's rate is judged. Otherwise a small
                        // file's start would be most of the file.
                        .or(Some(sources::EPISODE_SECONDS));
                    if soon.is_some_and(|_| preparers.iter().any(|p| p.watching)) {
                        next_start = Some(Job::Prepare {
                            info_hash: info_hash.clone(),
                            file: *file,
                        });
                    }
                    let entry =
                        wanted
                            .entry((info_hash.clone(), *file))
                            .or_insert_with(|| Wanted {
                                work: work.id,
                                size: *size,
                                runtime,
                                amount: Amount::Seconds(0),
                                rank: Rank::Later,
                                later: None,
                                owners: BTreeSet::new(),
                                priority: i64::MIN,
                            });
                    for person in preparers {
                        entry.owners.insert(person.profile);
                        let place = person.coming.iter().position(|n| *n == number);
                        let later = place.filter(|place| *place > 0);
                        if let Some(place) = later {
                            entry.later = Some(entry.later.map_or(place, |l| l.min(place)));
                        } else {
                            let rank = person.habit.rank();
                            entry.rank = match entry.amount {
                                Amount::Seconds(0) => rank,
                                _ => entry.rank.max(rank),
                            };
                            entry.amount = entry.amount.max(person.amount);
                        }
                        let recent = person
                            .last_played
                            .or(available_from(episode))
                            .unwrap_or_default();
                        let behind = if later.is_some() { LATER_BEHIND } else { 0 };
                        entry.priority = entry.priority.max(urgency(recent, tried) - behind);
                    }
                }
            }
            for want in r.wanted_downloads()? {
                if !allowed {
                    break;
                }
                let Some(saved) = r.catalog(want.catalog)? else {
                    continue;
                };
                let due = seasons::due(&saved, now);
                if let Some(at) = due {
                    let job = seasons::lookup(want.catalog, want.episode);
                    r.ensure_job(&job, at, 0)?;
                    // A film can come out sooner than it was listed for.
                    if want.episode == FILM
                        && r.queued_job(&job)?
                            .is_some_and(|q| !q.running && q.attempts == 0 && q.next_ms > at)
                    {
                        r.enqueue(&job, at, 0)?;
                    }
                    keep.insert(job.key());
                }
                // One that is not out yet may get its date, or another one.
                if due.is_none_or(|at| at > now) {
                    let dates = Job::Schedule(want.catalog);
                    r.ensure_job(&dates, saved.refreshed_ms + FILM_DATES_EVERY_MS, 0)?;
                    keep.insert(dates.key());
                }
            }
            let mut planned: BTreeSet<(String, usize)> = BTreeSet::new();
            // Of equal rank the more urgent gets room first.
            let mut wanted: Vec<((String, usize), Wanted)> = wanted.into_iter().collect();
            wanted.sort_by_key(|(_, want)| std::cmp::Reverse(want.priority));
            let mut wants = Vec::new();
            for ((info_hash, file), want) in &wanted {
                let held = r.plan(info_hash, *file)?;
                // The start of a series nobody touches is not fetched again
                // once it had to go.
                let gone = want.rank == Rank::Untouched
                    && want.later.is_none()
                    && held.as_ref().is_some_and(|p| p.state == PlanState::Stale);
                wants.push(Want {
                    size: want.size,
                    runtime: want.runtime,
                    piece: torflix_torrent::piece_length(&r.metainfo(info_hash)?)?,
                    amount: want.amount,
                    rank: want.rank,
                    later: want.later,
                    held: held
                        .filter(|p| p.state == PlanState::Ready)
                        .map(|p| match p.whole() {
                            true => Amount::Whole,
                            false => Amount::Seconds(p.ready_seconds),
                        }),
                    free: gone || playing == Some(want.work),
                });
            }
            let granted = allot(&wants, room);
            for ((((info_hash, file), want), sized), plan) in
                wanted.into_iter().zip(wants).zip(granted)
            {
                // An episode after the next one waits for room unseen.
                if plan.is_none() && want.rank == Rank::Later {
                    continue;
                }
                let rank = plan.as_ref().map(|plan| match want.later {
                    Some(_) if plan.whole() => want.rank.max(Rank::Later),
                    _ => want.rank,
                });
                let plan = plan.unwrap_or_else(|| {
                    let least = want.amount.min(LEAST);
                    prefetch::plan(sized.size, sized.runtime, sized.piece, least)
                });
                let owners: Vec<ProfileId> = want.owners.into_iter().collect();
                r.save_plan(want.work, &info_hash, file, &plan, rank, &owners)?;
                let saved = r.plan(&info_hash, file)?.expect("saved above");
                let job = Job::Prepare {
                    info_hash: info_hash.clone(),
                    file,
                };
                planned.insert((info_hash.clone(), file));
                let waits = saved.error.as_deref() == Some(NO_ROOM);
                match (rank, saved.state) {
                    (None, PlanState::Waiting | PlanState::Failed) if !waits => {
                        r.set_plan_state(
                            &info_hash,
                            file,
                            PlanState::Waiting,
                            saved.done,
                            0,
                            Some(NO_ROOM),
                        )?;
                    }
                    (Some(_), PlanState::Waiting) if waits => {
                        r.set_plan_state(
                            &info_hash,
                            file,
                            PlanState::Waiting,
                            saved.done,
                            0,
                            None,
                        )?;
                    }
                    _ => {}
                }
                // Nothing is fetched without room, nor for nobody.
                let left_alone = rank == Some(Rank::Untouched) && saved.state == PlanState::Stale;
                if rank.is_none() || left_alone {
                    continue;
                }
                match saved.state {
                    PlanState::Waiting | PlanState::Running => {
                        r.ensure_job(&job, now, want.priority)?
                    }
                    // Prepared again at the next schedule check.
                    PlanState::Stale | PlanState::Partial => r.ensure_job(
                        &job,
                        saved.updated_ms + schedule_delay(&[], now),
                        want.priority,
                    )?,
                    // One that plays at once is still to be filled.
                    PlanState::Ready if !saved.filled() => {
                        r.ensure_job(&job, now, want.priority)?
                    }
                    // A failed one retries on its own schedule.
                    PlanState::Failed | PlanState::Ready => {}
                }
                if hurry && next_start.as_ref() == Some(&job) && r.queued_job(&job)?.is_some() {
                    r.enqueue(&job, now, want.priority)?;
                }
                // A ready or failed start keeps a retry it already has.
                let settled = matches!(saved.state, PlanState::Failed) || saved.filled();
                if !settled || r.queued_job(&job)?.is_some() {
                    keep.insert(job.key());
                }
            }
            let mut dropped = Vec::new();
            for plan in r.plans()? {
                if !planned.contains(&(plan.info_hash.clone(), plan.file)) {
                    r.drop_plan(&plan.info_hash, plan.file)?;
                    dropped.push(Job::Prepare {
                        info_hash: plan.info_hash,
                        file: plan.file,
                    });
                }
            }
            if !followed.is_empty() {
                for label in &feeds {
                    let job = Job::Feed(label.clone());
                    r.ensure_job(&job, now, 0)?;
                    keep.insert(job.key());
                }
            }
            for queued in r.jobs()? {
                if !keep.contains(&queued.job.key()) && !queued.running {
                    r.drop_job(&queued.job)?;
                }
            }
            Ok((dropped, settled, next_start, next_search))
        })
        .map(|(dropped, settled, next_start, next_search)| {
            if let Some(playing) = playing {
                env.shared.planned_next(playing, next_start, next_search);
            }
            if !dropped.is_empty() {
                log::info!("Stopped preparing {} starts nobody needs", dropped.len());
            }
            if settled > 0 {
                let _ = env.events.try_send(Event::Downloads);
            }
            // What the plans say now holds for the cache as well. While
            // something uses it, that is done when it stops.
            if let Some(_quiet) = env.shared.quiet() {
                prepare::tidy(env, limit, None);
            }
        })
}

/// After waking, refresh every followed schedule now.
pub fn refresh_all(env: &Env) {
    let refreshed = env.store.run_blocking(|r| {
        let now = now_ms();
        for follow in r.all_follows()? {
            r.enqueue(&Job::Schedule(follow.catalog), now, 0)?;
        }
        Ok(())
    });
    if let Err(e) = refreshed {
        log::warn!("Cannot queue schedule checks: {e:#}");
    }
}

/// Refresh a followed series, or a film that is wanted before it is out, from
/// its catalog providers.
pub(super) fn schedule(env: &Env, catalog: i64) -> Outcome {
    let saved = match env.store.run_blocking(move |r| r.catalog(catalog)) {
        Ok(Some(saved)) => saved,
        Ok(None) => return Outcome::Done(None),
        Err(e) => return Outcome::Retry(format!("{e:#}"), retry_delay),
    };
    let (title, episodes) = match env.providers.lookup(&saved) {
        Ok(found) => found,
        Err(e) => return Outcome::Retry(e, retry_delay),
    };
    let next = now_ms()
        + match title.kind {
            TitleKind::Series => schedule_delay(&episodes, now_ms()),
            TitleKind::Movie => FILM_DATES_EVERY_MS,
        };
    let saved = env
        .store
        .run_blocking(move |r| r.save_catalog(&title, &episodes));
    if let Err(e) = saved {
        return Outcome::Retry(format!("{e:#}"), retry_delay);
    }
    if let Err(e) = reconcile(env) {
        log::warn!("Cannot plan background work: {e:#}");
    }
    Outcome::Done(Some(next))
}

/// Check a feed, only fetching it if it changed. New items naming a
/// followed series bring its searches forward.
pub(super) fn feed(env: &Env, label: &str) -> Outcome {
    let key = format!("feed:{label}");
    let cursor = {
        let key = key.clone();
        env.store.run_blocking(move |r| r.feed_cursor(&key))
    };
    let (etag, modified) = cursor.ok().flatten().unwrap_or_default();
    let next = now_ms() + FEED_EVERY_MS;
    let titles = match env
        .providers
        .feed(label, etag.as_deref(), modified.as_deref())
    {
        Ok(None) => return Outcome::Done(Some(next)),
        Ok(Some((titles, etag, modified))) => {
            let saved = env.store.run_blocking(move |r| {
                r.save_feed_cursor(&key, etag.as_deref(), modified.as_deref())
            });
            if let Err(e) = saved {
                log::warn!("Cannot save a feed cursor: {e:#}");
            }
            titles
        }
        Err(e) => return Outcome::Retry(e, retry_delay),
    };
    let moved = env.store.run_blocking(move |r| {
        let now = now_ms();
        let mut moved = 0;
        for queued in r.jobs()? {
            let Job::Lookup { catalog, .. } = &queued.job else {
                continue;
            };
            if queued.next_ms <= now {
                continue;
            }
            let Some(saved) = r.catalog(*catalog)? else {
                continue;
            };
            if titles.iter().any(|t| contains_title(t, &saved.title.name)) {
                r.enqueue(&queued.job, now, queued.priority)?;
                moved += 1;
            }
        }
        Ok(moved)
    });
    match moved {
        Ok(n) if n > 0 => log::info!("A feed brought {n} searches forward"),
        Ok(_) => {}
        Err(e) => log::warn!("Cannot read the queue: {e:#}"),
    }
    Outcome::Done(Some(next))
}

/// Search the enabled providers for an aired episode, or for a film a viewer
/// asked to download. The confident
/// matches are asked for their torrents at once, and the best one that
/// answers is recorded: a listing nobody shares any more is not a find. It
/// is announced once per interested profile, however many providers list
/// it. When a profile prepares the episode, the torrent is saved as the
/// episode's library title. A saved source that could not be prepared is
/// replaced by the next one that answers.
pub(super) fn lookup(env: &Env, catalog: i64, number: Number, cancel: &Cancel) -> Outcome {
    let watching = env.shared.watching();
    let allowed = env.transfers_allowed();
    let state = env.store.run_blocking(move |r| {
        let Some(saved) = r.catalog(catalog)? else {
            return Ok(None);
        };
        let follows = r.all_follows()?;
        let upcoming = match watching {
            Some(watching) if allowed => watching.upcoming(r, now_ms())?,
            _ => None,
        };
        let people = followers(r, &saved, &follows, upcoming.as_ref())?;
        let work = r.work_for(&seasons::link(catalog, number))?;
        // The sources that already failed for it, when one must give way.
        let failed: Option<Vec<String>> = match &work {
            Some(work) if needs_replacing(r, work)? => Some(
                r.sources(work.id)?
                    .into_iter()
                    .map(|s| s.info_hash.to_ascii_lowercase())
                    .collect(),
            ),
            _ => None,
        };
        let find = r.finds(catalog)?.remove(&number);
        let health = r.health()?;
        let wanted: Vec<_> = r
            .wanted_downloads()?
            .into_iter()
            .filter(|w| w.catalog == catalog)
            .collect();
        let wanting = wanted.iter().find(|w| w.episode == number);
        let seek = match wanting {
            Some(want) => Some(Seek {
                settings: r.profile_settings(want.profile)?,
                packs: wanted
                    .iter()
                    .filter(|w| w.profile == want.profile && w.episode.0 == number.0)
                    .count()
                    >= PACK_FROM,
            }),
            None => None,
        };
        let mut settings = HashMap::new();
        for person in &people {
            settings.insert(person.profile, r.profile_settings(person.profile)?);
        }
        Ok(Some((
            saved, people, work, failed, find, health, settings, seek,
        )))
    });
    let (saved, people, work, failed, find, health, settings, seek) = match state {
        Ok(Some(state)) => state,
        Ok(None) => return Outcome::Done(None),
        Err(e) => return Outcome::Retry(format!("{e:#}"), retry_delay),
    };
    let now = now_ms();
    // A film has none.
    let episode = torflix_core::policy::follow::find(&saved.episodes, number).cloned();
    if episode.is_none() && saved.title.kind == TitleKind::Series {
        return Outcome::Done(None);
    }
    // Asked for by the viewer, whatever is known of when an episode aired. A
    // film is looked for once it is out.
    if let Some(seek) = seek.filter(|_| env.transfers_allowed()) {
        let due = seasons::due(&saved, now);
        if work.is_none() && due.is_none_or(|at| at > now) {
            return Outcome::Done(due);
        }
        let outcome = match work {
            // It got a source meanwhile.
            Some(_) => match reconcile(env) {
                Ok(()) => Outcome::Done(None),
                Err(e) => Outcome::Retry(format!("{e:#}"), retry_delay),
            },
            None => {
                let episode = episode.as_ref();
                find_download(env, &saved, episode, number, &seek, &health, cancel)
            }
        };
        return match outcome {
            // What following wants of it comes next.
            Outcome::Done(_) if !people.is_empty() => Outcome::Done(Some(now_ms())),
            outcome => outcome,
        };
    }
    let Some(episode) = episode else {
        return Outcome::Done(None);
    };
    match available_from(&episode) {
        None => return Outcome::Done(None),
        Some(at) if at > now => return Outcome::Done(Some(at)),
        Some(_) => {}
    }
    if people.is_empty() {
        return Outcome::Done(None);
    }
    // Whoever prepares it, or watches the episode before it now, needs a
    // source to play from.
    let preparers: Vec<&Follower> = people
        .iter()
        .filter(|p| (p.prepare || p.watching) && p.coming.contains(&number))
        .collect();
    let replacing = failed.is_some() && !preparers.is_empty();
    if find.is_some() && !replacing && (preparers.is_empty() || work.is_some()) {
        return Outcome::Done(None);
    }
    let mut candidates = search(env, &saved, Some(&episode), &health);
    if cancel.is_cancelled() {
        return Outcome::Yield(now_ms(), None);
    }
    let failed = failed.filter(|_| replacing).unwrap_or_default();
    for candidate in &mut candidates {
        if candidate
            .info_hash
            .as_ref()
            .is_some_and(|hash| failed.contains(&hash.to_ascii_lowercase()))
        {
            candidate.verified = Some(Verified::Failed("It could not be prepared".into()));
        }
    }
    // The profile that prepares, or else followed, first chooses.
    let lead = preparers
        .first()
        .copied()
        .or(people.first())
        .map(|p| p.profile)
        .expect("someone follows");
    let mut prefs = sources::preferences(&settings[&lead]);
    prefs.trusted = env.providers.trusted();
    let ranked = rank(
        &candidates,
        &prefs,
        &Capability::default(),
        &sources::want(&saved.title),
    );
    let Some(best) = automatic(&ranked) else {
        let why = if candidates.is_empty() {
            "No source listed yet"
        } else if replacing {
            "No other source listed yet"
        } else {
            "No confident source yet"
        };
        return Outcome::Retry(why.into(), lookup_delay);
    };
    let title = sources::work_title(&saved.title, Some(&episode));
    let news = available_from(&episode).is_some_and(|at| now - at <= RECENT_MS);
    if !env.transfers_allowed() {
        // Nothing may be asked of a swarm: the best listing is the find.
        // Its torrent is fetched once transfers are allowed, when reconcile
        // queues this search again.
        if find.is_none() {
            announce(
                env,
                catalog,
                number,
                &candidates[best.index],
                &title,
                &people,
                news,
            );
        }
        return Outcome::Done(None);
    }
    // Whoever prepares the episode wants a source that plays. The search
    // then reads the starts of the sources as Play does, and keeps one
    // that arrives fast enough, in one go. Without the transfers
    // (playback has them, or the computer runs on battery) the torrents
    // are only asked for, and preparing the episode judges its source. So
    // the source of an episode that plays next is found without taking
    // anything from the one that plays.
    let measuring = (!preparers.is_empty())
        .then(|| env.measure(cancel))
        .flatten();
    let (index, metainfo, file) = if let Some(hold) = &measuring {
        // Read without the background limit, as Play reads: under the limit
        // a swarm that plays a file and one that only fills the limit look
        // alike. Each read lasts seconds and is all the preparation gets to
        // judge a 2160p file by.
        let fetch = sources::Fetch {
            http: &env.http,
            config: &env.config,
            device: &env.device,
            limit: env.config.limit.unwrap_or(env.device.cache_limit_mib),
            patient: true,
        };
        let chosen = sources::choose(
            &candidates,
            &ranked,
            &saved.title,
            Some(&episode),
            &fetch,
            &hold.cancel,
            &mut |_| {},
        );
        match chosen {
            sources::Chosen::Play(picked) => match picked.verified {
                // The least slow of sources that are all too slow: playing
                // it would only buffer.
                Verified::Slow {
                    rate_bps,
                    needed_bps,
                } => {
                    return Outcome::Retry(
                        format!(
                            "No source is fast enough to play right now: the best sends {:.1} \
                             of the {:.1} Mbit/s it needs",
                            rate_bps as f64 / 1e6,
                            needed_bps as f64 / 1e6
                        ),
                        lookup_delay,
                    );
                }
                _ => (picked.index, picked.metainfo, picked.file),
            },
            // Starts arrived, and none anywhere near what its file needs.
            sources::Chosen::TooSlow(_) => {
                return Outcome::Retry(
                    "No source is fast enough to play right now".into(),
                    lookup_delay,
                );
            }
            sources::Chosen::Nothing(_) => {
                return Outcome::Retry(
                    "Nobody is sharing it right now: no source sent any of it".into(),
                    lookup_delay,
                );
            }
            // Playback took the transfers, or background work was paused.
            sources::Chosen::Cancelled => return Outcome::Yield(now_ms(), None),
        }
    } else {
        // Ask the confident sources for their torrents, a few at once, so
        // one nobody shares any more does not hold the episode back. A
        // torrent that is asked for is only listed: none of its data is
        // fetched and nothing is written to the cache, so this engine and
        // a preparation running beside it never share a cache entry.
        let engine = match torrents::engine(&env.config, &env.device) {
            Ok(engine) => Arc::new(engine),
            Err(e) => return Outcome::Retry(e, retry_delay),
        };
        let picks: Vec<(usize, i64)> = confident(&ranked)
            .map(|r| (r.index, r.score))
            .take(sources::ASK_MAX)
            .collect();
        let mut race = sources::Race::start(
            &engine,
            &picks,
            &candidates,
            &saved.title,
            Some(&episode),
            &env.http,
            &env.config,
            cancel,
        );
        let found = loop {
            match race.next(cancel) {
                // Paused, or torrents withdrawn, while they were asked.
                Err(()) => return Outcome::Yield(now_ms(), None),
                Ok(None) => break None,
                // A torrent URL only shows which torrent it is once fetched.
                Ok(Some((_, metainfo, _)))
                    if failed.contains(&metainfo.info_hash.to_ascii_lowercase()) => {}
                Ok(Some(answer)) => break Some(answer),
            }
        };
        let (asked, _) = race.counts();
        drop(race);
        sources::stop(engine);
        let Some(found) = found else {
            return Outcome::Retry(
                format!("Nobody is sharing it right now: none of {asked} sources answered"),
                lookup_delay,
            );
        };
        found
    };
    // The search keeps the transfers until its find is queued: the start it
    // found is then weighed against the ones that already wait.
    let _measuring = measuring;
    let candidate = &candidates[index];
    if find.is_none() || replacing {
        announce(env, catalog, number, candidate, &title, &people, news);
    }
    if preparers.is_empty() || (work.is_some() && !replacing) {
        return Outcome::Done(None);
    }
    let Some(source) = sources::new_source(candidate, &metainfo, file) else {
        return Outcome::Done(None);
    };
    // Paused, or torrents withdrawn, while the torrent was fetched.
    if cancel.is_cancelled() {
        return Outcome::Yield(now_ms(), None);
    }
    let link = CatalogLink {
        id: catalog,
        episode: Some(number),
    };
    let saved = env.store.run_blocking(move |r| {
        let imported = r.add_catalog_torrent(&link, &title, &source)?;
        if replacing {
            // The title plays from the source that answered from now on.
            r.use_source(
                imported.work().id,
                &source.torrent.info_hash,
                source.torrent.file,
            )?;
        }
        Ok(imported)
    });
    match saved {
        Ok(imported) => {
            if replacing {
                log::info!("Replaced a source that could not be prepared");
            }
            let _ = env.events.try_send(Event::Library(imported.work().id));
            if let Err(e) = reconcile(env) {
                log::warn!("Cannot plan background work: {e:#}");
            }
            Outcome::Done(None)
        }
        Err(e) => Outcome::Retry(format!("Cannot save it: {e:#}"), retry_delay),
    }
}

/// How to look for an episode or a film a viewer asked to download.
struct Seek {
    settings: ProfileSettings,
    /// Enough of its season is wanted for a season pack to go first.
    packs: bool,
}

/// Find a source of an episode, or without one of a film, a viewer asked to
/// download: the best confident match that answers. Its downloads start as reconcile settles
/// it, with those of every other wanted episode its torrent holds. How fast
/// it sends is not measured: a download has the time playback has not.
fn find_download(
    env: &Env,
    saved: &SavedCatalog,
    episode: Option<&CatalogEpisode>,
    number: Number,
    seek: &Seek,
    health: &[Health],
    cancel: &Cancel,
) -> Outcome {
    let candidates = search(env, saved, episode, health);
    if cancel.is_cancelled() {
        return Outcome::Yield(now_ms(), None);
    }
    let mut prefs = sources::preferences(&seek.settings);
    prefs.trusted = env.providers.trusted();
    let ranked = rank(
        &candidates,
        &prefs,
        &Capability::default(),
        &sources::want(&saved.title),
    );
    let mut picks: Vec<(usize, i64)> = confident(&ranked)
        .map(|r| match seek.packs && candidates[r.index].pack {
            true => (r.index, r.score + PACK_FIRST),
            false => (r.index, r.score),
        })
        .collect();
    picks.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
    picks.truncate(sources::ASK_MAX);
    if picks.is_empty() {
        let why = match candidates.is_empty() {
            true => "No source is listed",
            false if episode.is_none() => "No listed source is surely this film",
            false => "No listed source is surely this episode",
        };
        return Outcome::Retry(why.into(), lookup_delay);
    }
    let engine = match torrents::engine(&env.config, &env.device) {
        Ok(engine) => Arc::new(engine),
        Err(e) => return Outcome::Retry(e, retry_delay),
    };
    let mut race = sources::Race::start(
        &engine,
        &picks,
        &candidates,
        &saved.title,
        episode,
        &env.http,
        &env.config,
        cancel,
    );
    let found = loop {
        match race.next(cancel) {
            // A listing may not say what its torrent does.
            Ok(Some((index, metainfo, file)))
                if episode.is_none()
                    && candidates[index].filmed(&metainfo.name, &metainfo.files[file].path) => {}
            found => break found,
        }
    };
    drop(race);
    sources::stop(engine);
    let (index, metainfo, file) = match found {
        Err(()) => return Outcome::Yield(now_ms(), None),
        Ok(None) => {
            return Outcome::Retry("None of the listed sources had it".into(), lookup_delay);
        }
        Ok(Some(found)) => found,
    };
    let Some(source) = sources::new_source(&candidates[index], &metainfo, file) else {
        return Outcome::Done(None);
    };
    let link = seasons::link(saved.id, number);
    let title = sources::work_title(&saved.title, episode);
    let added = env
        .store
        .run_blocking(move |r| crate::seasons::save_found(r, &link, &title, &source));
    match added {
        Ok(None) => Outcome::Done(None),
        Ok(Some(work)) => {
            let _ = env.events.try_send(Event::Library(work));
            match reconcile(env) {
                Ok(()) => Outcome::Done(None),
                Err(e) => Outcome::Retry(format!("{e:#}"), retry_delay),
            }
        }
        Err(e) => Outcome::Retry(format!("Cannot save it: {e:#}"), retry_delay),
    }
}

/// Ask every enabled provider for an episode, or the film, except the ones
/// that failed lately, and remember how each answered.
fn search(
    env: &Env,
    saved: &SavedCatalog,
    episode: Option<&CatalogEpisode>,
    health: &[Health],
) -> Vec<Candidate> {
    let now = now_ms();
    let skip: Vec<String> = health
        .iter()
        .filter(|h| h.cooling(now))
        .map(|h| h.provider.clone())
        .collect();
    let request = sources::request(&saved.title, episode);
    let mut candidates = Vec::new();
    let mut healths: Vec<Health> = Vec::new();
    for event in env.providers.search(&request, &skip) {
        let (provider, outcome, answered) = match event {
            SearchEvent::Results {
                provider,
                candidates: found,
                elapsed,
            } => {
                candidates.extend(found);
                let ok = torflix_core::policy::health::Outcome::Ok;
                (provider, ok, Some(elapsed))
            }
            SearchEvent::Failed {
                provider, outcome, ..
            } => (provider, outcome, None),
            SearchEvent::Done => continue,
        };
        let mut record = health
            .iter()
            .find(|h| h.provider == provider)
            .cloned()
            .unwrap_or_else(|| Health::new(&provider));
        record.record(&outcome, now_ms());
        // Play does not wait for an indexer that is always slow.
        if let Some(elapsed) = answered {
            record.answered(elapsed.as_millis() as i64);
        }
        healths.push(record);
    }
    let _ = env.store.run_blocking(move |r| {
        for health in &healths {
            r.save_health(health)?;
        }
        Ok(())
    });
    merge(candidates)
}

/// Record the find and notify each profile that follows the series and
/// wants release notifications, once per profile and episode. Only `news`
/// is announced: an episode that aired long ago and that a profile has
/// merely reached is recorded without a notification.
fn announce(
    env: &Env,
    catalog: i64,
    number: Number,
    candidate: &Candidate,
    title: &str,
    people: &[Follower],
    news: bool,
) {
    let find = Find {
        release: candidate.name.clone(),
        quality: candidate.quality(),
        providers: candidate
            .provenance
            .iter()
            .map(|p| p.provider.clone())
            .collect(),
        info_hash: candidate.info_hash.clone(),
        found_ms: now_ms(),
    };
    let quality = find.quality.clone();
    let key = release_key(catalog, number);
    // Whoever watches the episode before it is not told in the middle of
    // that: the player offers it at the end.
    let watching: Vec<ProfileId> = people
        .iter()
        .filter(|p| p.watching && p.coming.contains(&number))
        .map(|p| p.profile)
        .collect();
    let mut profiles: Vec<ProfileId> = people.iter().map(|p| p.profile).collect();
    profiles.retain(|p| !watching.contains(p));
    let headline = format!("New episode: {title}");
    let body = if quality.is_empty() {
        "A source was found".to_owned()
    } else {
        format!("A source was found · {quality}")
    };
    let (headline_saved, body_saved) = (headline.clone(), body.clone());
    let fresh = env.store.run_blocking(move |r| {
        r.save_find(catalog, number, &find)?;
        let mut fresh = Vec::new();
        if !news {
            return Ok(fresh);
        }
        // Read now: a slow search may end after someone unfollowed.
        for profile in profiles {
            let notify = r.follow_of(profile, catalog)?.is_some_and(|f| f.notify);
            if !notify || !r.profile_settings(profile)?.notify_releases {
                continue;
            }
            if r.notify(profile, &key, "release", &headline_saved, &body_saved)? {
                fresh.push(profile);
            }
        }
        Ok(fresh)
    });
    match fresh {
        Ok(fresh) => {
            for profile in fresh {
                env.notify(profile, &headline, &body);
            }
        }
        Err(e) => log::warn!("Cannot record a found source: {e:#}"),
    }
}
