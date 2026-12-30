//! What background work says to the viewer. A followed episode's state is a
//! pill of two or three words and, where there is more to say, one plain
//! sentence. Stored errors are put in the viewer's words: what it means for
//! the episode and what Torflix does about it, never the engine's own text.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use torflix_core::policy::follow::{Readiness, date_ms};
use torflix_core::policy::prefetch::{NO_DATA, TOO_SLOW};

use crate::background::readiness::Show;

/// What a status says at a glance, before its words are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    /// It plays now.
    Good,
    /// New, or under way.
    Accent,
    /// It needs the viewer, or it is not working.
    Caution,
    /// A plain fact: a date, a count.
    Quiet,
}

/// A readiness in the viewer's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    /// For a pill: "Ready to play".
    pub short: String,
    pub tone: Tone,
    /// One sentence more, or nothing.
    pub detail: String,
}

impl Said {
    fn new(short: impl Into<String>, tone: Tone, detail: impl Into<String>) -> Self {
        Self {
            short: short.into(),
            tone,
            detail: detail.into(),
        }
    }
}

/// A followed series' next episode, at `now`: the one status every page
/// shows for it. A source that took another's place has no number to show
/// beside the one the viewer saw before, so it says what happened instead.
pub fn of(show: &Show, now: i64) -> Said {
    let getting_ready = match &show.readiness {
        Readiness::Preparing { .. } => true,
        Readiness::Waiting(why) => why == "queued",
        _ => false,
    };
    if show.replaced && getting_ready {
        return Said::new(
            "Getting ready · new source",
            Tone::Accent,
            "Its earlier source stopped sending. Another one is saved in its place.",
        );
    }
    let mut said = said(&show.readiness, now);
    // While no source plays: when one is looked for again.
    if let Some(at) = show.again_ms {
        let again = match until(at, now) {
            Some(when) => format!("It looks again {when}."),
            None => "It is looking again now.".to_owned(),
        };
        said.detail = format!("{} {again}", said.detail).trim().to_owned();
    }
    said
}

/// How long after `now` something is due: "in 6 min", "in 2 hours". Nothing
/// when it is due.
fn until(ms: i64, now: i64) -> Option<String> {
    let minutes = (ms - now + 59_999) / 60_000;
    Some(match minutes {
        ..=0 => return None,
        1 => "in a minute".into(),
        2..60 => format!("in {minutes} min"),
        60..120 => "in an hour".into(),
        _ => format!("in {} hours", minutes / 60),
    })
}

/// A readiness in the viewer's words, at `now`.
pub fn said(readiness: &Readiness, now: i64) -> Said {
    match readiness {
        Readiness::CaughtUp => Said::new(
            "Caught up",
            Tone::Quiet,
            "You have watched every episode listed. A new one shows here once it is announced.",
        ),
        Readiness::Unannounced => Said::new(
            "No date yet",
            Tone::Quiet,
            "The next episode has no air date yet.",
        ),
        Readiness::Scheduled { at_ms, date_only } => Said::new(
            format!("Airs {}", day(*at_ms, *date_only, now)),
            Tone::Quiet,
            if *date_only {
                String::new()
            } else {
                format!("At {} your time.", clock(*at_ms))
            },
        ),
        Readiness::Searching { checked_ms } => Said::new(
            "No source yet",
            Tone::Quiet,
            match checked_ms {
                Some(at) => format!(
                    "It has aired, and no source is listed for it yet. Torflix last looked {}.",
                    ago(*at, now)
                ),
                None => "It has aired, and no source is listed for it yet.".to_owned(),
            },
        ),
        Readiness::Found { .. } => Said::new(
            "Available",
            Tone::Quiet,
            "A source is known. It starts a few seconds after you press Play.",
        ),
        Readiness::Waiting(why) if why == "queued" => Said::new(
            "Getting ready",
            Tone::Accent,
            "Its first minute is saved on this computer when its turn comes.",
        ),
        Readiness::Waiting(why) => match held(why) {
            Some(calm) => Said::new("Available", Tone::Quiet, calm),
            None => Said::new("Finding another source", Tone::Caution, plain(why)),
        },
        Readiness::Preparing { done, total } => {
            let percent = if *total == 0 {
                0
            } else {
                (done.saturating_mul(100) / total).min(99)
            };
            // Which episode is arriving right now is for the page to say:
            // this one may be waiting its turn with what it has. The number
            // is the pill's: the sentence says what it is a number of.
            Said::new(
                format!("Getting ready · {percent}%"),
                Tone::Accent,
                "It is ready when its first minute is saved on this computer.",
            )
        }
        Readiness::Ready { seconds, whole } => Said::new(
            "Ready to play",
            Tone::Good,
            if *whole {
                "The whole episode is saved on this computer.".to_owned()
            } else if *seconds < 120 {
                "Its first minute is saved on this computer.".to_owned()
            } else {
                format!("Its first {} are saved on this computer.", span(*seconds))
            },
        ),
        Readiness::Partial { seconds } => Said::new(
            "Almost ready",
            Tone::Good,
            format!("Its first {} are saved so far.", span(*seconds)),
        ),
        Readiness::Stale => Said::new(
            "Available",
            Tone::Quiet,
            "What was saved of it was cleared to free space. It still plays from its source.",
        ),
        Readiness::Unavailable(_) if replacing(readiness) => {
            let Readiness::Unavailable(why) = readiness else {
                unreachable!()
            };
            Said::new("Finding another source", Tone::Caution, plain(why))
        }
        Readiness::Unavailable(why) => Said::new("Not available", Tone::Caution, plain(why)),
        Readiness::Downloaded => Said::new(
            "Downloaded",
            Tone::Good,
            "The whole episode is on this computer.",
        ),
    }
}

/// Why an episode with a known source is not saved ahead yet, when that is
/// no fault of the source.
fn held(why: &str) -> Option<String> {
    Some(match why {
        "background work is paused" => {
            "A source is known. Background work is paused, so its start is not saved ahead.".into()
        }
        "an app is fullscreen" => {
            "A source is known. Its start is saved once no game or other app is fullscreen.".into()
        }
        "allow torrent transfers to prepare it" => {
            "A source is known. Torrents are off in Settings, so its start is not saved ahead."
                .into()
        }
        _ => return None,
    })
}

/// The episode's known source gave out, and another is being looked for.
pub fn replacing(readiness: &Readiness) -> bool {
    match readiness {
        Readiness::Waiting(why) => why != "queued" && held(why).is_none(),
        Readiness::Unavailable(why) => why.starts_with(NO_DATA) || why.starts_with(TOO_SLOW),
        _ => false,
    }
}

/// A stored error in the viewer's words: what it means and what happens
/// next. Text the app has no plainer words for keeps only its first clause,
/// which names what was being done; the rest is for the log.
pub fn plain(why: &str) -> String {
    let why = why.strip_prefix("retrying: ").unwrap_or(why).trim();
    let lower = why.to_lowercase();
    let has = |needle: &str| lower.contains(needle);
    if why.starts_with(NO_DATA) || has("nobody is sharing") || has("nobody seems to be sharing") {
        "Nobody is sharing its source right now. Torflix keeps looking for another.".into()
    } else if why.starts_with(TOO_SLOW) || has("fast enough") {
        "Its sources are too slow to play right now. Torflix keeps looking for a faster one.".into()
    } else if has("metadata") || has("timed out") || has("deadline has elapsed") {
        "Its source did not answer. Torflix keeps looking for another.".into()
    } else if has("no source listed") {
        "No source is listed for it yet. Torflix keeps looking.".into()
    } else if has("waiting for room") {
        "Waiting for room: other episodes take what the media cache has for them.".into()
    } else if has("did not verify") || has("header was not read") || has("only part of the start") {
        "Its start did not arrive whole. Torflix tries again.".into()
    } else if why.is_empty() {
        "Something went wrong. Torflix tries again later.".into()
    } else {
        let head = why.split(": ").next().unwrap_or(why).trim();
        let head = capital(head.trim_end_matches('.'));
        format!("{head}. Torflix tries again later.")
    }
}

/// `text` as it starts a line of its own: "Tomorrow".
pub fn capital(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// "5 min", "40 s".
fn span(seconds: u32) -> String {
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min", seconds / 60)
    }
}

fn local(ms: i64) -> Option<jiff::Zoned> {
    let at = jiff::Timestamp::from_millisecond(ms).ok()?;
    Some(at.to_zoned(TimeZone::system()))
}

/// The time now. A test moves it on with `clock::Clock`.
pub fn now_ms() -> i64 {
    #[cfg(any(test, feature = "testing"))]
    let moved = clock::MOVED_MS.get();
    #[cfg(not(any(test, feature = "testing")))]
    let moved = 0;
    torflix_store::now_ms() + moved
}

/// The viewer's day at `now`.
pub fn today(now: i64) -> Date {
    local(now).map(|z| z.date()).unwrap_or_default()
}

/// How long after `now` the viewer's next day begins.
pub fn to_midnight(now: i64) -> Option<std::time::Duration> {
    let next = today(now).tomorrow().ok()?;
    let begins = next.to_zoned(TimeZone::system()).ok()?.timestamp();
    let left = begins.as_millisecond() - now;
    Some(std::time::Duration::from_millis(left.max(0) as u64))
}

/// A day the viewer counts to rather than looks up, up to 30 days ahead:
/// "today", "tomorrow", "in 4 days". Nothing for any other day, which is
/// said by its date.
pub fn ahead(day: Date, today: Date) -> Option<String> {
    match (day - today).get_days() {
        0 => Some("today".into()),
        1 => Some("tomorrow".into()),
        days @ 2..=30 => Some(format!("in {days} days")),
        _ => None,
    }
}

/// The viewer's day of an air time. One known only by its date is kept as
/// that date's midnight UTC, and is that date wherever the viewer is.
pub fn air_day(at_ms: i64, date_only: bool) -> Date {
    air_day_in(at_ms, date_only, TimeZone::system())
}

fn air_day_in(at_ms: i64, date_only: bool, zone: TimeZone) -> Date {
    let zone = if date_only { TimeZone::UTC } else { zone };
    jiff::Timestamp::from_millisecond(at_ms)
        .map(|at| at.to_zoned(zone).date())
        .unwrap_or_default()
}

/// The day of an air time ahead of `now`: "tomorrow", "in 4 days", or
/// "Thu 14 Jan" once it is more than 30 days away.
pub fn day(at_ms: i64, date_only: bool, now: i64) -> String {
    let day = air_day(at_ms, date_only);
    ahead(day, today(now)).unwrap_or_else(|| day.strftime("%a %-d %b").to_string())
}

/// When an episode airs or aired, for its row: "Airs tomorrow at 21:00",
/// "Aired 8 Jan 2020". One with only a date has aired once Torflix looks
/// for it, from that date's midnight UTC, and never before the viewer's day.
pub fn episode_day(date: Option<&str>, stamp_ms: Option<i64>, now: i64) -> String {
    episode_day_in(date, stamp_ms, now, TimeZone::system())
}

fn episode_day_in(date: Option<&str>, stamp_ms: Option<i64>, now: i64, zone: TimeZone) -> String {
    let Some(at) = stamp_ms.or_else(|| date.and_then(date_ms)) else {
        return date.unwrap_or("Date not announced").to_owned();
    };
    let day = air_day_in(at, stamp_ms.is_none(), zone.clone());
    let today = air_day_in(now, false, zone.clone());
    if at <= now && (stamp_ms.is_some() || day <= today) {
        return format!("Aired {}", day.strftime("%-d %b %Y"));
    }
    let time = stamp_ms
        .and_then(|at| jiff::Timestamp::from_millisecond(at).ok())
        .map(|at| at.to_zoned(zone).strftime("%H:%M").to_string());
    match (ahead(day, today), time) {
        (Some(day), Some(time)) => format!("Airs {day} at {time}"),
        (Some(day), None) => format!("Airs {day}"),
        (None, Some(time)) => format!("Airs {}, {time}", day.strftime("%a %-d %b %Y")),
        (None, None) => format!("Airs {}", day.strftime("%a %-d %b %Y")),
    }
}

/// A time of day in local time: "21:00".
pub fn clock(ms: i64) -> String {
    local(ms)
        .map(|z| z.strftime("%H:%M").to_string())
        .unwrap_or_default()
}

/// How long before `now` something happened: "just now", "5 min ago".
pub fn ago(ms: i64, now: i64) -> String {
    let minutes = (now - ms).max(0) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..120 => "an hour ago".into(),
        120..1440 => format!("{} hours ago", minutes / 60),
        1440..2880 => "yesterday".into(),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// A playing time: "1 h 12 min", "8 min", "under a minute".
pub fn duration(seconds: f64) -> String {
    let minutes = (seconds / 60.).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The time a test says it is.
#[cfg(any(test, feature = "testing"))]
pub mod clock {
    use jiff::tz::TimeZone;

    thread_local! {
        /// How far this test's time is ahead of the computer's.
        pub(super) static MOVED_MS: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }

    /// Time that a test sets and moves on, until it is dropped.
    pub struct Clock(());

    impl Clock {
        /// It is noon today.
        pub fn noon() -> Self {
            let noon = super::today(torflix_store::now_ms()).at(12, 0, 0, 0);
            let noon = noon.to_zoned(TimeZone::system()).unwrap().timestamp();
            MOVED_MS.set(noon.as_millisecond() - torflix_store::now_ms());
            Self(())
        }

        pub fn pass(&self, time: std::time::Duration) {
            MOVED_MS.set(MOVED_MS.get() + time.as_millis() as i64);
        }
    }

    impl Drop for Clock {
        fn drop(&mut self) {
            MOVED_MS.set(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::clock::Clock;
    use super::*;

    fn at(time: &str) -> i64 {
        time.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }

    fn zone(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap()
    }

    /// Up to 30 days ahead a day is counted to, and any other is a date.
    #[test]
    fn a_day_soon_is_counted_to() {
        let today: Date = "2026-12-25".parse().unwrap();
        let said = |day: &str| ahead(day.parse().unwrap(), today);
        assert_eq!(said("2026-12-24"), None);
        assert_eq!(said("2026-12-25").as_deref(), Some("today"));
        assert_eq!(said("2026-12-26").as_deref(), Some("tomorrow"));
        assert_eq!(said("2026-12-27").as_deref(), Some("in 2 days"));
        assert_eq!(said("2027-01-24").as_deref(), Some("in 30 days"));
        assert_eq!(said("2027-01-25"), None);
        assert_eq!(said("2027-12-25"), None);
    }

    /// Days are the viewer's calendar days, not blocks of 24 hours.
    #[test]
    fn a_broadcast_is_on_the_viewers_day() {
        let row = |stamp: &str, now: &str, name: &str| {
            episode_day_in(None, Some(at(stamp)), at(now), zone(name))
        };
        // 23:00 in Zurich, and it airs at 01:00.
        let (stamp, now) = ("2026-12-26T00:00:00Z", "2026-12-25T22:00:00Z");
        assert_eq!(row(stamp, now, "Europe/Zurich"), "Airs tomorrow at 01:00");
        // The same moments are one evening in New York.
        assert_eq!(row(stamp, now, "America/New_York"), "Airs today at 19:00");
        // A day of 23 hours is a day: the clocks go forward on 28 March.
        let (stamp, now) = ("2027-03-28T21:30:00Z", "2027-03-27T22:45:00Z");
        assert_eq!(row(stamp, now, "Europe/Zurich"), "Airs tomorrow at 23:30");
        let (stamp, now) = ("2027-01-25T20:00:00Z", "2026-12-25T11:00:00Z");
        assert_eq!(
            row(stamp, now, "Europe/Zurich"),
            "Airs Mon 25 Jan 2027, 21:00"
        );
        // Out since an hour ago: a past date reads as it did.
        let (stamp, now) = ("2026-12-25T10:00:00Z", "2026-12-25T11:00:00Z");
        assert_eq!(row(stamp, now, "Europe/Zurich"), "Aired 25 Dec 2026");
    }

    /// An episode with only a date is on that date in every zone.
    #[test]
    fn a_date_is_the_same_day_everywhere() {
        let row = |date: &str, now: &str, name: &str| {
            episode_day_in(Some(date), None, at(now), zone(name))
        };
        // Midday on the 25th for each viewer.
        for (name, now) in [
            ("America/Los_Angeles", "2026-12-25T20:00:00Z"),
            ("UTC", "2026-12-25T12:00:00Z"),
            ("Asia/Tokyo", "2026-12-25T03:00:00Z"),
        ] {
            assert_eq!(row("2026-12-26", now, name), "Airs tomorrow", "{name}");
            assert_eq!(row("2026-12-29", now, name), "Airs in 4 days", "{name}");
            assert_eq!(row("2027-01-24", now, name), "Airs in 30 days", "{name}");
            assert_eq!(
                row("2027-01-25", now, name),
                "Airs Mon 25 Jan 2027",
                "{name}"
            );
            assert_eq!(row("2026-12-24", now, name), "Aired 24 Dec 2026", "{name}");
            let stored = date_ms("2026-12-26").unwrap();
            let day = air_day_in(stored, true, zone(name));
            assert_eq!(day.to_string(), "2026-12-26", "{name}");
        }
        // Tokyo's 26th has begun, and the search waits for UTC's.
        let now = "2026-12-25T18:00:00Z";
        assert_eq!(row("2026-12-26", now, "Asia/Tokyo"), "Airs today");
        // In Los Angeles the 25th is not over once UTC's 26th has begun.
        let now = "2026-12-26T02:00:00Z";
        assert_eq!(
            row("2026-12-26", now, "America/Los_Angeles"),
            "Airs tomorrow"
        );
        assert_eq!(
            episode_day_in(None, None, at(now), TimeZone::UTC),
            "Date not announced"
        );
    }

    #[test]
    fn every_state_is_said_in_a_few_plain_words() {
        let now = 10 * 3_600_000;
        let ready = said(
            &Readiness::Ready {
                seconds: 300,
                whole: false,
            },
            now,
        );
        assert_eq!(ready.short, "Ready to play");
        assert_eq!(ready.tone, Tone::Good);
        assert!(ready.detail.contains("first 5 min"), "{}", ready.detail);
        let searching = said(
            &Readiness::Searching {
                checked_ms: Some(now - 5 * 60_000),
            },
            now,
        );
        assert_eq!(searching.short, "No source yet");
        assert!(searching.detail.ends_with("last looked 5 min ago."));
        // The sentence does not say the pill again.
        assert!(!searching.detail.contains("looking for a source"));
        assert_eq!(
            said(
                &Readiness::Preparing {
                    done: 40,
                    total: 100
                },
                now
            )
            .short,
            "Getting ready · 40%"
        );
        let caught_up = said(&Readiness::CaughtUp, now);
        assert_eq!(caught_up.short, "Caught up");
        assert!(
            caught_up
                .detail
                .starts_with("You have watched every episode")
        );
        // Waiting for its turn to be saved is getting ready too, and not a
        // source that gave out.
        let queued = Readiness::Waiting("queued".into());
        assert_eq!(said(&queued, now).short, "Getting ready");
        assert!(said(&queued, now).detail.contains("when its turn comes"));
        assert!(!replacing(&queued));
        let paused = said(&Readiness::Waiting("background work is paused".into()), now);
        assert_eq!(paused.short, "Available");
        let held = Readiness::Waiting("an app is fullscreen".into());
        assert_eq!(said(&held, now).short, "Available");
        assert!(said(&held, now).detail.contains("game or other app"));
        assert!(!replacing(&held));
        // A start that plays at once is ready, however much more follows.
        let minute = said(
            &Readiness::Ready {
                seconds: 60,
                whole: false,
            },
            now,
        );
        assert_eq!(minute.short, "Ready to play");
        assert!(minute.detail.starts_with("Its first minute is saved"));
        let whole = Readiness::Ready {
            seconds: 2700,
            whole: true,
        };
        assert_eq!(
            said(&whole, now).detail,
            "The whole episode is saved on this computer."
        );
        assert_eq!(whole.label(), "Whole episode ready");
        let five = said(
            &Readiness::Ready {
                seconds: 300,
                whole: false,
            },
            now,
        );
        assert!(five.detail.starts_with("Its first 5 min are saved"));
        // A source that gave out is not called available.
        for gone in [
            Readiness::Waiting(
                "retrying: Cannot fetch its torrent: timed out resolving the torrent's metadata"
                    .into(),
            ),
            Readiness::Unavailable("No data for 90 s: nobody seems to be sharing it now".into()),
        ] {
            let said = said(&gone, now);
            assert_eq!(said.short, "Finding another source", "{gone:?}");
            assert!(
                said.detail.contains("keeps looking for another"),
                "{}",
                said.detail
            );
            assert!(replacing(&gone));
        }
    }

    /// A source that took another's place starts its own count: the status
    /// says what happened instead of a number below the one shown before.
    /// And "being saved" is the page's to say, of the episode arriving.
    #[test]
    fn a_replaced_source_shows_no_smaller_number() {
        let mut show = Show {
            follow: torflix_store::Follow {
                profile: torflix_core::ProfileId(1),
                catalog: 1,
                name: "Coastline".into(),
                prepare: None,
                notify: true,
                added_ms: 0,
            },
            title: None,
            next: Some((1, 2)),
            episode: "Lies".into(),
            left: None,
            readiness: Readiness::Preparing {
                done: 72,
                total: 100,
            },
            work: None,
            moved_from: None,
            prepare: true,
            replaced: false,
            resumes: false,
            again_ms: None,
            watched: Default::default(),
        };
        let first = of(&show, 0);
        assert_eq!(first.short, "Getting ready · 72%");
        // The number is said once, by the pill.
        assert!(!first.detail.contains("72"), "{}", first.detail);
        assert!(!first.detail.contains("being saved"), "{}", first.detail);
        assert!(first.detail.starts_with("It is ready when"));
        show.replaced = true;
        show.readiness = Readiness::Preparing {
            done: 0,
            total: 100,
        };
        let second = of(&show, 0);
        assert_eq!(second.short, "Getting ready · new source");
        assert!(second.detail.contains("Another one is saved in its place"));
        show.readiness = Readiness::Waiting("queued".into());
        assert_eq!(of(&show, 0).short, "Getting ready · new source");
        // Once it plays at once it is ready like any other.
        show.readiness = Readiness::Ready {
            seconds: 60,
            whole: false,
        };
        assert_eq!(of(&show, 0).short, "Ready to play");
        // With no source yet, the viewer is told when one is looked for
        // again: in minutes, and never as a time that has passed.
        show.replaced = false;
        show.readiness = Readiness::Searching {
            checked_ms: Some(0),
        };
        let now = 8 * 60_000;
        show.again_ms = Some(now + 22 * 60_000);
        let waiting = of(&show, now);
        assert_eq!(waiting.short, "No source yet");
        assert!(
            waiting
                .detail
                .ends_with("Torflix last looked 8 min ago. It looks again in 22 min."),
            "{}",
            waiting.detail
        );
        show.again_ms = Some(now + 5 * 3_600_000);
        assert!(
            of(&show, now)
                .detail
                .ends_with("It looks again in 5 hours.")
        );
        show.again_ms = Some(now - 1_000);
        assert!(of(&show, now).detail.ends_with("It is looking again now."));
    }

    /// The pill counts the days, and the hour stays beside it.
    #[test]
    fn a_scheduled_episode_counts_the_days() {
        let clock = Clock::noon();
        let now = now_ms();
        let stamp = |days: i64| {
            let day = today(now).saturating_add(jiff::Span::new().days(days));
            let nine = day.at(21, 0, 0, 0).to_zoned(TimeZone::system()).unwrap();
            nine.timestamp().as_millisecond()
        };
        let pill = |days| {
            let scheduled = Readiness::Scheduled {
                at_ms: stamp(days),
                date_only: false,
            };
            said(&scheduled, now)
        };
        assert_eq!(pill(0).short, "Airs today");
        assert_eq!(pill(1).short, "Airs tomorrow");
        assert_eq!(pill(1).detail, "At 21:00 your time.");
        assert_eq!(pill(30).short, "Airs in 30 days");
        let far = today(now).saturating_add(jiff::Span::new().days(31));
        assert_eq!(pill(31).short, far.strftime("Airs %a %-d %b").to_string());
        // Eleven hours on it is still tomorrow, and an hour later today.
        clock.pass(std::time::Duration::from_secs(11 * 3_600));
        assert_eq!(day(stamp(1), false, now_ms()), "tomorrow");
        assert!(to_midnight(now_ms()).unwrap() <= std::time::Duration::from_secs(3_600));
        clock.pass(std::time::Duration::from_secs(3_601));
        assert_eq!(day(stamp(1), false, now_ms()), "today");
    }

    #[test]
    fn stored_errors_lose_the_engines_words() {
        for raw in [
            "retrying: Cannot fetch its torrent: timed out resolving the torrent's metadata: \
             deadline has elapsed",
            "No data for 92 s: nobody seems to be sharing it now",
            "Too slow to play: its swarm sends 0.2 of the 16.7 Mbit/s it needs",
            "retrying: No source listed yet",
            "Its data did not verify",
        ] {
            let said = plain(raw);
            for jargon in [
                "metadata", "deadline", "swarm", "Mbit", "retrying", "verify",
            ] {
                assert!(!said.contains(jargon), "{raw} → {said}");
            }
            assert!(said.contains("Torflix"), "{raw} → {said}");
        }
        // Unknown text keeps what was being done and drops the cause chain.
        assert_eq!(
            plain(
                "Cannot reach TMDB: error sending request for url (https://example.test/x?key=1)"
            ),
            "Cannot reach TMDB. Torflix tries again later."
        );
        let unavailable = said(&Readiness::Unavailable("it failed".into()), 0);
        assert_eq!(unavailable.tone, Tone::Caution);
        assert_eq!(unavailable.detail, "It failed. Torflix tries again later.");
    }

    #[test]
    fn times_are_relative_to_now() {
        let now = 100 * 86_400_000;
        assert_eq!(ago(now - 20_000, now), "just now");
        assert_eq!(ago(now - 90 * 60_000, now), "an hour ago");
        assert_eq!(ago(now - 5 * 3_600_000, now), "5 hours ago");
        assert_eq!(ago(now - 30 * 3_600_000, now), "yesterday");
        assert_eq!(ago(now - 4 * 86_400_000, now), "4 days ago");
    }
}
