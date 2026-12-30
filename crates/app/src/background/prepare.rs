//! Preparing an episode: fetching its head, its index at the end and its
//! first minutes, or all of it, into the media cache, then checking what the
//! cache really holds. Readiness counts only pieces that verify, and is
//! checked again whenever the cache may have changed. The episode after the
//! one that plays may be fetched beside it: see `ahead`. What there is no
//! room for any more is taken from the cache here too: see [`tidy`].

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use torflix_core::policy::availability::{bitrate, keeps_up};
use torflix_core::policy::follow::next_episode;
use torflix_core::policy::follow::ready_key;
use torflix_core::policy::jobs::{Job, retry_delay};
use torflix_core::policy::prefetch::{
    Assessment, HEAD_BYTES, NO_DATA, Rank, TOO_SLOW, assess, seconds_of, start_end,
};
use torflix_store::{PlanState, PrefetchPlan, Store, now_ms};
use torflix_torrent::{Cache, Cancel, cached_bytes, free_space, piece_length};

use super::ahead::Playing;
use super::{Env, Event, Outcome};
use crate::{sources, torrents};

/// Tests use short waits. The one that runs against real swarms sets this
/// to wait as the app does.
#[cfg(any(test, feature = "testing"))]
pub static REAL_WAITS: AtomicBool = AtomicBool::new(false);

fn real_waits() -> bool {
    #[cfg(any(test, feature = "testing"))]
    return REAL_WAITS.load(Ordering::Relaxed);
    #[cfg(not(any(test, feature = "testing")))]
    true
}

/// A preparation that brings no data for this long stops, keeping what it
/// has.
fn stall() -> Duration {
    // Longer than a swarm's peer takes to be tried again.
    Duration::from_secs(if real_waits() { 90 } else { 20 })
}
/// A swarm that has sent nothing at all this long after it was asked is
/// given up: one that shares the file answers well within it.
fn silent() -> Duration {
    Duration::from_secs(if real_waits() { 40 } else { 8 })
}
/// A preparation that has run this long gives the transfers to another
/// that waits, and takes them back later with what it has: a large or slow
/// start does not hold up the ones behind it.
fn turn() -> Duration {
    Duration::from_secs(if real_waits() { 120 } else { 4 })
}
/// A swarm that sent some of a start and then nothing for this long gives
/// the transfers to another preparation that waits.
fn idle() -> Duration {
    Duration::from_secs(if real_waits() { 20 } else { 3 })
}
/// A swarm that has sent nothing this long after it was first asked gives
/// the transfers to another start that waits: one that shares the file has
/// usually answered by then, and the others need not wait to find out.
fn first_look() -> Duration {
    Duration::from_secs(if real_waits() { 15 } else { 2 })
}
/// A search that wants to read the starts of sources waits this long for a
/// start that does not play yet to finish its turn, before it takes the
/// transfers from it.
pub(super) fn start_wait() -> Duration {
    Duration::from_secs(if real_waits() { 60 } else { 3 })
}
/// Whether a preparation that has run for `ran`, and whose swarm last sent
/// something `quiet` ago (`None`: it has sent nothing yet), has had its turn
/// once another waits. A swarm that has not answered gives the transfers
/// away after its first look; `looked` says it had that look in an earlier
/// turn, and then it keeps them until it answers or is given up as silent,
/// so it is not asked again and again.
pub(super) fn had_its_turn(ran: Duration, quiet: Option<Duration>, looked: bool) -> bool {
    match quiet {
        Some(quiet) => ran >= turn() || quiet >= idle(),
        None if looked => ran >= turn(),
        None => ran >= first_look(),
    }
}
/// A preparation never runs longer than this at a time. An episode that
/// plays at once by then goes on in another turn.
const BUDGET: Duration = Duration::from_secs(30 * 60);
/// A swarm's rate is judged this long after its first byte: one that sends
/// the start slower than the file plays would not play it either.
fn judge_after() -> Duration {
    Duration::from_secs(if real_waits() { 30 } else { 2 })
}
/// Progress is saved and reported this often.
const REPORT: Duration = Duration::from_secs(1);
/// How long an engine that stopped may take to let go of its cache entry
/// before the cache is tidied without it.
const LET_GO: Duration = Duration::from_secs(2);
/// An episode the disk has no room for waits this long before trying again.
const ROOM_WAIT_MS: i64 = 3_600_000;
/// More than this on disk beyond what is planned of a file is given back.
/// Reading a start fetches up to 32 MiB past its end. Tests use small files.
const SURPLUS: u64 = if cfg!(test) { 8 << 20 } else { 64 << 20 };

/// What a preparation runs beside.
#[derive(Default)]
pub(super) struct Companion {
    /// It is the episode after the one that plays: only it may run now.
    pub next: bool,
    /// What plays from a torrent, whose engine it is read through.
    pub playing: Option<Playing>,
}

fn megabytes(bytes: u64) -> u64 {
    bytes / 1_000_000
}

/// The cache target in bytes.
pub(super) fn target(env: &Env) -> u64 {
    env.config
        .limit
        .unwrap_or(env.device.cache_limit_mib)
        .saturating_mul(1 << 20)
}

/// The free space no preparation may go below, in bytes.
fn floor(env: &Env) -> u64 {
    env.device.free_space_floor_mib.saturating_mul(1 << 20)
}

/// What the disk has for the cache above the free space to keep: what is
/// free, and what the cache holds now. What plays does not count, since it
/// gives nothing back. None when the disk cannot be asked.
pub(super) fn free(env: &Env) -> Option<u64> {
    let folder = env.config.folder();
    let free = free_space(&folder).ok()?.saturating_sub(floor(env));
    let (idle, used) = Cache::usage_at(&folder).ok()?;
    let used = if env.shared.playing() { 0 } else { used };
    Some(free + idle + used)
}

/// What the cache holds of a plan's ranges. While `playing` has the entry
/// open, its engine knows. `read` says that all of it was read through.
fn measure(
    env: &Env,
    plan: &PrefetchPlan,
    metainfo: &[u8],
    playing: Option<&Playing>,
    read: bool,
) -> (u64, Assessment) {
    let entry = env.config.folder().join(&plan.info_hash);
    let piece = piece_length(metainfo).unwrap_or(1);
    let ranges = &plan.plan.ranges;
    let known =
        playing.and_then(|playing| playing.engine.verified(&plan.info_hash, plan.file, ranges));
    let counts = match known {
        Some(counts) => counts,
        None if entry.is_dir() => {
            cached_bytes(&entry, metainfo, plan.file, ranges).unwrap_or_else(|e| {
                log::warn!("Cannot check a prepared episode: {e:#}");
                Vec::new()
            })
        }
        None => Vec::new(),
    };
    let assessment = assess(&plan.plan, &counts, piece, read);
    (counts.iter().sum(), assessment)
}

/// Tell the cache what is prepared and what may go first, for every trim
/// from now on. `done` was watched to its end and is not prepared any more.
pub(super) fn rank(store: &Store, folder: &Path, done: Option<torflix_core::WorkId>) {
    let ranked = store.run_blocking(move |r| {
        let mut ranks: HashMap<String, u8> = HashMap::new();
        for plan in r.plans()? {
            if let Some(rank) = plan.rank.filter(|_| Some(plan.work) != done) {
                let kept = ranks.entry(plan.info_hash).or_default();
                *kept = (*kept).max(rank as u8);
            }
        }
        Ok(ranks)
    });
    let ranked = ranked.and_then(|ranks| Ok(Cache::rank(folder, &ranks)?));
    if let Err(e) = ranked {
        log::warn!("Cannot rank the media cache: {e:#}");
    }
}

/// Bring the cache in line with the plans, and within `limit` bytes. An
/// episode there is no room for any more goes, and so does all but the start
/// of one that was left alone. When the cache is over the limit, more of a
/// file than is planned goes next: until then it stays, since a viewer may be
/// in the middle of it. Then the rest gives way as it is ranked, but for the
/// entry `kept`. Entries in use are left alone and do not count. Nothing else
/// may open one meanwhile.
pub(super) fn tidy(env: &Env, limit: u64, kept: Option<&str>) {
    let folder = env.config.folder();
    if !folder.is_dir() {
        return;
    }
    rank(&env.store, &folder, None);
    let plans = env.store.run_blocking(|r| {
        let mut torrents: HashMap<String, (Vec<u8>, Vec<PrefetchPlan>)> = HashMap::new();
        for plan in r.plans()? {
            match torrents.get_mut(&plan.info_hash) {
                Some((_, plans)) => plans.push(plan),
                None => {
                    let metainfo = r.metainfo(&plan.info_hash)?;
                    torrents.insert(plan.info_hash.clone(), (metainfo, vec![plan]));
                }
            }
        }
        Ok(torrents)
    });
    let plans = match plans {
        Ok(plans) => plans,
        Err(e) => {
            log::warn!("Cannot read what is prepared: {e:#}");
            return;
        }
    };
    let used = |folder: &Path| Cache::idle_at(folder).unwrap_or(0);
    let before = used(&folder);
    for (hash, (metainfo, plans)) in plans {
        let entry = folder.join(&hash);
        if entry.is_dir()
            && !Cache::in_use(&entry)
            && let Err(e) = cut(&entry, &metainfo, &plans, before > limit)
        {
            log::warn!("Cannot give cache space back: {e:#}");
        }
    }
    let cut = used(&folder);
    if cut > limit {
        // What is held is not counted: its room is taken off the limit.
        let hold = kept.and_then(|key| Cache::hold(&folder, key));
        let here = hold.as_ref().map_or(0, |entry| entry.size().unwrap_or(0));
        // Opening it trims it.
        if let Err(e) = Cache::open(&folder, limit.saturating_sub(here)) {
            log::warn!("Cache trim failed: {e}");
        }
    }
    let after = used(&folder);
    if after < before {
        log::info!("The media cache gave back {} MB", megabytes(before - after));
    }
    cleared(env);
}

/// Episodes [`tidy`] took from the cache are not here any more. The ones it
/// cut down still hold all that is planned of them.
fn cleared(env: &Env) {
    let folder = env.config.folder();
    let marked = env.store.run_blocking(move |r| {
        for plan in r.plans()? {
            let entry = folder.join(&plan.info_hash);
            let gone = !entry.is_dir() || (plan.rank.is_none() && !Cache::in_use(&entry));
            if gone && matches!(plan.state, PlanState::Ready | PlanState::Partial) {
                r.set_plan_state(&plan.info_hash, plan.file, PlanState::Stale, 0, 0, None)?;
            }
        }
        Ok(())
    });
    if let Err(e) = marked {
        log::warn!("Cannot check prepared episodes: {e:#}");
    }
}

/// Take from a torrent's cache entry what [`tidy`] says of its `plans`, and
/// when `short` of room the other files of a season pack too.
fn cut(entry: &Path, metainfo: &[u8], plans: &[PrefetchPlan], short: bool) -> anyhow::Result<()> {
    let sizes = torflix_torrent::on_disk(entry, metainfo)?;
    let mut wanted = Vec::new();
    let mut surplus = false;
    for (file, size) in sizes.iter().enumerate().filter(|(_, size)| **size > 0) {
        match plans.iter().find(|plan| plan.file == file) {
            // There is no room for it.
            Some(plan) if plan.rank.is_none() => surplus = true,
            Some(plan) => {
                surplus |= *size > plan.plan.bytes + SURPLUS
                    && (short || plan.rank == Some(Rank::Untouched));
                wanted.push((file, plan.plan.ranges.clone()));
            }
            None if short => surplus = true,
            None => wanted.push((file, vec![(0, u64::MAX)])),
        }
    }
    match (surplus, wanted.is_empty()) {
        (false, _) => {}
        (true, true) => Cache::delete(entry)?,
        (true, false) => torflix_torrent::keep_only_parts(entry, metainfo, &wanted)?,
    }
    Ok(())
}

/// Save what the cache holds of a plan, and announce it once it is ready.
fn settle(env: &Env, plan: &PrefetchPlan, done: u64, assessment: &Assessment, was: PlanState) {
    let (state, seconds) = match assessment {
        Assessment::Ready => (PlanState::Ready, plan.plan.seconds),
        // It plays at once already. The rest of its start follows.
        Assessment::Starts { seconds } => (PlanState::Ready, *seconds),
        Assessment::Partial { seconds } => (PlanState::Partial, *seconds),
        Assessment::Missing => match was {
            PlanState::Ready | PlanState::Partial | PlanState::Stale => (PlanState::Stale, 0),
            other => (other, 0),
        },
    };
    save(env, plan, state, done, seconds);
}

/// Save a plan's state with `seconds` of start, and tell whoever wants to
/// hear that it is ready to play, once.
fn save(env: &Env, plan: &PrefetchPlan, state: PlanState, done: u64, seconds: u32) {
    let (hash, file, work) = (plan.info_hash.clone(), plan.file, plan.work);
    let claimed = plan.clone();
    let watching = env.shared.watching();
    let fresh = env.store.run_blocking(move |r| {
        let mut fresh = Vec::new();
        if !same(r, &claimed)? {
            return Ok(fresh);
        }
        r.set_plan_state(&hash, file, state, done, seconds, None)?;
        if state != PlanState::Ready {
            return Ok(fresh);
        }
        // Whoever wants it now, including a profile that joined meanwhile.
        let owners = r.plan(&hash, file)?.map(|p| p.owners).unwrap_or_default();
        let Some(link) = r.work_link(work)? else {
            return Ok(fresh);
        };
        let (Some(number), Some(title)) = (link.episode, r.work(work)?.map(|w| w.title)) else {
            return Ok(fresh);
        };
        let key = ready_key(link.id, number);
        let upcoming = match watching {
            Some(watching) => watching.upcoming(r, now_ms())?,
            None => None,
        };
        let catalog = r.catalog(link.id)?;
        let episodes = catalog.as_ref().map_or(&[][..], |c| &c.episodes);
        for owner in owners {
            // One that comes after the episode they watch next is no news.
            let watched = r.watched_episodes(owner, link.id)?;
            if next_episode(episodes, &watched) != Some(number) {
                continue;
            }
            // Not in the middle of the episode before it: the player offers
            // it at the end.
            let watches = upcoming
                .as_ref()
                .is_some_and(|next| next.profile == owner && next.link() == link);
            let wants = !watches
                && r.profile_settings(owner)?.notify_ready
                && r.follow_of(owner, link.id)?.is_some_and(|f| f.notify);
            if wants
                && r.notify(
                    owner,
                    &key,
                    "ready",
                    &format!("Ready to play: {title}"),
                    "Its start is saved on this computer.",
                )?
            {
                fresh.push((owner, title.clone()));
            }
        }
        Ok(fresh)
    });
    match fresh {
        Ok(fresh) => {
            for (owner, title) in fresh {
                env.notify(
                    owner,
                    &format!("Ready to play: {title}"),
                    "Its start is saved on this computer.",
                );
            }
        }
        Err(e) => log::warn!("Cannot save a prepared start: {e:#}"),
    }
}

/// Check every prepared start against the cache. A start whose pieces are
/// gone becomes stale, and is prepared again at the next schedule check.
pub fn recheck(env: &Env) {
    let plans = env.store.run_blocking(|r| {
        let mut plans = Vec::new();
        for plan in r.plans()? {
            if matches!(
                plan.state,
                PlanState::Ready | PlanState::Partial | PlanState::Running | PlanState::Stale
            ) {
                let metainfo = r.metainfo(&plan.info_hash)?;
                plans.push((plan, metainfo));
            }
        }
        Ok(plans)
    });
    let plans = match plans {
        Ok(plans) => plans,
        Err(e) => {
            log::warn!("Cannot read prepared starts: {e:#}");
            return;
        }
    };
    for (plan, metainfo) in plans {
        // An engine that has it open only adds to it, and says so itself.
        let entry = env.config.folder().join(&plan.info_hash);
        let open = Cache::in_use(&entry) && !torflix_torrent::is_recorded(&entry);
        // A start still marked as running was interrupted by a quit or a
        // crash. It waits for a run that checks its header too. A run that
        // finished meanwhile keeps what it saved.
        let was = match plan.state {
            PlanState::Running => {
                let (hash, file, done) = (plan.info_hash.clone(), plan.file, plan.done);
                let _ = env.store.run_blocking(move |r| {
                    if r.plan(&hash, file)?
                        .is_some_and(|p| p.state == PlanState::Running)
                    {
                        r.set_plan_state(&hash, file, PlanState::Waiting, done, 0, None)?;
                    }
                    Ok(())
                });
                continue;
            }
            state if open && state != PlanState::Stale => continue,
            state => state,
        };
        let (done, assessment) = measure(env, &plan, &metainfo, None, plan.filled());
        // As it was saved: all of it, or the part that plays at once.
        let kept = match assessment {
            Assessment::Ready => plan.ready_seconds == plan.plan.seconds,
            Assessment::Starts { seconds } => plan.ready_seconds == seconds,
            _ => false,
        };
        if was == PlanState::Ready && kept {
            continue;
        }
        if assessment == Assessment::Missing && was == PlanState::Stale {
            continue;
        }
        if assessment == Assessment::Missing {
            log::info!("A prepared start is gone from the cache");
        }
        settle(env, &plan, done, &assessment, was);
    }
}

/// Fetch a plan's ranges through a background engine and record what the
/// cache holds afterwards.
pub(super) fn prepare(
    env: &Env,
    info_hash: &str,
    file: usize,
    companion: Companion,
    cancel: &Cancel,
) -> Outcome {
    let hash = info_hash.to_owned();
    let loaded = env.store.run_blocking(move |r| {
        let Some(plan) = r.plan(&hash, file)? else {
            return Ok(None);
        };
        // How long the episode runs: as the player measured it, else the
        // catalog's runtime.
        let measured = r
            .sources(plan.work)?
            .into_iter()
            .find(|s| s.info_hash.eq_ignore_ascii_case(&hash) && s.file == file)
            .and_then(|s| s.duration_ms)
            .map(|ms| ms / 1000);
        let runtime = match (measured, r.work_link(plan.work)?) {
            (Some(seconds), _) => Some(seconds),
            (None, Some(link)) => r
                .catalog(link.id)?
                .and_then(|c| c.title.runtime)
                .map(|m| u64::from(m) * 60),
            (None, None) => None,
        };
        Ok(Some((plan, r.metainfo(&hash)?, runtime)))
    });
    let (plan, metainfo, runtime) = match loaded {
        Ok(Some(loaded)) => loaded,
        Ok(None) => return Outcome::Done(None),
        Err(e) => return Outcome::Retry(format!("{e:#}"), retry_delay),
    };
    if plan.owners.is_empty() || plan.rank.is_none() {
        return Outcome::Done(None);
    }
    // A start that plays at once stays ready while the rest of it is
    // fetched.
    let deep = plan.state == PlanState::Ready;
    let set = |state: PlanState, done: u64, error: Option<String>| {
        let (hash, claimed) = (plan.info_hash.clone(), plan.clone());
        let seconds = if state == PlanState::Ready {
            claimed.ready_seconds
        } else {
            0
        };
        let saved = env.store.run_blocking(move |r| {
            if same(r, &claimed)? {
                // What was counted as arrived stays counted while the start
                // waits its turn or runs again: the progress shown never
                // falls back, and one that has some never reads as only
                // queued.
                let kept = r.plan(&hash, file)?.map_or(0, |p| p.done);
                let done = match state {
                    PlanState::Waiting | PlanState::Running if error.is_none() => done.max(kept),
                    _ => done,
                };
                r.set_plan_state(&hash, file, state, done, seconds, error.as_deref())?;
            }
            Ok(())
        });
        if let Err(e) = saved {
            log::warn!("Cannot save a prepared start: {e:#}");
        }
        env.changed();
    };
    // Even an episode already in the cache is read through, so its header is
    // checked before it counts as ready.
    let playing = companion.playing.clone();
    let (done, _) = measure(env, &plan, &metainfo, playing.as_ref(), false);
    if let Err(why) = make_room(env, &plan, &metainfo, plan.plan.bytes.saturating_sub(done)) {
        let state = if deep {
            PlanState::Ready
        } else {
            PlanState::Waiting
        };
        set(state, done, Some(why.clone()));
        return Outcome::Yield(now_ms() + ROOM_WAIT_MS, Some(why));
    }
    // Counted from what its earlier turns reported, when that is more.
    let done = match plan.state {
        PlanState::Waiting | PlanState::Running if plan.error.is_none() => done.max(plan.done),
        _ => done,
    };
    let running = if deep {
        PlanState::Ready
    } else {
        PlanState::Running
    };
    set(running, done, None);
    log::info!(
        "Preparing {} MB of {}",
        megabytes(plan.plan.length()),
        if plan.plan.whole() {
            "an episode, all of it"
        } else {
            "a start"
        }
    );
    let runtime = runtime
        .filter(|s| *s > 0)
        .unwrap_or(sources::EPISODE_SECONDS);
    let (fetched, header_ok) = fetch(
        env, &plan, &metainfo, runtime, done, deep, companion, cancel,
    );
    if !current(env, &plan) {
        // Nobody wants it any more, or it wants other ranges now. A new
        // plan has its own job.
        return Outcome::Yield(now_ms(), None);
    }
    let (done, assessment) = measure(env, &plan, &metainfo, playing.as_ref(), fetched.is_ok());
    drop(playing);
    // Checked now, or when it became ready.
    let header_ok = header_ok || deep;
    // The part that plays at once counts once its header was checked.
    // Whatever stopped the rest, it stays ready.
    let (assessment, plays) = match assessment {
        Assessment::Starts { .. } if header_ok => (assessment, true),
        Assessment::Starts { seconds } => (Assessment::Partial { seconds }, false),
        other => (other, false),
    };
    let fetched = match fetched {
        Err(Stop::Rejected(why)) => {
            // Not the video it claims to be: no amount of retrying helps.
            // The search runs again for another source.
            set(PlanState::Failed, done, Some(why));
            replan(env);
            return finished(env, &plan, Outcome::Done(None));
        }
        Err(Stop::Slow {
            rate_bps,
            needed_bps,
        }) => {
            // Its swarm cannot play it. The search runs again for a source
            // that can; this one is prepared after all if none is found.
            let why = format!(
                "{TOO_SLOW}: its swarm sends {:.1} of the {:.1} Mbit/s it needs",
                rate_bps as f64 / 1e6,
                needed_bps as f64 / 1e6
            );
            log::info!("A start was {}", why.to_lowercase());
            set(PlanState::Failed, done, Some(why.clone()));
            replan(env);
            return finished(env, &plan, Outcome::Retry(why, retry_delay));
        }
        Err(Stop::Turn) => {
            // Another start waits. What arrived stays in the cache, and
            // the rest follows after the other had its turn.
            if assessment == Assessment::Ready && header_ok {
                settle(env, &plan, done, &assessment, PlanState::Running);
                return finished(env, &plan, Outcome::Done(None));
            }
            if plays {
                settle(env, &plan, done, &assessment, PlanState::Running);
            } else {
                set(PlanState::Waiting, done, None);
            }
            // A swarm that has not answered yet is asked again sooner: the
            // rest of its silence is all it still gets.
            let key = Job::Prepare {
                info_hash: plan.info_hash.clone(),
                file: plan.file,
            }
            .key();
            let wait = if plays && !deep {
                // It plays at once from now: the rest follows as soon as
                // no start that does not play yet waits.
                Duration::ZERO
            } else if env.shared.silent_for(&key).is_zero() {
                turn() / 2
            } else {
                first_look()
            };
            let again = now_ms() + wait.as_millis() as i64;
            return finished(env, &plan, Outcome::Yield(again, None));
        }
        Err(Stop::Failed(e)) => Err(e),
        Ok(()) => Ok(()),
    };
    // Cached bytes alone never make it ready: a run must have read and
    // checked the header.
    if assessment == Assessment::Ready && !header_ok {
        set(PlanState::Waiting, done, None);
        let outcome = match fetched {
            Err(_) if cancel.is_cancelled() => Outcome::Yield(now_ms(), None),
            Err(e) => Outcome::Retry(e, retry_delay),
            Ok(()) => Outcome::Retry("Its header was not read".into(), retry_delay),
        };
        return finished(env, &plan, outcome);
    }
    let outcome = match fetched {
        // A start given up as silent before anything took the transfers
        // stays given up.
        Err(e) if cancel.is_cancelled() && !e.starts_with(NO_DATA) => {
            // Playback, a pause or quitting took over. What arrived stays
            // in the cache, and the rest follows later.
            if assessment == Assessment::Ready {
                settle(env, &plan, done, &assessment, PlanState::Running);
                return finished(env, &plan, Outcome::Done(None));
            }
            if plays {
                settle(env, &plan, done, &assessment, PlanState::Running);
            } else {
                set(PlanState::Waiting, done, None);
            }
            Outcome::Yield(now_ms(), None)
        }
        Err(e) if assessment == Assessment::Missing => {
            set(PlanState::Failed, done, Some(e.clone()));
            Outcome::Retry(e, retry_delay)
        }
        _ => {
            settle(env, &plan, done, &assessment, PlanState::Running);
            match assessment {
                Assessment::Ready => Outcome::Done(None),
                Assessment::Starts { .. } | Assessment::Partial { .. } => {
                    Outcome::Retry("Only part of the start arrived".into(), retry_delay)
                }
                Assessment::Missing => {
                    set(
                        PlanState::Failed,
                        done,
                        Some("Its data did not verify".into()),
                    );
                    Outcome::Retry("Its data did not verify".into(), retry_delay)
                }
            }
        }
    };
    finished(env, &plan, outcome)
}

/// Make room for `missing` more bytes of `plan`: the cache never holds more
/// than its target for something that does not play yet. Says why when the
/// disk has no room for them.
fn make_room(env: &Env, plan: &PrefetchPlan, metainfo: &[u8], missing: u64) -> Result<(), String> {
    let folder = env.config.folder();
    let entry = folder.join(&plan.info_hash);
    let limit = target(env).min(free(env).unwrap_or(u64::MAX));
    let limit = limit.saturating_sub(missing);
    // What is here of it stays, and counts. Of a season pack that plays only
    // its own file does: what plays may exceed the target. One that is kept
    // for a moment after it played counts whole.
    if Cache::in_use(&entry) {
        let sizes = torflix_torrent::on_disk(&entry, metainfo).unwrap_or_default();
        let here = match env.shared.playing() {
            true => sizes.get(plan.file).copied().unwrap_or(0),
            false => sizes.iter().sum(),
        };
        tidy(env, limit.saturating_sub(here), None);
    } else {
        tidy(env, limit, Some(&plan.info_hash));
    }
    match free_space(&folder) {
        Ok(free) if free < floor(env) + missing => Err(low(free)),
        _ => Ok(()),
    }
}

/// Why an episode waits that the disk has no room for.
fn low(free: u64) -> String {
    format!(
        "Waiting for disk space: only {:.1} GB is free on the cache drive",
        free as f64 / 1e9
    )
}

/// Plan again after a start failed, so a search for another source is
/// queued when the failed one should give way.
fn replan(env: &Env) {
    if let Err(e) = super::follow::reconcile(env) {
        log::warn!("Cannot plan background work: {e:#}");
    }
}

/// A job whose plan was replaced while it ran gives the job back rather
/// than ending it, so the new plan keeps its turn.
fn finished(env: &Env, plan: &PrefetchPlan, outcome: Outcome) -> Outcome {
    match outcome {
        Outcome::Done(_) if !current(env, plan) => Outcome::Yield(now_ms(), None),
        outcome => outcome,
    }
}

/// Whether the stored plan is still the one a worker claimed: the same
/// ranges for the same minutes.
fn same(r: &torflix_store::Repo, claimed: &PrefetchPlan) -> anyhow::Result<bool> {
    Ok(r.plan(&claimed.info_hash, claimed.file)?
        .is_some_and(|p| p.plan == claimed.plan))
}

/// Whether `plan` is still wanted as it was claimed.
fn current(env: &Env, plan: &PrefetchPlan) -> bool {
    let claimed = plan.clone();
    env.store
        .run_blocking(move |r| same(r, &claimed))
        .unwrap_or(true)
}

/// Why a fetch stopped early.
enum Stop {
    Failed(String),
    /// The file is not the container its name promises.
    Rejected(String),
    /// The swarm sends it slower than it plays.
    Slow {
        rate_bps: u64,
        needed_bps: u64,
    },
    /// It had its turn, and another preparation waits.
    Turn,
}

/// Keeps what arrives within a rate, over the time it has taken.
struct Pace {
    bytes_per_second: u32,
    /// When it began, and what was here of the file by then.
    since: Instant,
    before: u64,
}

impl Pace {
    /// Whether more has come by now than the rate allows, with `here` bytes
    /// of the file on disk.
    fn ahead(&self, here: u64) -> bool {
        let allowed = self.since.elapsed().as_secs_f64() * f64::from(self.bytes_per_second);
        here.saturating_sub(self.before) as f64 > allowed
    }
}

/// Read a plan's ranges through an engine: first the part that makes it
/// play at once (its first minute and the end of the file), then the rest,
/// limited to the background rate. Once it plays at once it
/// is saved as ready, and gives the transfers to any other start that does
/// not play yet. `already` bytes were in the cache before, and `deep` says
/// the start played at once before.
/// Stops at the end, on cancellation, when nobody wants the plan any more,
/// after [`stall`] without data, at [`BUDGET`], when the disk fills up, after its [`turn`] when
/// another preparation waits, or once the swarm proves too slow to play a
/// file that runs `runtime` seconds.
/// Also says whether the header was read and checked.
///
/// Beside an episode that plays from a torrent (`companion`) it is read
/// through that one's engine, all of it at the background rate: nothing may
/// take the line from what plays. Its swarm is not judged by its rate there,
/// which says as much of the line they share as of the swarm.
#[allow(clippy::too_many_arguments)]
fn fetch(
    env: &Env,
    plan: &PrefetchPlan,
    metainfo: &[u8],
    runtime: u64,
    already: u64,
    deep: bool,
    companion: Companion,
    cancel: &Cancel,
) -> (Result<(), Stop>, bool) {
    let Companion { next, playing } = companion;
    let shares = playing.is_some();
    // The part that makes it play at once is fetched as Play would fetch
    // it, so its swarm is judged against the file and not against a limit.
    // The background rate holds for the rest of the start, in a turn of its
    // own.
    let mut device = env.device.clone();
    let background = device.background_bps();
    if let Some(bps) = background.filter(|_| deep) {
        device.download_limit_mbps = (bps / 125_000).max(1);
    }
    let limited_later = !deep && background.is_some() && !shares;
    // A search that wants to read sources waits for this start from here
    // on, also while its torrent is still being joined.
    env.shared.starting.store(!deep, Ordering::Release);
    let limit = env.config.limit.unwrap_or(env.device.cache_limit_mib);
    // The engine it is read through, and what puts its torrent to rest when
    // something else plays from that engine.
    let opened = match playing {
        Some(Playing { engine, cache }) => engine
            .open_beside(
                metainfo,
                plan.file,
                env.config.peers.clone(),
                &cache,
                background.and_then(NonZeroU32::new),
                cancel,
            )
            .map_err(torrents::describe)
            .map(|(stream, beside)| (stream, engine, Some(beside))),
        None => torrents::open_stream(metainfo, plan.file, &env.config, &device, limit, cancel)
            .map(|s| (s.stream, Arc::new(s.engine), None)),
    };
    let (stream, engine, beside) = match opened {
        Ok(opened) => opened,
        Err(e) => {
            env.shared.starting.store(false, Ordering::Release);
            return (Err(Stop::Failed(e)), false);
        }
    };
    let name = stream.name.clone();
    let interrupt = stream.interrupt();
    let transfer = stream.transfer();
    let web = transfer(false).host.is_some();
    // The bitrate the file plays at, which its swarm must keep up with
    // here, unless this source was already judged: then it is prepared as
    // it comes. Under a download limit below that bitrate no swarm can
    // keep up, but one that plays the file fills the limit: at least half
    // of the limit is asked then.
    let limit = device.download_bps().map(|limit| u64::from(limit) * 8);
    let needed = bitrate(stream.size, runtime).filter(|_| {
        !shares
            && !plan
                .error
                .as_deref()
                .is_some_and(|e| e.starts_with(TOO_SLOW))
    });
    let passes = move |rate: u64| match (needed, limit) {
        (Some(plays), Some(limit)) if limit <= plays => rate >= limit / 2,
        (Some(plays), _) => keeps_up(rate, plays),
        (None, _) => true,
    };
    let total = plan.plan.length();
    let read = Arc::new(AtomicU64::new(0));
    let finished = Arc::new(AtomicBool::new(false));
    // How long it went without data before it was stopped, in seconds.
    let stalled = Arc::new(AtomicU64::new(0));
    let slow = Arc::new(AtomicU64::new(0));
    // The free space the disk was down to when it was stopped for that.
    let full = Arc::new(AtomicU64::new(u64::MAX));
    let turned = Arc::new(AtomicBool::new(false));
    // Whether the start plays at once, from an earlier run or from now on.
    let plays = Arc::new(AtomicBool::new(deep));
    let job = Job::Prepare {
        info_hash: plan.info_hash.clone(),
        file: plan.file,
    };
    // How long its swarm stayed silent in earlier turns: that much less is
    // left before it is given up.
    let key = job.key();
    let silent_before = env.shared.silent_for(&key);
    let looked = !silent_before.is_zero();
    // What its swarm has sent in this turn.
    let sent = Arc::new(AtomicU64::new(0));
    // The file's bytes that are here.
    let here = Arc::new(AtomicU64::new(transfer(false).verified));
    // Reading waits for the background rate, not for the swarm.
    let pacing = Arc::new(AtomicBool::new(false));
    // Another preparation is due: any, or only one that does not play yet.
    // None of them may run while something plays.
    let waits = {
        let (env, job) = (env.clone(), job.clone());
        move |starting: bool| {
            let (job, now) = (job.clone(), now_ms());
            !next
                && env
                    .store
                    .run_blocking(move |r| r.preparation_waits(&job, now, starting))
                    .unwrap_or(false)
        }
    };
    let watchdog = {
        let (read, finished, stalled, slow, turned, plays, cancel, waits, sent, here, pacing, full) = (
            read.clone(),
            finished.clone(),
            stalled.clone(),
            slow.clone(),
            turned.clone(),
            plays.clone(),
            cancel.clone(),
            waits.clone(),
            sent.clone(),
            here.clone(),
            pacing.clone(),
            full.clone(),
        );
        let (env, claimed) = (env.clone(), plan.clone());
        let folder = env.config.folder();
        std::thread::spawn(move || {
            let started = Instant::now();
            let (mut last, mut since, mut checked) = (0, Instant::now(), Instant::now());
            // When the swarm's first byte arrived, and the count then.
            let mut first: Option<(Instant, u64)> = None;
            // What the swarm has sent, and when it last sent something.
            let (mut got, mut got_at) = (0, Instant::now());
            while !finished.load(Ordering::Acquire) {
                let now = read.load(Ordering::Relaxed);
                if now != last || pacing.load(Ordering::Acquire) {
                    (last, since) = (now, Instant::now());
                }
                let moved = transfer(false);
                let received = moved.received;
                here.store(moved.verified, Ordering::Release);
                if received != got {
                    (got, got_at) = (received, Instant::now());
                }
                sent.store(received, Ordering::Release);
                // A search that wants to read sources lets a start that
                // does not play yet finish its turn.
                env.shared
                    .starting
                    .store(!plays.load(Ordering::Acquire), Ordering::Release);
                match first {
                    None if received > 0 => first = Some((Instant::now(), received)),
                    Some((at, base)) if needed.is_some() && at.elapsed() >= judge_after() => {
                        let rate = (received.saturating_sub(base) as f64 * 8.
                            / at.elapsed().as_secs_f64()) as u64;
                        // A start that plays at once was judged on the
                        // way there and stays ready whatever its swarm
                        // does later. And with less left than the file
                        // plays in that time, little is asked of the
                        // swarm: its rate says nothing then.
                        let left = total.saturating_sub(now);
                        let asked = !plays.load(Ordering::Acquire)
                            && needed
                                .is_some_and(|plays| left > plays / 8 * judge_after().as_secs());
                        if asked && !passes(rate) {
                            slow.store(rate.max(1), Ordering::Release);
                            interrupt();
                            return;
                        }
                        // Asked again: a swarm that fades is seen to as well.
                        first = Some((Instant::now(), received));
                    }
                    _ => {}
                }
                // A swarm that never answered is given up sooner than one
                // that paused, counting its earlier turns.
                let patience = if received == 0 {
                    silent().saturating_sub(silent_before).max(first_look())
                } else {
                    stall()
                };
                // Stops within a second, even mid-read, once nobody wants
                // it as claimed, or once it should give the transfers away.
                let (mut wanted, mut waited_for) = (true, false);
                if checked.elapsed() >= REPORT {
                    checked = Instant::now();
                    if let Ok(free) = free_space(&folder)
                        && free < floor(&env)
                    {
                        full.store(free, Ordering::Release);
                        interrupt();
                        return;
                    }
                    wanted = current(&env, &claimed);
                    let quiet = (received > 0).then(|| got_at.elapsed());
                    let turn = had_its_turn(started.elapsed(), quiet, looked);
                    waited_for = wanted
                        && if plays.load(Ordering::Acquire) {
                            // The rest of a start gives way at once to one
                            // that does not play yet, and takes turns with
                            // the others.
                            waits(true) || (turn && waits(false))
                        } else {
                            // One that does not play yet gives way only to
                            // another that does not either.
                            turn && waits(true)
                        };
                }
                // One that plays already goes on in another turn, however
                // long all of it takes.
                waited_for |= wanted
                    && plays.load(Ordering::Acquire)
                    && started.elapsed() >= BUDGET
                    && since.elapsed() < patience;
                if waited_for && !cancel.is_cancelled() {
                    turned.store(true, Ordering::Release);
                    interrupt();
                    return;
                }
                if !wanted
                    || cancel.is_cancelled()
                    || since.elapsed() >= patience
                    || started.elapsed() >= BUDGET
                {
                    if wanted && !cancel.is_cancelled() {
                        stalled.store(since.elapsed().as_secs().max(1), Ordering::Release);
                    }
                    interrupt();
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    // How far the file is here without a gap, from `at` on.
    let piece = piece_length(metainfo).unwrap_or(1);
    let held = |mut at: u64, end: u64| {
        while at < end {
            let to = (at + piece).min(end);
            match engine.verified(&plan.info_hash, plan.file, &[(at, to)]) {
                Some(here) if here[0] == to - at => at = to,
                _ => break,
            }
        }
        at
    };
    let mut reader = stream.into_reader();
    let mut buffer = vec![0; 256 << 10];
    let mut head = Vec::new();
    let mut checked = false;
    let started = Instant::now();
    let mut reported = Instant::now();
    // The first minute, then the end of the file, then the rest of the
    // start: after the first two it plays at once.
    let (begin, end) = plan.plan.ranges[0];
    let minute = start_end(&plan.plan);
    let mut order = vec![(begin, minute)];
    order.extend(plan.plan.ranges.iter().skip(1).copied());
    let header = begin + HEAD_BYTES;
    if next && header < minute {
        // It is played in minutes, whatever has come by then: what a player
        // reads before its first picture goes before the rest of the minute.
        order[0].1 = header;
        order.push((header, minute));
    }
    let needed_to_play = order.len();
    if minute < end {
        order.push((minute, end));
    }
    // A torrent that plays has no limit of its own for this file, and
    // neither has a web seed: reading on waits until what has come fits the
    // background rate. What a player reads first is not held up by the
    // pieces that came ahead of it, but counts.
    let pace = background
        .filter(|_| shares || (deep && web))
        .map(|bytes_per_second| Pace {
            bytes_per_second,
            since: Instant::now(),
            before: here.load(Ordering::Acquire),
        });
    // Bytes of the start range read so far, for the seconds it holds.
    let mut of_start = 0;
    let result = (|| {
        let failed = |e: std::io::Error| Stop::Failed(e.to_string());
        for (part, &(start, end)) in order.iter().enumerate() {
            if part == needed_to_play && checked && !plays.swap(true, Ordering::AcqRel) {
                // It plays at once from here on: said now, not when the
                // rest of the start is in.
                let done = read.load(Ordering::Relaxed).max(already);
                let seconds = seconds_of(&plan.plan, of_start);
                save(env, plan, PlanState::Ready, done, seconds);
                env.changed();
                if limited_later || waits(true) {
                    turned.store(true, Ordering::Release);
                    return Err(Stop::Turn);
                }
            }
            let in_start = start < plan.plan.ranges[0].1;
            let mut at = start;
            // What an earlier turn left of the rest is not read again.
            if part >= needed_to_play {
                at = held(start, end);
                of_start += at - start;
                read.fetch_add(at - start, Ordering::Relaxed);
            }
            reader.seek(SeekFrom::Start(at)).map_err(failed)?;
            while at < end {
                if let Some(pace) = pace.as_ref().filter(|_| in_start && start >= header) {
                    pacing.store(true, Ordering::Release);
                    // Over once the watchdog has given the reading up.
                    while pace.ahead(here.load(Ordering::Acquire)) && !watchdog.is_finished() {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    pacing.store(false, Ordering::Release);
                }
                let want = ((end - at) as usize).min(buffer.len());
                let n = reader.read(&mut buffer[..want]).map_err(failed)?;
                if n == 0 {
                    break;
                }
                if start == 0 && head.len() < 4096 {
                    head.extend_from_slice(&buffer[..n.min(4096 - head.len())]);
                    if head.len() >= 8 {
                        sources::container_ok(&name, &head).map_err(Stop::Rejected)?;
                        checked = true;
                    }
                }
                at += n as u64;
                if in_start {
                    of_start += n as u64;
                }
                let read = read.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
                if reported.elapsed() >= REPORT {
                    reported = Instant::now();
                    let seconds = started.elapsed().as_secs_f64().max(0.001);
                    // What the cache held before is read through again
                    // first: the count shown never falls back below it.
                    let done = read.max(already);
                    let _ = env.events.try_send(Event::Progress {
                        info_hash: plan.info_hash.clone(),
                        file: plan.file,
                        done,
                        total,
                        rate_bps: (sent.load(Ordering::Relaxed) as f64 * 8. / seconds) as u64,
                    });
                    let (state, ready) = if plays.load(Ordering::Acquire) {
                        let ready = seconds_of(&plan.plan, of_start).max(plan.ready_seconds);
                        (
                            PlanState::Ready,
                            ready.max(seconds_of(&plan.plan, minute - begin)),
                        )
                    } else {
                        (PlanState::Running, 0)
                    };
                    let claimed = plan.clone();
                    let _ = env.store.run(move |r| {
                        if same(r, &claimed)? {
                            r.set_plan_state(
                                &claimed.info_hash,
                                claimed.file,
                                state,
                                done,
                                ready,
                                None,
                            )?;
                        }
                        Ok(())
                    });
                }
            }
        }
        // A file shorter than a header is checked as it is.
        let head_end = plan.plan.ranges.first().map_or(0, |r| r.1);
        if !checked && head_end < 8 && head.len() as u64 == head_end {
            sources::container_ok(&name, &head).map_err(Stop::Rejected)?;
            checked = true;
        }
        Ok(())
    })();
    finished.store(true, Ordering::Release);
    let _ = watchdog.join();
    env.shared.starting.store(false, Ordering::Release);
    // A swarm that was asked, has not answered and was not given up is
    // remembered: its next turn takes up where this one stopped.
    let unanswered = matches!(result, Err(Stop::Failed(_)))
        && sent.load(Ordering::Acquire) == 0
        && stalled.load(Ordering::Acquire) == 0;
    env.shared
        .set_silent(&key, unanswered.then(|| silent_before + started.elapsed()));
    // Stop the transfer. Its room was made before it began, and what its
    // reading ahead brought beyond that is given back.
    drop(reader);
    drop(beside);
    drop(engine);
    if !shares {
        // The engine lets go of the entry a moment later. Whoever takes the
        // transfers does not wait for that.
        let entry = env.config.folder().join(&plan.info_hash);
        let until = Instant::now() + LET_GO;
        while Cache::in_use(&entry) && !cancel.is_cancelled() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        tidy(env, target(env), None);
    }
    // A swarm that never answered is told by all the time it was asked,
    // over its turns.
    let quiet = match (
        stalled.load(Ordering::Acquire),
        sent.load(Ordering::Acquire),
    ) {
        (0, _) => 0,
        (quiet, 0) => quiet + silent_before.as_secs(),
        (quiet, _) => quiet,
    };
    let result = match (result, slow.load(Ordering::Acquire), needed) {
        (Err(Stop::Failed(_)), ..) if full.load(Ordering::Acquire) != u64::MAX => {
            Err(Stop::Failed(low(full.load(Ordering::Acquire))))
        }
        (Err(Stop::Failed(_)), ..) if turned.load(Ordering::Acquire) => Err(Stop::Turn),
        (Err(Stop::Failed(_)), rate_bps, Some(needed_bps)) if rate_bps > 0 => Err(Stop::Slow {
            rate_bps,
            needed_bps,
        }),
        (Err(Stop::Failed(_)), ..) if quiet > 0 => Err(Stop::Failed(format!(
            "{NO_DATA} {quiet} s: nobody seems to be sharing it now"
        ))),
        (other, ..) => other,
    };
    (result, checked)
}
