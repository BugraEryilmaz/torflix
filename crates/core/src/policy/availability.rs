//! Choosing a release by what its torrent does, not by what an indexer says.
//!
//! A seeder count is a claim, and for an old release it is often years
//! stale: the torrent listed with 386 seeders answers nobody, while the
//! season pack below it answers in a second. So the best releases are asked
//! for their file lists at the same time, and the best-ranked one that
//! answers is used. A better-ranked release that stays silent is waited for
//! a few seconds only, so a dead torrent costs seconds, not its timeout,
//! and the start of the best one that has answered is read during that wait.
//! The others keep being asked meanwhile: when the first choice disappoints,
//! the next is the best of those that have answered since.
//!
//! An answer is not yet a stream. The chosen release's start is read and
//! its rate measured: a swarm that cannot keep up with the file's bitrate
//! gives way to one that can.

/// Releases asked at the same time.
pub const WIDTH: usize = 8;
/// Any better-ranked release gets this long after it was asked to answer
/// before a worse one is used: a healthy torrent answers within it.
pub const SETTLE_MS: u64 = 2_500;
/// A release that ranks clearly above the best one that answered, by
/// [`MARGIN`], gets this long. Torrents that answer at all answer in a
/// second or two; an old title's best listings are often dead, and every
/// start of it pays this wait in full.
pub const GRACE_MS: u64 = 3_500;
/// While better-ranked releases are given their time, the start of the best
/// one that has answered is read, once every better one has been silent for
/// this long: a healthy torrent has answered by then, and a list whose top
/// is dead does not cost the read's time on top of the wait.
pub const EARLY_MS: u64 = 1_000;
/// A release silent for this long after it was asked is given up.
pub const DEADLINE_MS: u64 = 20_000;
/// While nothing plays, the next [`WIDTH`] releases are asked this long
/// after the last, beside the ones still silent: a list whose top is all
/// dead must not cost its whole deadline before the living are asked. When
/// none has sent a byte after [`SETTLE_MS`], they are asked then: a torrent
/// that answers and has nobody sending is no more alive than a silent one.
pub const WAVE_MS: u64 = 5_000;
/// A silent release is waited for past [`SETTLE_MS`] only if it ranks at
/// least this much above the best one that answered: less is not worth the
/// viewer's time.
pub const MARGIN: i64 = 40;
/// A measured rate at least this share of the bitrate keeps up: the first
/// seconds of a transfer run below its sustained rate.
pub const KEEPS_UP_PERCENT: u64 = 70;
/// A release that needs less than this share of a slow one's bitrate may
/// keep up where the slow one did not.
const LIGHTER_PERCENT: u64 = 70;

/// A read of a playing source that has waited this long with nothing
/// received shows a torrent nobody is sending. A swarm that sends answers
/// a new engine within two to five seconds; a viewer who pressed Play
/// should not look at a dead one for longer than this.
pub const START_SILENCE_MS: u64 = 7_000;
/// The same read with not one peer connected shows it sooner. A swarm that
/// lives connects its first peer to a new engine within a second (0.3 to
/// 0.6 s in the starts of the live report), so this is several times that,
/// and three seconds less of looking at a source nobody is there for.
pub const START_NOBODY_MS: u64 = 4_000;
/// A playing source's rate is judged this long after its first byte.
pub const START_JUDGE_MS: u64 = 20_000;
/// A playing source that sends less than [`FAR_PERCENT`] of its bitrate is
/// judged this long after its first byte, once the player has waited
/// [`STALLED_MS`] for it: it is not on its way to a rate that plays, and
/// the viewer is looking at it.
pub const START_EARLY_MS: u64 = 10_000;
const FAR_PERCENT: u64 = 35;
const STALLED_MS: u64 = 2_000;
/// A playing source whose player has read this long without once waiting
/// [`PREPARED_WAIT_MS`] for data plays from what was prepared, and its start
/// is over. Minutes later, at the end of what was saved, an engine that sat
/// idle meanwhile is not judged by how fast a new one answers.
pub const START_PREPARED_MS: u64 = 20_000;
/// A source that played from what was prepared and has never sent a byte is
/// given up once playback has stood still for it this long. Its engine sat
/// idle until now and gets longer than one that is asked at the start, time
/// for peers that left to be tried again; but nothing else would ever end
/// the wait.
pub const SAVED_SILENCE_MS: u64 = 25_000;
/// A read that waits this long is the player waiting for the network, not a
/// read from the disk.
const PREPARED_WAIT_MS: u64 = 1_000;

/// How a release's torrent has answered so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// Asked this many milliseconds ago, and silent since.
    Pending(u64),
    /// Its file list arrived and holds the wanted film or episode.
    Answered,
    /// It failed, it does not hold what is wanted, or it was used already.
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Wait,
    /// Use the release at this place.
    Use(usize),
    /// None of them can answer any more.
    Nothing,
}

/// What to do about the releases asked so far, best first, whose ranking
/// scores are `scores` and whose torrents have answered as `probes`.
pub fn decide(scores: &[i64], probes: &[Probe]) -> Verdict {
    let Some(best) = probes.iter().position(|p| *p == Probe::Answered) else {
        let silent = probes.iter().any(|p| matches!(p, Probe::Pending(_)));
        return if silent {
            Verdict::Wait
        } else {
            Verdict::Nothing
        };
    };
    let floor = scores.get(best).copied().unwrap_or_default() + MARGIN;
    let wait = probes[..best]
        .iter()
        .zip(scores)
        .any(|(probe, score)| match probe {
            Probe::Pending(waited) => {
                *waited < SETTLE_MS || (*score >= floor && *waited < GRACE_MS)
            }
            Probe::Answered | Probe::Dead => false,
        });
    if wait {
        Verdict::Wait
    } else {
        Verdict::Use(best)
    }
}

/// The bits per second a file of `size` bytes needs to play for
/// `runtime_seconds` without waiting.
pub fn bitrate(size: u64, runtime_seconds: u64) -> Option<u64> {
    (size > 0 && runtime_seconds > 0).then(|| size.saturating_mul(8) / runtime_seconds)
}

/// Whether a start measured at `rate_bps` can play a file that needs
/// `needed_bps`.
pub fn keeps_up(rate_bps: u64, needed_bps: u64) -> bool {
    rate_bps.saturating_mul(100) >= needed_bps.saturating_mul(KEEPS_UP_PERCENT)
}

/// How the start of a source that plays is going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// Too early to say.
    Wait,
    Fine,
    /// Nothing has arrived, and the player waits for it.
    Silent,
    /// It arrives slower than it plays, and the player waits for more.
    Slow {
        rate_bps: u64,
        needed_bps: u64,
    },
}

/// Whether a playing source that has received `received` bytes has nobody
/// to send it: no peer is connected, and the player's read has waited
/// `waiting_ms` for data. A source with no peers to count (a web server)
/// is not judged here, and one whose peers are connected and silent is
/// given the longer [`START_SILENCE_MS`].
pub fn nobody_there(peers: Option<usize>, received: u64, waiting_ms: Option<u64>) -> bool {
    received == 0 && peers == Some(0) && waiting_ms.is_some_and(|waited| waited >= START_NOBODY_MS)
}

/// Whether a playing source that has received nothing plays from what was
/// prepared: for `playing_ms` its player has read, and no read waited longer
/// than `longest_wait_ms`. See [`START_PREPARED_MS`].
pub fn played_prepared(playing_ms: u64, longest_wait_ms: u64) -> bool {
    playing_ms >= START_PREPARED_MS && longest_wait_ms < PREPARED_WAIT_MS
}

/// Judge the start of a playing source that has received `received` bytes,
/// the first of them `since_first_ms` ago, while the player's read has
/// waited `waiting_ms` for data. `needed_bps` is the bitrate it plays at,
/// when a slow start should give way to another source.
pub fn start(
    received: u64,
    since_first_ms: Option<u64>,
    waiting_ms: Option<u64>,
    needed_bps: Option<u64>,
) -> Start {
    match since_first_ms {
        None if waiting_ms.is_some_and(|waited| waited >= START_SILENCE_MS) => Start::Silent,
        None => Start::Wait,
        Some(ms) if ms < START_EARLY_MS => Start::Wait,
        Some(ms) => {
            let rate_bps = received.saturating_mul(8_000) / ms.max(1);
            let judged = ms >= START_JUDGE_MS;
            let slow = match needed_bps {
                // A player that is not waiting has what it needs whatever
                // the rate: it is paused, or plays what was prepared.
                Some(needed_bps) if waiting_ms.is_some() => {
                    let far = far_too_slow(rate_bps, needed_bps);
                    let stalled = waiting_ms.is_some_and(|waited| waited >= STALLED_MS);
                    ((judged && !keeps_up(rate_bps, needed_bps)) || (far && stalled))
                        .then_some(needed_bps)
                }
                _ => None,
            };
            match slow {
                Some(needed_bps) => Start::Slow {
                    rate_bps,
                    needed_bps,
                },
                None if judged => Start::Fine,
                None => Start::Wait,
            }
        }
    }
}

/// A release whose measured start could not keep up with its bitrate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slow {
    /// The seeders its indexers claimed.
    pub seeders: Option<u32>,
    pub rate_bps: u64,
    pub needed_bps: u64,
}

/// Whether a release is worth measuring after `slow` ones: it claims a
/// larger swarm than every slow one, is served by a web seed, or needs
/// clearly less than the slowest could not deliver. Trying another small
/// swarm of the same size would spend the viewer's time on the same result.
pub fn worth_measuring(
    seeders: Option<u32>,
    web_seeded: bool,
    needed_bps: Option<u64>,
    slow: &[Slow],
) -> bool {
    if slow.is_empty() || web_seeded {
        return true;
    }
    let larger = slow.iter().all(|s| match (seeders, s.seeders) {
        (Some(mine), Some(theirs)) => mine > theirs,
        // An unknown swarm against a known slow one: no reason to expect
        // better.
        (None, Some(_)) => false,
        (_, None) => true,
    });
    let lightest = slow.iter().map(|s| s.needed_bps).min().unwrap_or(u64::MAX);
    let lighter = needed_bps
        .is_some_and(|n| n.saturating_mul(100) < lightest.saturating_mul(LIGHTER_PERCENT));
    larger || lighter
}

/// Whether a rate is nowhere near what a file needs. Such a source is not
/// on its way to a rate that plays.
pub fn far_too_slow(rate_bps: u64, needed_bps: u64) -> bool {
    rate_bps.saturating_mul(100) < needed_bps.saturating_mul(FAR_PERCENT)
}

/// The slow release that came closest to its bitrate, by its place. None
/// when even that one is nowhere near it: it would show no picture, and be
/// given up seconds after it began.
pub fn least_slow(slow: &[Slow]) -> Option<usize> {
    slow.iter()
        .enumerate()
        .filter(|(_, s)| !far_too_slow(s.rate_bps, s.needed_bps))
        .max_by_key(|(i, s)| {
            (
                s.rate_bps.saturating_mul(1000) / s.needed_bps.max(1),
                std::cmp::Reverse(*i),
            )
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::Probe::{Answered, Dead, Pending};
    use super::*;

    #[test]
    fn the_best_release_that_answers_is_used_at_once() {
        assert_eq!(
            decide(&[500, 400], &[Answered, Pending(300)]),
            Verdict::Use(0)
        );
        // Nothing better is still silent.
        assert_eq!(decide(&[500, 400], &[Dead, Answered]), Verdict::Use(1));
    }

    #[test]
    fn a_silent_better_release_is_waited_for_only_briefly() {
        // The Flash S07E01: four single episodes listed with hundreds of
        // seeders never answer; the season pack answers in a second.
        let scores = [352, 334, 315, 311, 268, 267];
        let asked = |ms| {
            [
                Pending(ms),
                Pending(ms),
                Pending(ms),
                Pending(ms),
                Answered,
                Pending(ms),
            ]
        };
        assert_eq!(decide(&scores, &asked(1_000)), Verdict::Wait);
        assert_eq!(decide(&scores, &asked(GRACE_MS)), Verdict::Use(4));
        // Once the better ones have failed, nothing is waited for.
        let probes = [Dead, Dead, Dead, Dead, Answered, Pending(1_000)];
        assert_eq!(decide(&scores, &probes), Verdict::Use(4));
    }

    #[test]
    fn a_release_hardly_better_is_waited_for_only_while_torrents_settle() {
        // Lanterns S01E01: the third choice answers in 0.2 s. The first,
        // 25 points above it, answers a second later and must get that
        // second, but not five.
        assert_eq!(
            decide(&[597, 572], &[Pending(200), Answered]),
            Verdict::Wait
        );
        assert_eq!(
            decide(&[597, 572], &[Pending(SETTLE_MS), Answered]),
            Verdict::Use(1),
            "25 points are not worth a longer wait"
        );
        assert_eq!(
            decide(&[640, 572], &[Pending(SETTLE_MS), Answered]),
            Verdict::Wait
        );
        assert_eq!(
            decide(&[640, 572], &[Pending(GRACE_MS), Answered]),
            Verdict::Use(1)
        );
    }

    #[test]
    fn a_later_wave_is_used_once_the_earlier_one_had_its_time() {
        // Two dead releases were asked first; the next two are asked
        // beside them and one answers at once.
        let scores = [400, 390, 300, 290];
        assert_eq!(
            decide(
                &scores,
                &[Pending(WAVE_MS), Pending(WAVE_MS), Pending(100), Answered]
            ),
            Verdict::Wait,
            "the one asked with it may still answer"
        );
        assert_eq!(
            decide(
                &scores,
                &[
                    Pending(WAVE_MS + SETTLE_MS),
                    Pending(WAVE_MS + SETTLE_MS),
                    Pending(SETTLE_MS),
                    Answered
                ]
            ),
            Verdict::Use(3)
        );
    }

    #[test]
    fn nothing_is_left_once_every_release_failed() {
        assert_eq!(decide(&[5, 4], &[Pending(10_000), Dead]), Verdict::Wait);
        assert_eq!(decide(&[5, 4], &[Dead, Dead]), Verdict::Nothing);
        assert_eq!(decide(&[], &[]), Verdict::Nothing);
    }

    #[test]
    fn a_playing_start_that_gets_nothing_or_too_little_is_given_up() {
        // Bosch S04E01 from its saved source: the player waits, and the
        // one seeder it was listed with sends nothing.
        assert_eq!(start(0, None, Some(3_000), None), Start::Wait);
        assert_eq!(start(0, None, Some(START_SILENCE_MS), None), Start::Silent);
        // With no peer at all it is known sooner; with peers that are
        // connected and silent, or a web server, not before the longer wait.
        assert!(nobody_there(Some(0), 0, Some(START_NOBODY_MS)));
        assert!(!nobody_there(Some(0), 0, Some(START_NOBODY_MS - 1)));
        assert!(!nobody_there(Some(2), 0, Some(START_SILENCE_MS - 1)));
        assert!(!nobody_there(None, 0, Some(START_SILENCE_MS - 1)));
        assert!(!nobody_there(Some(0), 4096, Some(START_SILENCE_MS)));
        assert!(!nobody_there(Some(0), 0, None));
        // A start that plays from what was prepared waits for nothing.
        assert_eq!(start(0, None, None, Some(15_000_000)), Start::Wait);
        // Once it has played a while that way its start is over, so the end
        // of what was saved is not judged as a start minutes later. A player
        // that waited for the network early on is still being judged.
        assert!(!played_prepared(START_PREPARED_MS - 1, 0));
        assert!(played_prepared(START_PREPARED_MS, 0));
        assert!(played_prepared(START_PREPARED_MS, PREPARED_WAIT_MS - 1));
        assert!(!played_prepared(5 * 60_000, PREPARED_WAIT_MS));
        // 1.2 Mbit/s of the 15 it needs, twenty seconds in.
        let received = 1_200_000 / 8 * 20;
        assert_eq!(
            start(received, Some(5_000), Some(100), Some(15_000_000)),
            Start::Wait
        );
        assert_eq!(
            start(received, Some(START_JUDGE_MS), Some(100), Some(15_000_000)),
            Start::Slow {
                rate_bps: 1_200_000,
                needed_bps: 15_000_000
            }
        );
        // Paused with a full buffer, an unknown bitrate, or fast enough.
        assert_eq!(
            start(received, Some(START_JUDGE_MS), None, Some(15_000_000)),
            Start::Fine
        );
        assert_eq!(
            start(received, Some(START_JUDGE_MS), Some(100), None),
            Start::Fine
        );
        assert_eq!(
            start(
                received * 12,
                Some(START_JUDGE_MS),
                Some(100),
                Some(15_000_000)
            ),
            Start::Fine
        );
        // A trickle is known for one sooner: 1.2 Mbit/s of the 15 it needs
        // ten seconds after its first byte, with the player stalled.
        let trickle = 1_200_000 / 8 * 10;
        assert_eq!(
            start(trickle, Some(START_EARLY_MS), Some(3_000), Some(15_000_000)),
            Start::Slow {
                rate_bps: 1_200_000,
                needed_bps: 15_000_000
            }
        );
        // Not while the player has only just begun to wait, not before
        // those ten seconds, and not a start at half its bitrate, which may
        // still get there: that one has its twenty seconds.
        assert_eq!(
            start(trickle, Some(START_EARLY_MS), Some(500), Some(15_000_000)),
            Start::Wait
        );
        assert_eq!(
            start(
                trickle,
                Some(START_EARLY_MS - 1),
                Some(3_000),
                Some(15_000_000)
            ),
            Start::Wait
        );
        let half = 7_500_000 / 8 * 10;
        assert_eq!(
            start(half, Some(START_EARLY_MS), Some(3_000), Some(15_000_000)),
            Start::Wait
        );
        assert_eq!(
            start(
                half * 2,
                Some(START_JUDGE_MS),
                Some(3_000),
                Some(15_000_000)
            ),
            Start::Slow {
                rate_bps: 7_500_000,
                needed_bps: 15_000_000
            }
        );
    }

    #[test]
    fn a_start_keeps_up_near_its_bitrate() {
        // A 5.6 GB, 49 minute episode needs about 15 Mbit/s.
        let needed = bitrate(5_600_000_000, 49 * 60).unwrap();
        assert_eq!(needed / 1_000_000, 15);
        assert!(!keeps_up(1_200_000, needed), "1.2 Mbit/s cannot play it");
        assert!(keeps_up(11_000_000, needed), "a start runs below its rate");
        assert!(keeps_up(40_000_000, needed));
        assert_eq!(bitrate(0, 60), None);
        assert_eq!(bitrate(1, 0), None);
    }

    #[test]
    fn after_a_slow_release_only_a_healthier_or_lighter_one_is_tried() {
        // Bosch S04E01: the 2160p release with 6 seeders was too slow.
        let slow = [Slow {
            seeders: Some(6),
            rate_bps: 1_200_000,
            needed_bps: 20_000_000,
        }];
        // Another 2160p with as few seeders would do no better.
        assert!(!worth_measuring(Some(6), false, Some(15_000_000), &slow));
        assert!(!worth_measuring(Some(1), false, None, &slow));
        assert!(!worth_measuring(None, false, Some(18_000_000), &slow));
        // The 720p release with 64 seeders is worth it, as is a far
        // smaller file from the same small swarm, or a web seed.
        assert!(worth_measuring(Some(64), false, Some(3_700_000), &slow));
        assert!(worth_measuring(Some(2), false, Some(6_000_000), &slow));
        assert!(worth_measuring(None, true, None, &slow));
        // Before anything was slow, everything is.
        assert!(worth_measuring(None, false, None, &[]));
    }

    #[test]
    fn the_least_slow_release_is_the_fallback() {
        let slow = [
            Slow {
                seeders: Some(6),
                rate_bps: 1_000_000,
                needed_bps: 20_000_000,
            },
            Slow {
                seeders: Some(64),
                rate_bps: 2_000_000,
                needed_bps: 4_000_000,
            },
        ];
        assert_eq!(least_slow(&slow), Some(1));
        assert_eq!(least_slow(&[]), None);
        // One that sends a twentieth of what it needs is no fallback.
        assert_eq!(least_slow(&slow[..1]), None);
        assert!(far_too_slow(1_000_000, 20_000_000));
        assert!(!far_too_slow(2_000_000, 4_000_000));
    }
}
