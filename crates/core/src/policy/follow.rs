//! Following a series: which episode a profile watches next, when an
//! episode can be searched for, how often to check its schedule and search
//! again, and how ready the next episode is.
//!
//! A schedule entry, a source and a playable start are distinct. A passed
//! air date alone never makes an episode playable.

use std::collections::HashSet;

use crate::catalog::{CatalogEpisode, CatalogTitle, ReleaseKind};

/// Season and episode number.
pub type Number = (u32, u32);

/// What stands for a film where an episode's number is asked for: among the
/// wanted downloads and in the key of a search. No episode is wanted by this
/// number, and a film has no other.
pub const FILM: Number = (0, 0);

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Schedules are checked this often.
pub const SCHEDULE_EVERY_MS: i64 = 6 * HOUR_MS;
/// ... and this often while an episode is due within [`NEAR_MS`].
pub const SCHEDULE_NEAR_EVERY_MS: i64 = HOUR_MS;
pub const NEAR_MS: i64 = 2 * DAY_MS;
/// Feeds are checked this often.
pub const FEED_EVERY_MS: i64 = 30 * 60_000;
/// A newly available episode earlier than this is not news.
pub const RECENT_MS: i64 = 14 * DAY_MS;
/// The first searches after an episode airs are this far apart.
pub const LOOKUP_EVERY_MS: i64 = 30 * 60_000;
/// Searches never wait longer than this.
pub const LOOKUP_MAX_MS: i64 = 6 * HOUR_MS;

/// Regular episodes in viewing order: numbered, not specials, season 1 on.
pub fn regular(episodes: &[CatalogEpisode]) -> Vec<&CatalogEpisode> {
    let mut list: Vec<&CatalogEpisode> = episodes
        .iter()
        .filter(|e| e.season > 0 && !e.special && e.number.is_some())
        .collect();
    list.sort_by_key(|e| (e.season, e.number));
    list
}

/// The episode to watch next: the first regular episode after the last one
/// watched that is not itself watched, crossing season boundaries. With
/// nothing watched it is the first episode. `None` when every later
/// episode is watched or none is listed. Specials never come next.
pub fn next_episode(episodes: &[CatalogEpisode], watched: &HashSet<Number>) -> Option<Number> {
    let list = regular(episodes);
    let number = |e: &CatalogEpisode| (e.season, e.number.unwrap_or_default());
    let start = list
        .iter()
        .rposition(|e| watched.contains(&number(e)))
        .map_or(0, |i| i + 1);
    list[start..]
        .iter()
        .map(|e| number(e))
        .find(|n| !watched.contains(n))
}

/// How many episodes a profile has left to watch, at least one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Left {
    pub episodes: usize,
    /// The season all of them are in. `None` when they span several.
    pub season: Option<u32>,
}

impl Left {
    /// "8 left in season 2", or "23 episodes left" across seasons.
    pub fn label(&self) -> String {
        match self.season {
            Some(season) => format!("{} left in season {season}", self.episodes),
            None => format!("{} episodes left", self.episodes),
        }
    }
}

/// The episodes that aired by `now`, from the one [`next_episode`] gives on.
/// Like it, this passes over a gap before the last one watched, so a profile
/// without a next episode has none left. `None` when none are.
pub fn left(episodes: &[CatalogEpisode], watched: &HashSet<Number>, now: i64) -> Option<Left> {
    let next = next_episode(episodes, watched)?;
    let seasons: Vec<u32> = regular(episodes)
        .into_iter()
        .filter(|e| (e.season, e.number.unwrap_or_default()) >= next)
        .filter(|e| available_from(e).is_some_and(|at| at <= now))
        .map(|e| e.season)
        .collect();
    let (first, last) = (seasons.first()?, seasons.last()?);
    Some(Left {
        episodes: seasons.len(),
        season: (first == last).then_some(*first),
    })
}

/// When the first regular episode airs after `now`.
pub fn next_airing(episodes: &[CatalogEpisode], now: i64) -> Option<i64> {
    regular(episodes)
        .into_iter()
        .filter_map(available_from)
        .filter(|at| *at > now)
        .min()
}

/// The regular episode right after `number`, watched or not, crossing
/// season boundaries. `None` after the last one listed.
pub fn episode_after(episodes: &[CatalogEpisode], number: Number) -> Option<Number> {
    let list = regular(episodes);
    let of = |e: &CatalogEpisode| (e.season, e.number.unwrap_or_default());
    let at = list.iter().position(|e| of(e) == number)?;
    list.get(at + 1).map(|e| of(e))
}

/// Whether `number` is the last regular episode listed of its season.
pub fn ends_season(episodes: &[CatalogEpisode], number: Number) -> bool {
    let mut season = regular(episodes).into_iter().rev();
    season.find(|e| e.season == number.0).and_then(|e| e.number) == Some(number.1)
}

/// Unix milliseconds of 00:00 UTC on a YYYY-MM-DD date.
pub fn date_ms(date: &str) -> Option<i64> {
    let mut parts = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from civil, Howard Hinnant's algorithm.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * DAY_MS)
}

/// When an episode can first be searched for: its broadcast instant, or
/// the start of its date in UTC when only a date is known. `None` when no
/// date is announced.
pub fn available_from(episode: &CatalogEpisode) -> Option<i64> {
    episode
        .stamp_ms
        .or_else(|| episode.date.as_deref().and_then(date_ms))
}

/// A film known only by the day it came to cinemas is looked for this long
/// after: about when films reach shops and streaming services.
const CINEMA_MS: i64 = 45 * DAY_MS;
/// One that came to cinemas this long ago is looked for whatever day it is
/// listed with at home: that is often a later edition of it.
const LONG_OUT_MS: i64 = 180 * DAY_MS;
/// The dates of a film that is not out at home are read again this often.
pub const FILM_DATES_EVERY_MS: i64 = DAY_MS;

/// When a film a viewer asked to download is first searched for: the day it
/// is out at home (digital, on disc or on TV) in the first country, since
/// its releases reach every other one, or [`CINEMA_MS`] after its first day
/// in cinemas while no such day is known. Before that there is nothing to
/// find but recordings made in a cinema. `None` when it is not out and has no
/// date yet.
pub fn film_from(film: &CatalogTitle) -> Option<i64> {
    let first = |kinds: &[ReleaseKind]| {
        let of_kind = film.releases.iter().filter(|r| kinds.contains(&r.kind));
        of_kind.filter_map(|r| date_ms(&r.date)).min()
    };
    let home = first(&[ReleaseKind::Digital, ReleaseKind::Physical, ReleaseKind::Tv]);
    let cinema = first(&[ReleaseKind::Theatrical, ReleaseKind::Limited]);
    let premiere = first(&[ReleaseKind::Premiere]);
    match (home, cinema) {
        (Some(home), Some(cinema)) => Some(home.min(cinema + LONG_OUT_MS)),
        (Some(home), None) => Some(home),
        // A festival can be a year before the cinemas: it counts last.
        (None, cinema) => match cinema.or(premiere) {
            Some(shown) => Some(shown + CINEMA_MS),
            None => matches!(film.status.as_str(), "" | "Released").then_some(0),
        },
    }
}

pub fn find(episodes: &[CatalogEpisode], number: Number) -> Option<&CatalogEpisode> {
    episodes
        .iter()
        .find(|e| !e.special && e.season == number.0 && e.number == Some(number.1))
}

/// The newest regular episode available at `now`, if it became available
/// within [`RECENT_MS`]. Its release is news even to a profile still
/// watching earlier episodes.
pub fn latest_aired(episodes: &[CatalogEpisode], now: i64) -> Option<Number> {
    regular(episodes)
        .into_iter()
        .rev()
        .find(|e| available_from(e).is_some_and(|at| at <= now))
        .filter(|e| available_from(e).is_some_and(|at| now - at <= RECENT_MS))
        .map(|e| (e.season, e.number.unwrap_or_default()))
}

/// How long until the next schedule check: sooner while an episode is due.
pub fn schedule_delay(episodes: &[CatalogEpisode], now: i64) -> i64 {
    let due_soon = episodes
        .iter()
        .filter_map(available_from)
        .any(|at| at > now && at - now <= NEAR_MS);
    if due_soon {
        SCHEDULE_NEAR_EVERY_MS
    } else {
        SCHEDULE_EVERY_MS
    }
}

/// How long to wait before searching again after `misses` searches found
/// no confident source: every 30 minutes at first, then less often, at
/// most every 6 hours.
pub fn lookup_delay(misses: u32) -> i64 {
    let doublings = (misses / 2).min(8);
    (LOOKUP_EVERY_MS << doublings).min(LOOKUP_MAX_MS)
}

/// Notification keys: one notification per profile, episode and event,
/// however many providers or refreshes report it.
pub fn release_key(catalog: i64, number: Number) -> String {
    format!("release:{catalog}:{}:{}", number.0, number.1)
}

pub fn ready_key(catalog: i64, number: Number) -> String {
    format!("ready:{catalog}:{}:{}", number.0, number.1)
}

/// How ready a profile's next episode of a followed series is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// Every listed episode is watched.
    CaughtUp,
    /// The next episode has no date yet.
    Unannounced,
    /// It airs at this instant, or on this date when only a date is known.
    Scheduled {
        at_ms: i64,
        date_only: bool,
    },
    /// It has aired. No confident source has been found yet.
    Searching {
        checked_ms: Option<i64>,
    },
    /// A confident source is known. It is not being prepared.
    Found {
        release: String,
    },
    /// Preparation is wanted but held, for this reason.
    Waiting(String),
    Preparing {
        done: u64,
        total: u64,
    },
    /// The exact file has this many seconds of verified start, or is all
    /// here.
    Ready {
        seconds: u32,
        whole: bool,
    },
    /// Only part of the start is verified.
    Partial {
        seconds: u32,
    },
    /// It was prepared, but its cached data is gone.
    Stale,
    Unavailable(String),
    /// An offline download holds the whole episode.
    Downloaded,
}

impl Readiness {
    /// A short label. Scheduled dates are formatted by the interface.
    pub fn label(&self) -> String {
        match self {
            Self::CaughtUp => "Caught up".into(),
            Self::Unannounced => "No date announced".into(),
            Self::Scheduled { .. } => "Scheduled".into(),
            Self::Searching { .. } => "Aired · looking for a source".into(),
            Self::Found { .. } => "Source found".into(),
            Self::Waiting(why) => format!("Source found · {why}"),
            Self::Preparing { done, total } => {
                let percent = if *total == 0 {
                    0
                } else {
                    (done.saturating_mul(100) / total).min(99)
                };
                format!("Preparing · {percent}%")
            }
            Self::Ready { whole: true, .. } => "Whole episode ready".into(),
            Self::Ready { seconds, .. } => format!("{} ready", minutes(*seconds)),
            Self::Partial { seconds } => format!("Partly prepared · {}", minutes(*seconds)),
            Self::Stale => "Cleared from the cache".into(),
            Self::Unavailable(why) => format!("Unavailable · {why}"),
            Self::Downloaded => "Downloaded".into(),
        }
    }

    /// The exact file can start playing from verified local data.
    pub fn playable(&self) -> bool {
        matches!(self, Self::Ready { .. } | Self::Downloaded)
    }
}

fn minutes(seconds: u32) -> String {
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min", seconds / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(season: u32, number: Option<u32>, date: Option<&str>) -> CatalogEpisode {
        CatalogEpisode {
            season,
            number,
            name: String::new(),
            date: date.map(str::to_owned),
            stamp_ms: None,
            special: season == 0,
            providers: Vec::new(),
            conflict: None,
            released: None,
        }
    }

    fn show() -> Vec<CatalogEpisode> {
        vec![
            episode(2, Some(1), Some("2025-01-08")),
            episode(1, Some(2), Some("2024-01-08")),
            episode(1, Some(1), Some("2024-01-01")),
            episode(0, Some(1), Some("2024-06-01")),
            episode(2, None, None),
            episode(2, Some(2), None),
        ]
    }

    #[test]
    fn a_film_is_looked_for_once_it_is_out_at_home() {
        use crate::catalog::{RegionalRelease, TitleKind};
        let from = |status: &str, releases: &[(ReleaseKind, &str)]| {
            film_from(&CatalogTitle {
                kind: TitleKind::Movie,
                name: "Film".into(),
                original_name: None,
                year: Some(2026),
                original_language: None,
                overview: String::new(),
                runtime: None,
                status: status.into(),
                genres: Vec::new(),
                poster: None,
                ids: Vec::new(),
                releases: releases
                    .iter()
                    .map(|(kind, date)| RegionalRelease {
                        country: "US".into(),
                        kind: *kind,
                        date: (*date).into(),
                        note: String::new(),
                    })
                    .collect(),
                credits: Vec::new(),
                seasons: Vec::new(),
                network: None,
                timezone: None,
                videos: None,
            })
        };
        use ReleaseKind::*;
        let cinema = (Theatrical, "2026-12-01");
        assert_eq!(
            from(
                "Released",
                &[cinema, (Physical, "2027-03-01"), (Digital, "2027-01-20")]
            ),
            date_ms("2027-01-20"),
            "the first day at home"
        );
        assert_eq!(
            from("Released", &[(Premiere, "2026-05-01"), cinema]),
            date_ms("2027-01-15"),
            "in cinemas, with no day at home yet"
        );
        assert_eq!(
            from(
                "Released",
                &[(Theatrical, "1994-01-01"), (Physical, "2027-03-01")]
            ),
            date_ms("1994-06-30"),
            "an old film, whatever disc of it comes next"
        );
        assert_eq!(
            from(
                "Released",
                &[(Premiere, "2026-01-20"), (Digital, "2026-11-01")]
            ),
            date_ms("2026-11-01"),
            "a festival is not the cinemas"
        );
        assert_eq!(from("Released", &[]), Some(0));
        assert_eq!(from("In Production", &[]), None);
    }

    #[test]
    fn next_episode_follows_the_last_watched_and_crosses_seasons() {
        let episodes = show();
        let watched = |list: &[Number]| list.iter().copied().collect::<HashSet<_>>();
        assert_eq!(next_episode(&episodes, &watched(&[])), Some((1, 1)));
        assert_eq!(next_episode(&episodes, &watched(&[(1, 1)])), Some((1, 2)));
        // The next regular episode crosses into season 2. Specials stay out.
        assert_eq!(
            next_episode(&episodes, &watched(&[(1, 1), (1, 2)])),
            Some((2, 1))
        );
        // Behind: a gap before the last watched episode is not next.
        assert_eq!(next_episode(&episodes, &watched(&[(1, 2)])), Some((2, 1)));
        assert_eq!(
            next_episode(&episodes, &watched(&[(1, 1), (2, 1)])),
            Some((2, 2))
        );
        assert_eq!(next_episode(&episodes, &watched(&[(2, 2)])), None);
        assert_eq!(next_episode(&[], &watched(&[])), None);
        // The one right after an episode, whatever was watched.
        assert_eq!(episode_after(&episodes, (1, 1)), Some((1, 2)));
        assert_eq!(episode_after(&episodes, (1, 2)), Some((2, 1)));
        assert_eq!(episode_after(&episodes, (2, 2)), None);
        assert_eq!(episode_after(&episodes, (9, 9)), None);
        // Which of them end a season. Specials do not.
        let ends = |n| ends_season(&episodes, n);
        assert!(ends((1, 2)) && ends((2, 2)));
        assert!(!ends((1, 1)) && !ends((2, 1)) && !ends((0, 1)) && !ends((9, 9)));
    }

    #[test]
    fn what_is_left_starts_at_the_next_episode_and_has_aired() {
        let now = date_ms("2025-02-01").unwrap();
        let mut episodes = show();
        episodes.push(episode(2, Some(3), Some("2025-02-01")));
        episodes.push(episode(2, Some(4), Some("2025-02-02")));
        let said = |watched: &[Number], now| {
            let watched = watched.iter().copied().collect();
            left(&episodes, &watched, now).map(|left| left.label())
        };
        // S2 E2 has no date here: `Repo::catalog` gives it the next one's.
        // The special, the unnumbered one and tomorrow's do not count.
        assert_eq!(said(&[], now).as_deref(), Some("4 episodes left"));
        assert_eq!(said(&[(1, 1)], now).as_deref(), Some("3 episodes left"));
        assert_eq!(said(&[(1, 2)], now).as_deref(), Some("2 left in season 2"));
        // A gap before the last one watched is never next, nor left.
        assert_eq!(said(&[(2, 1)], now).as_deref(), Some("1 left in season 2"));
        assert_eq!(said(&[(2, 3)], now), None, "the next one airs tomorrow");
        assert_eq!(said(&[(1, 1), (2, 4)], now), None, "caught up");
        assert_eq!(said(&[(0, 1)], now), said(&[], now));
        // It airs: one more is left, from that moment.
        let tomorrow = next_airing(&episodes, now).unwrap();
        assert_eq!(tomorrow, date_ms("2025-02-02").unwrap());
        assert_eq!(said(&[(2, 3)], tomorrow - 1), None);
        assert_eq!(
            said(&[(2, 3)], tomorrow).as_deref(),
            Some("1 left in season 2")
        );
        assert_eq!(next_airing(&episodes, tomorrow), None);
        // The dates `Repo::catalog` fills in count.
        crate::catalog::date_by_next(&mut episodes);
        let all = left(&episodes, &HashSet::new(), now).unwrap();
        assert_eq!(all.label(), "5 episodes left");
    }

    #[test]
    fn atypical_numbering_keeps_viewing_order() {
        let watched = |list: &[Number]| list.iter().copied().collect::<HashSet<_>>();
        // Seasons named by year, a missing season, numbering that carries
        // on across seasons, gaps, and a special inside a season.
        let mut special = episode(2019, Some(3), Some("2019-12-24"));
        special.special = true;
        let episodes = vec![
            episode(2021, Some(14), None),
            episode(2019, Some(1), Some("2019-01-01")),
            episode(2019, Some(2), Some("2019-01-08")),
            special,
            episode(2019, Some(5), Some("2019-02-01")),
            episode(2021, Some(13), Some("2021-01-01")),
            episode(0, Some(1), Some("2018-01-01")),
        ];
        assert_eq!(next_episode(&episodes, &watched(&[])), Some((2019, 1)));
        assert_eq!(
            next_episode(&episodes, &watched(&[(2019, 1), (2019, 2)])),
            Some((2019, 5)),
            "skips the gap and the special"
        );
        assert_eq!(
            next_episode(&episodes, &watched(&[(2019, 5)])),
            Some((2021, 13)),
            "crosses the missing season"
        );
        assert_eq!(
            next_episode(&episodes, &watched(&[(2021, 13)])),
            Some((2021, 14))
        );
        // A watched special changes nothing.
        assert_eq!(
            next_episode(&episodes, &watched(&[(0, 1)])),
            Some((2019, 1))
        );
        assert_eq!(next_episode(&episodes, &watched(&[(2021, 14)])), None);
        // A series that lists only specials has no next episode.
        assert_eq!(
            next_episode(&[episode(0, Some(1), None)], &watched(&[])),
            None
        );
    }

    #[test]
    fn dates_without_a_time_start_at_midnight_utc() {
        assert_eq!(date_ms("1970-01-01"), Some(0));
        assert_eq!(date_ms("2024-03-01"), Some(1_709_251_200_000));
        assert_eq!(date_ms("2024-13-01"), None);
        assert_eq!(date_ms("2024-03"), None);
        let mut e = episode(1, Some(1), Some("2024-03-01"));
        assert_eq!(available_from(&e), Some(1_709_251_200_000));
        e.stamp_ms = Some(5);
        assert_eq!(available_from(&e), Some(5), "an instant beats a date");
        assert_eq!(available_from(&episode(1, Some(1), None)), None);
    }

    #[test]
    fn the_latest_aired_episode_is_news_for_two_weeks() {
        let episodes = show();
        let aired = date_ms("2025-01-08").unwrap();
        assert_eq!(latest_aired(&episodes, aired - 1), None, "S1 is old news");
        assert_eq!(latest_aired(&episodes, aired), Some((2, 1)));
        assert_eq!(latest_aired(&episodes, aired + RECENT_MS + 1), None);
    }

    #[test]
    fn checks_come_sooner_near_a_release() {
        let episodes = show();
        let aired = date_ms("2025-01-08").unwrap();
        assert_eq!(
            schedule_delay(&episodes, aired - DAY_MS),
            SCHEDULE_NEAR_EVERY_MS
        );
        assert_eq!(
            schedule_delay(&episodes, aired - 3 * DAY_MS),
            SCHEDULE_EVERY_MS
        );
        assert_eq!(schedule_delay(&episodes, aired + 1), SCHEDULE_EVERY_MS);
        let delays: Vec<i64> = (0..12).map(|m| lookup_delay(m) / 60_000).collect();
        assert_eq!(
            delays,
            [30, 30, 60, 60, 120, 120, 240, 240, 360, 360, 360, 360]
        );
    }

    #[test]
    fn readiness_labels() {
        assert_eq!(
            Readiness::Ready {
                seconds: 180,
                whole: false
            }
            .label(),
            "3 min ready"
        );
        assert_eq!(
            Readiness::Partial { seconds: 45 }.label(),
            "Partly prepared · 45 s"
        );
        assert_eq!(
            Readiness::Preparing {
                done: 100,
                total: 100
            }
            .label(),
            "Preparing · 99%"
        );
        assert!(
            Readiness::Ready {
                seconds: 1,
                whole: false
            }
            .playable()
        );
        assert!(
            !Readiness::Found {
                release: "x".into()
            }
            .playable()
        );
        assert!(
            !Readiness::Scheduled {
                at_ms: 0,
                date_only: true
            }
            .playable()
        );
        assert_eq!(release_key(4, (1, 2)), "release:4:1:2");
    }
}
