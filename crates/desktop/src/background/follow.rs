//! Following: planning what background work the follows need, refreshing
//! schedules, checking feeds and searching for aired episodes.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use torflix_core::catalog::CatalogEpisode;
use torflix_core::policy::follow::{
    FEED_EVERY_MS, Number, available_from, find, latest_aired, lookup_delay, next_episode,
    release_key, schedule_delay,
};
use torflix_core::policy::health::Health;
use torflix_core::policy::jobs::{Job, retry_delay};
use torflix_core::policy::names::contains_title;
use torflix_core::policy::prefetch;
use torflix_core::policy::release::{Capability, Tier, automatic, merge, rank};
use torflix_core::{ProfileId, WorkKind};
use torflix_providers::search::Event as SearchEvent;
use torflix_store::{CatalogLink, Find, Follow, PlanState, Repo, SavedCatalog, now_ms};
use torflix_torrent::Cancel;

use super::{Env, Event, Outcome};
use crate::sources;

/// Confident sources one search tries, best first, until one's torrent
/// arrives and holds the episode. Each may take a minute to fetch.
const LOOKUP_TRIES: usize = 3;

/// Who follows a series and what each one is at.
struct Follower {
    follow: Follow,
    next: Option<Number>,
    /// Preparation is on for this series.
    prepare: bool,
    minutes: u8,
    last_played: Option<i64>,
}

fn followers(r: &Repo, catalog: &SavedCatalog, follows: &[Follow]) -> Result<Vec<Follower>> {
    let mut list = Vec::new();
    for follow in follows.iter().filter(|f| f.catalog == catalog.id) {
        let settings = r.profile_settings(follow.profile)?;
        let watched = r.watched_episodes(follow.profile, catalog.id)?;
        list.push(Follower {
            next: next_episode(&catalog.episodes, &watched),
            prepare: follow.prepare.unwrap_or(settings.prepare),
            minutes: settings.prepare_minutes,
            last_played: r.last_played(follow.profile, catalog.id)?,
            follow: follow.clone(),
        });
    }
    Ok(list)
}

fn aired(episode: &CatalogEpisode, now: i64) -> bool {
    available_from(episode).is_some_and(|at| at <= now)
}

/// A prepared start wanted by some profiles.
struct Wanted {
    work: torflix_core::WorkId,
    size: u64,
    runtime: Option<u64>,
    minutes: u8,
    owners: BTreeSet<ProfileId>,
    priority: i64,
}

/// Bring the queue and the prepared starts in line with the follows: a
/// schedule check per followed series, a search for each next or newly
/// aired episode without a source, a feed check per feed, and a prepared
/// start per release file that a preparing profile watches next, shared by
/// every profile that wants the same bytes. Work nobody needs any more is
/// dropped, and a preparation in progress for it stops.
pub fn reconcile(env: &Env) -> Result<()> {
    let feeds = env.providers.feeds();
    let allowed = env.transfers_allowed();
    let now = now_ms();
    env.store
        .run_blocking(move |r| {
            let follows = r.all_follows()?;
            let mut catalogs: Vec<i64> = follows.iter().map(|f| f.catalog).collect();
            catalogs.sort();
            catalogs.dedup();
            let mut keep: BTreeSet<String> = BTreeSet::new();
            let mut wanted: BTreeMap<(String, usize), Wanted> = BTreeMap::new();
            for &id in &catalogs {
                let Some(catalog) = r.catalog(id)? else {
                    continue;
                };
                let schedule = Job::Schedule(id);
                let due = catalog.refreshed_ms + schedule_delay(&catalog.episodes, now);
                r.ensure_job(&schedule, due, 0)?;
                keep.insert(schedule.key());
                let people = followers(r, &catalog, &follows)?;
                let finds = r.finds(id)?;
                let mut episodes: BTreeMap<Number, Vec<&Follower>> = BTreeMap::new();
                for person in &people {
                    if let Some(next) = person.next {
                        episodes.entry(next).or_default().push(person);
                    }
                }
                if let Some(latest) = latest_aired(&catalog.episodes, now) {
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
                    let work = r.work_for(&link)?;
                    let preparers: Vec<&&Follower> =
                        next_for.iter().filter(|p| p.prepare).collect();
                    let found = finds.contains_key(&number);
                    // Search until a source is found, and until a preparing
                    // profile has a library title to prepare. Before it airs,
                    // the search waits for the air time.
                    let search = !found || (!preparers.is_empty() && work.is_none() && allowed);
                    if search && let Some(at) = available_from(episode) {
                        let job = Job::Lookup {
                            catalog: id,
                            season: number.0,
                            number: number.1,
                        };
                        r.ensure_job(&job, at, 0)?;
                        keep.insert(job.key());
                    }
                    let Some(work) = work else {
                        continue;
                    };
                    if preparers.is_empty() || !aired(episode, now) {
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
                    let runtime = r
                        .sources(work.id)?
                        .into_iter()
                        .find(|s| s.current)
                        .and_then(|s| s.duration_ms)
                        .map(|ms| ms / 1000)
                        .or(catalog.title.runtime.map(|m| u64::from(m) * 60));
                    let entry =
                        wanted
                            .entry((info_hash.clone(), *file))
                            .or_insert_with(|| Wanted {
                                work: work.id,
                                size: *size,
                                runtime,
                                minutes: 0,
                                owners: BTreeSet::new(),
                                priority: 0,
                            });
                    for person in preparers {
                        entry.owners.insert(person.follow.profile);
                        entry.minutes = entry.minutes.max(person.minutes);
                        // The series watched most recently goes first, then
                        // the newest release.
                        let recent = person
                            .last_played
                            .or(available_from(episode))
                            .unwrap_or_default();
                        entry.priority = entry.priority.max(recent / 1000);
                    }
                }
            }
            let mut planned: BTreeSet<(String, usize)> = BTreeSet::new();
            for ((info_hash, file), want) in wanted {
                let piece = torflix_torrent::piece_length(&r.metainfo(&info_hash)?)?;
                let plan =
                    prefetch::plan(want.size, want.runtime, piece, u32::from(want.minutes) * 60);
                let owners: Vec<ProfileId> = want.owners.into_iter().collect();
                r.save_plan(want.work, &info_hash, file, &plan, &owners)?;
                let saved = r.plan(&info_hash, file)?.expect("saved above");
                let job = Job::Prepare {
                    info_hash: info_hash.clone(),
                    file,
                };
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
                    // A failed one retries on its own schedule.
                    PlanState::Failed | PlanState::Ready => {}
                }
                // A ready or failed start keeps a retry it already has.
                let settled = matches!(saved.state, PlanState::Ready | PlanState::Failed);
                if !settled || r.queued_job(&job)?.is_some() {
                    keep.insert(job.key());
                }
                planned.insert((info_hash, file));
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
            if !catalogs.is_empty() {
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
            Ok(dropped)
        })
        .map(|dropped| {
            if !dropped.is_empty() {
                log::info!("Stopped preparing {} starts nobody needs", dropped.len());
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

/// Refresh a followed series from its catalog providers.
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
    let next = now_ms() + schedule_delay(&episodes, now_ms());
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

/// Search the enabled providers for an aired episode. A confident match is
/// recorded and announced once per interested profile, however many
/// providers list it. When a profile prepares the episode, its torrent is
/// fetched and saved as the episode's library title.
pub(super) fn lookup(env: &Env, catalog: i64, number: Number, cancel: &Cancel) -> Outcome {
    let state = env.store.run_blocking(move |r| {
        let Some(saved) = r.catalog(catalog)? else {
            return Ok(None);
        };
        let follows = r.all_follows()?;
        let people = followers(r, &saved, &follows)?;
        let link = CatalogLink {
            id: catalog,
            episode: Some(number),
        };
        let work = r.work_for(&link)?;
        let find = r.finds(catalog)?.remove(&number);
        let health = r.health()?;
        let mut settings = HashMap::new();
        for person in &people {
            settings.insert(
                person.follow.profile,
                r.profile_settings(person.follow.profile)?,
            );
        }
        Ok(Some((saved, people, work, find, health, settings)))
    });
    let (saved, people, work, find, health, settings) = match state {
        Ok(Some(state)) => state,
        Ok(None) => return Outcome::Done(None),
        Err(e) => return Outcome::Retry(format!("{e:#}"), retry_delay),
    };
    let now = now_ms();
    let Some(episode) = torflix_core::policy::follow::find(&saved.episodes, number).cloned() else {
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
    let preparers: Vec<&Follower> = people
        .iter()
        .filter(|p| p.prepare && p.next == Some(number))
        .collect();
    if find.is_some() && (preparers.is_empty() || work.is_some()) {
        return Outcome::Done(None);
    }
    let skip: Vec<String> = health
        .iter()
        .filter(|h| h.cooling(now))
        .map(|h| h.provider.clone())
        .collect();
    let request = sources::request(&saved.title, Some(&episode));
    let mut candidates = Vec::new();
    let mut healths: Vec<Health> = Vec::new();
    for event in env.providers.search(&request, &skip) {
        let (provider, outcome) = match event {
            SearchEvent::Results {
                provider,
                candidates: found,
                ..
            } => {
                candidates.extend(found);
                (provider, torflix_core::policy::health::Outcome::Ok)
            }
            SearchEvent::Failed {
                provider, outcome, ..
            } => (provider, outcome),
            SearchEvent::Done => continue,
        };
        let mut record = health
            .iter()
            .find(|h| h.provider == provider)
            .cloned()
            .unwrap_or_else(|| Health::new(&provider));
        record.record(&outcome, now_ms());
        healths.push(record);
    }
    let _ = env.store.run_blocking(move |r| {
        for health in &healths {
            r.save_health(health)?;
        }
        Ok(())
    });
    if cancel.is_cancelled() {
        return Outcome::Yield(now_ms(), None);
    }
    let candidates = merge(candidates);
    // The profile that prepares, or else followed, first chooses.
    let lead = preparers
        .first()
        .copied()
        .or(people.first())
        .map(|p| p.follow.profile)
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
        } else {
            "No confident source yet"
        };
        return Outcome::Retry(why.into(), lookup_delay);
    };
    let title = sources::work_title(&saved.title, Some(&episode));
    if find.is_none() {
        announce(
            env,
            catalog,
            number,
            &candidates[best.index],
            &title,
            &people,
        );
    }
    if preparers.is_empty() || work.is_some() {
        return Outcome::Done(None);
    }
    if !env.transfers_allowed() {
        // Fetched once transfers are allowed. Reconcile queues it again.
        return Outcome::Done(None);
    }
    // The confident sources in their order, so a torrent nobody seeds any
    // more does not hold the episode back: the next one is tried.
    let confident = ranked
        .iter()
        .filter(|r| r.tier == Tier::Recommended)
        .take(LOOKUP_TRIES);
    let mut failures = Vec::new();
    let mut found = None;
    for ranked in confident {
        let candidate = &candidates[ranked.index];
        let metainfo =
            match sources::resolve(candidate, &env.http, &env.config, &env.device, cancel) {
                Ok(metainfo) => metainfo,
                Err(_) if cancel.is_cancelled() => return Outcome::Yield(now_ms(), None),
                Err(e) => {
                    failures.push(format!("Cannot fetch its torrent: {e}"));
                    continue;
                }
            };
        match sources::video_for(candidate, &metainfo.files, &saved.title, Some(&episode)) {
            Ok(Some(file)) => {
                found = sources::new_source(candidate, &metainfo, file);
                break;
            }
            // Never prepared on a guess.
            Ok(None) => failures.push(
                "Its torrent holds several videos. Choose the file under Find sources.".into(),
            ),
            Err(why) => failures.push(why),
        }
    }
    let Some(source) = found else {
        return match failures.into_iter().next() {
            Some(first) => Outcome::Retry(first, retry_delay),
            None => Outcome::Done(None),
        };
    };
    // Paused, or torrents withdrawn, while the torrent was fetched.
    if cancel.is_cancelled() {
        return Outcome::Yield(now_ms(), None);
    }
    let link = CatalogLink {
        id: catalog,
        episode: Some(number),
    };
    let saved = env
        .store
        .run_blocking(move |r| r.add_catalog_torrent(&link, &title, &source));
    match saved {
        Ok(imported) => {
            let _ = env.events.try_send(Event::Library(imported.work().id));
            if let Err(e) = reconcile(env) {
                log::warn!("Cannot plan background work: {e:#}");
            }
            Outcome::Done(None)
        }
        Err(e) => Outcome::Retry(format!("Cannot save it: {e:#}"), retry_delay),
    }
}

/// Record the find and notify each profile that follows the series and
/// wants release notifications, once per profile and episode.
fn announce(
    env: &Env,
    catalog: i64,
    number: Number,
    candidate: &torflix_core::policy::release::Candidate,
    title: &str,
    people: &[Follower],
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
    let profiles: Vec<ProfileId> = people.iter().map(|p| p.follow.profile).collect();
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
