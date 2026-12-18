//! What background work says to the viewer. A followed episode's state is a
//! pill of two or three words and, where there is more to say, one plain
//! sentence. Stored errors are put in the viewer's words: what it means for
//! the episode and what Torflix does about it, never the engine's own text.

use torflix_core::policy::follow::Readiness;
use torflix_core::policy::prefetch::{NO_DATA, TOO_SLOW};

use crate::background::readiness::Show;
use crate::ui::style::Tone;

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
            format!("Airs {}", day(*at_ms)),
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
            "Its first minute is saved when its turn comes, so it starts at once.",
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
                "It starts at once when its first minute is saved.",
            )
        }
        Readiness::Ready { seconds } => Said::new(
            "Ready to play",
            Tone::Good,
            if *seconds < 120 {
                "Its first minute is saved on this computer: it starts at once.".to_owned()
            } else {
                format!(
                    "Its first {} are saved on this computer: it starts at once.",
                    span(*seconds)
                )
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
            "Its saved start was cleared to free space. It is saved again later.",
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
        "Waiting for room: saved starts use at most half of the media cache.".into()
    } else if has("did not verify") || has("header was not read") || has("only part of the start") {
        "Its start did not arrive whole. Torflix tries again.".into()
    } else if why.is_empty() {
        "Something went wrong. Torflix tries again later.".into()
    } else {
        let head = why.split(": ").next().unwrap_or(why).trim();
        let mut letters = head.trim_end_matches('.').chars();
        let head: String = match letters.next() {
            Some(first) => first.to_uppercase().chain(letters).collect(),
            None => String::new(),
        };
        format!("{head}. Torflix tries again later.")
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
    Some(at.to_zoned(jiff::tz::TimeZone::system()))
}

/// A day in local time: "Thu 14 Jan".
pub fn day(ms: i64) -> String {
    local(ms)
        .map(|z| z.strftime("%a %-d %b").to_string())
        .unwrap_or_default()
}

/// A time of day in local time: "21:00".
fn clock(ms: i64) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_is_said_in_a_few_plain_words() {
        let now = 10 * 3_600_000;
        let ready = said(&Readiness::Ready { seconds: 300 }, now);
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
        // A start that plays at once is ready, however much more follows.
        let minute = said(&Readiness::Ready { seconds: 60 }, now);
        assert_eq!(minute.short, "Ready to play");
        assert!(minute.detail.starts_with("Its first minute is saved"));
        let five = said(&Readiness::Ready { seconds: 300 }, now);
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
        };
        let first = of(&show, 0);
        assert_eq!(first.short, "Getting ready · 72%");
        // The number is said once, by the pill.
        assert!(!first.detail.contains("72"), "{}", first.detail);
        assert!(!first.detail.contains("being saved"), "{}", first.detail);
        assert!(first.detail.starts_with("It starts at once when"));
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
        show.readiness = Readiness::Ready { seconds: 60 };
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
