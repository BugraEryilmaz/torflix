//! Preparing an episode before it is played: which byte ranges to fetch, how
//! the room for prepared episodes in the media cache is shared out, and what
//! the verified bytes are worth.
//!
//! The first estimate is the file's average bitrate times the target time.
//! Variable bitrate makes that unreliable on its own, so an estimate stays
//! labelled as one, and readiness counts only bytes verified in the cache.

const MIB: u64 = 1 << 20;

/// The start of the file: container headers and the first frames.
pub const HEAD_BYTES: u64 = 4 * MIB;
/// The end of the file, where an MP4 index or Matroska cues live.
pub const TAIL_BYTES: u64 = 4 * MIB;
/// Bitrate assumed when the runtime is unknown, in bits per second.
pub const ASSUMED_BPS: u64 = 8_000_000;
/// What is prepared takes at most this share of the cache target. The rest
/// is left to what was played.
pub const SHARE_PERCENT: u64 = 75;
/// Every series gets this much of its next episode before any gets more.
pub const LEAST: Amount = Amount::Seconds(3 * 60);

/// How much of an episode is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Amount {
    /// Its first seconds.
    Seconds(u32),
    Whole,
}

/// What gives way first when room runs out, lowest first. What was played
/// and is not prepared any more goes right after [`Rank::Untouched`]: the
/// cache keeps the numbers with its entries (`torflix_torrent::Cache`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    /// The start of a series nobody has touched for months.
    Untouched = 0,
    /// The start of any other series' next episode.
    Other = 2,
    /// An episode after the next one, of a series watched in a row.
    Later = 3,
    /// A new episode of a series the viewer keeps up with.
    New = 4,
    /// The next episode of a series watched in a row.
    Next = 5,
}

impl Rank {
    pub fn parse(number: u8) -> Option<Self> {
        [
            Self::Untouched,
            Self::Other,
            Self::Later,
            Self::New,
            Self::Next,
        ]
        .into_iter()
        .find(|rank| *rank as u8 == number)
    }
}

/// A start plays at once from the cache when this much of it is there,
/// with the head and the end of the file. Every waiting start is brought
/// this far before any is filled to its full length.
pub const START_SECONDS: u32 = 60;

/// How the error of a start begins when its swarm sent it slower than the
/// file plays. Such a source gives way to another one.
pub const TOO_SLOW: &str = "Too slow to play";

/// How the error of a start begins when nobody sent any of it. Such a
/// source gives way to another one too.
pub const NO_DATA: &str = "No data for";

/// What to fetch for one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Byte ranges of the file, `start..end`, sorted and disjoint. The first
    /// is the start of the file.
    pub ranges: Vec<(u64, u64)>,
    /// Bytes reserved in the cache: the ranges rounded out to whole pieces.
    pub bytes: u64,
    /// Seconds of playback the start range is expected to hold.
    pub seconds: u32,
}

impl Plan {
    /// Every byte of the file is in it. A plan always reaches its end, so
    /// one without a gap is whole.
    pub fn whole(&self) -> bool {
        self.ranges.windows(2).all(|pair| pair[0].1 == pair[1].0)
    }

    /// The bytes of its ranges.
    pub fn length(&self) -> u64 {
        self.ranges.iter().map(|(a, b)| b - a).sum()
    }
}

/// Plan `amount` of a file of `size` bytes and `runtime_seconds`, cut into
/// `piece` byte pieces. Without a runtime the bitrate is assumed. A start
/// that reaches the end of the file is the whole file. Its end is a range
/// of its own then too: a player reads it before its first picture.
pub fn plan(size: u64, runtime_seconds: Option<u64>, piece: u64, amount: Amount) -> Plan {
    let piece = piece.max(1);
    let runtime = runtime_seconds.filter(|r| *r > 0);
    let body = size.saturating_sub(TAIL_BYTES);
    let start = match amount {
        Amount::Whole => size,
        Amount::Seconds(seconds) => {
            let start = match runtime {
                Some(runtime) => size.saturating_mul(u64::from(seconds)) / runtime,
                None => ASSUMED_BPS * u64::from(seconds) / 8,
            };
            start.saturating_add(HEAD_BYTES)
        }
    };
    let whole = start >= body;
    let ranges = match whole {
        true if body <= HEAD_BYTES => vec![(0, size)],
        true => vec![(0, body), (body, size)],
        false => vec![(0, start), (body, size)],
    };
    let seconds = match amount {
        Amount::Seconds(seconds) if !whole => seconds,
        _ => runtime.unwrap_or(size * 8 / ASSUMED_BPS).max(1) as u32,
    };
    let bytes = ranges
        .iter()
        .map(|(a, b)| b.div_ceil(piece) * piece - a / piece * piece);
    Plan {
        bytes: bytes.sum::<u64>().min(size.div_ceil(piece) * piece),
        ranges,
        seconds,
    }
}

/// An episode's file that is to be prepared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub size: u64,
    pub runtime: Option<u64>,
    /// The length of its torrent's pieces.
    pub piece: u64,
    /// The most any of the owners wants for whom it is the next episode, and
    /// the best reason for it. [`Rank::Later`] when it is nobody's next one.
    pub amount: Amount,
    pub rank: Rank,
    /// An owner watches in a row and wants it whole as the first, second and
    /// so on after the next episode: the nearest place.
    pub later: Option<usize>,
    /// What is ready of it already.
    pub held: Option<Amount>,
    /// Its room is not counted: it plays right now, or it is not going to
    /// be fetched.
    pub free: bool,
}

/// How much what is prepared may take of a cache of `target` bytes, with
/// `free` bytes of disk left for the cache and what it holds now.
pub fn room(target: u64, free: Option<u64>) -> u64 {
    let share = (u128::from(target) * u128::from(SHARE_PERCENT) / 100) as u64;
    share.min(free.unwrap_or(u64::MAX))
}

/// Share `room` bytes out among `wants`, the more urgent of equal rank
/// first. Nothing for one that gets no room.
///
/// First every series gets [`LEAST`] of its next episode, so that whole
/// episodes never cost another series its start. Then each gets what it
/// wants, highest rank first, or the usual start when that does not fit. As
/// an episode after the next one it is prepared whole or left as it is, the
/// nearest first: one is only wanted while those before it are here, so it
/// must not take their room. Series nobody touches come after all of them. What room is left then goes to what is
/// ready already and is not wanted any more: it is not deleted without need.
pub fn allot(wants: &[Want], room: u64) -> Vec<Option<Plan>> {
    let mut granted: Vec<Option<Plan>> = vec![None; wants.len()];
    let mut left = room;
    let mut grant = |i: usize, amount: Amount| {
        let want = &wants[i];
        let plan = plan(want.size, want.runtime, want.piece, amount);
        let had = granted[i].as_ref().map_or(0, |p| p.bytes);
        if plan.bytes < had {
            return true;
        }
        let more = if want.free { 0 } else { plan.bytes - had };
        if more > left {
            return false;
        }
        left -= more;
        granted[i] = Some(plan);
        true
    };
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse(wants[*i].rank));
    let (untouched, others): (Vec<usize>, Vec<usize>) = order
        .into_iter()
        .partition(|i| wants[*i].rank == Rank::Untouched);
    for &i in &others {
        if wants[i].rank != Rank::Later {
            grant(i, wants[i].amount.min(LEAST));
        }
    }
    // As someone's next episode, and as one that comes after.
    let next = others.iter().filter(|i| wants[**i].rank != Rank::Later);
    let mut steps: Vec<(Rank, usize, usize)> = next.map(|&i| (wants[i].rank, 0, i)).collect();
    let later = wants.iter().enumerate();
    steps.extend(later.filter_map(|(i, want)| Some((Rank::Later, want.later?, i))));
    steps.sort_by_key(|(rank, place, _)| (std::cmp::Reverse(*rank), *place));
    for (rank, _, i) in steps {
        if rank == Rank::Later {
            grant(i, Amount::Whole);
        } else if !grant(i, wants[i].amount) {
            grant(i, wants[i].amount.min(super::habit::START));
        }
    }
    for i in untouched {
        grant(i, wants[i].amount);
    }
    for i in others.into_iter().filter(|i| wants[*i].rank != Rank::Later) {
        if let Some(held) = wants[i].held.filter(|held| *held > wants[i].amount) {
            grant(i, held);
        }
    }
    granted
}

/// Where the first [`START_SECONDS`] of a plan's start range end: the part
/// fetched first, before the end of the file and the rest of the start.
pub fn start_end(plan: &Plan) -> u64 {
    let (start, end) = plan.ranges[0];
    let length = end - start;
    if length <= HEAD_BYTES || plan.seconds <= START_SECONDS || plan.ranges.len() == 1 {
        return end;
    }
    let first = ((length - HEAD_BYTES) as u128 * u128::from(START_SECONDS))
        .div_ceil(u128::from(plan.seconds));
    start + HEAD_BYTES + first as u64
}

/// The bytes a plan needs before it plays at once: its first
/// [`START_SECONDS`] and the end of the file. Progress towards "ready" is
/// counted against these, and not against the whole start.
pub fn to_play(plan: &Plan) -> u64 {
    let rest: u64 = plan.ranges[1..].iter().map(|(a, b)| b - a).sum();
    start_end(plan) - plan.ranges[0].0 + rest
}

/// The seconds of playback that `done` verified bytes of a plan's start
/// range hold, once the head is there.
pub fn seconds_of(plan: &Plan, done: u64) -> u32 {
    let (start, end) = plan.ranges[0];
    let length = end - start;
    if done < HEAD_BYTES.min(length) || length <= HEAD_BYTES {
        return 0;
    }
    let share = (done - HEAD_BYTES) as f64 / (length - HEAD_BYTES) as f64;
    // Whole seconds, not one short of them by a rounding error.
    (f64::from(plan.seconds) * share.min(1.) + 1e-6) as u32
}

/// What the verified bytes of a plan's ranges amount to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Assessment {
    /// Every range is there, apart from at most one piece at each end of the
    /// file shared with a neighbouring file, which a web seed may not keep.
    Ready,
    /// The head, the end of the file and this many seconds of the start
    /// are there, at least [`START_SECONDS`]: it plays at once, and the
    /// rest of the start is still to come.
    Starts { seconds: u32 },
    /// The head is there and this many seconds of the start.
    Partial { seconds: u32 },
    /// Too little is there to start from.
    Missing,
}

/// Judge `verified` bytes, one count per range of `plan`. Only once all of it
/// was `read` through is a piece excused that is missing at an end of the
/// file: before that it is one still to come.
pub fn assess(plan: &Plan, verified: &[u64], piece: u64, read: bool) -> Assessment {
    let piece = piece.max(1);
    let whole = |((a, b), done): (&(u64, u64), &u64)| {
        let slack = if read && b - a >= 4 * piece {
            2 * piece
        } else {
            0
        };
        done.saturating_add(slack) >= b - a
    };
    let counts = || verified.iter().chain(std::iter::repeat(&0));
    if plan.ranges.iter().zip(counts()).all(whole) {
        return Assessment::Ready;
    }
    let seconds = seconds_of(plan, verified.first().copied().unwrap_or(0));
    // A file too small to have an end of its own plays once it is all here.
    let ends = plan.ranges.len() > 1 && plan.ranges.iter().zip(counts()).skip(1).all(whole);
    match seconds {
        0 => Assessment::Missing,
        seconds if seconds >= START_SECONDS && ends => Assessment::Starts { seconds },
        seconds => Assessment::Partial { seconds },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_minutes_at_the_average_bitrate() {
        // A 1.2 GB, 45 minute episode in 4 MiB pieces.
        let size = 1_200_000_000;
        let plan = plan(size, Some(45 * 60), 4 * MIB, Amount::Seconds(180));
        assert_eq!(plan.ranges[0], (0, 80_000_000 + HEAD_BYTES));
        assert_eq!(plan.ranges[1], (size - TAIL_BYTES, size));
        assert_eq!(plan.bytes % (4 * MIB), 0);
        assert!(plan.bytes >= 80_000_000 + HEAD_BYTES + TAIL_BYTES);
        assert_eq!(plan.seconds, 180);
    }

    #[test]
    fn an_unknown_runtime_assumes_8_mbits() {
        let plan = plan(10_000_000_000, None, MIB, Amount::Seconds(180));
        // About 180 MB at 8 Mbit/s, before headers and rounding.
        assert_eq!(plan.ranges[0].1, 180_000_000 + HEAD_BYTES);
    }

    #[test]
    fn a_small_file_is_planned_whole() {
        let plan = plan(6 * MIB, Some(30), 2 * MIB, Amount::Seconds(180));
        assert_eq!(plan.ranges, [(0, 6 * MIB)]);
        assert_eq!(plan.bytes, 6 * MIB);
        let odd = super::plan(5 * MIB + 1, Some(30), 2 * MIB, Amount::Seconds(180));
        assert_eq!(odd.bytes, 6 * MIB, "rounded to pieces, never past the file");
    }

    #[test]
    fn the_first_minute_comes_before_the_rest_of_a_start() {
        // 1 MiB a second, five minutes planned.
        let plan = plan(3_000 * MIB, Some(3000), MIB, Amount::Seconds(300));
        assert_eq!(plan.ranges[0], (0, 300 * MIB + HEAD_BYTES));
        assert_eq!(start_end(&plan), 60 * MIB + HEAD_BYTES);
        // What it takes to play at once: that minute and the file's end.
        assert_eq!(to_play(&plan), 60 * MIB + HEAD_BYTES + TAIL_BYTES);
        assert_eq!(seconds_of(&plan, start_end(&plan)), START_SECONDS);
        assert_eq!(seconds_of(&plan, HEAD_BYTES - 1), 0);
        // Whatever the sizes, the first part holds its minute.
        for size in [733_000_001, 9_400_000_000_u64, 406_123_457] {
            let odd = super::plan(size, Some(2_713), 1 << 18, Amount::Seconds(300));
            assert_eq!(seconds_of(&odd, start_end(&odd)), START_SECONDS, "{size}");
        }
        // A start of a minute or less is fetched in one go.
        let short = super::plan(3_000 * MIB, Some(3000), MIB, Amount::Seconds(45));
        assert_eq!(start_end(&short), short.ranges[0].1);
        let small = super::plan(2 * MIB, Some(30), MIB, Amount::Seconds(300));
        assert_eq!(start_end(&small), 2 * MIB);
    }

    #[test]
    fn a_whole_episode_still_begins_with_what_makes_it_play() {
        let size = 1_200 * MIB;
        let whole = plan(size, Some(2_400), 4 * MIB, Amount::Whole);
        assert!(whole.whole());
        assert_eq!((whole.bytes, whole.seconds), (size, 2_400));
        assert_eq!(
            whole.ranges,
            [(0, size - TAIL_BYTES), (size - TAIL_BYTES, size)],
            "its end is a part of its own"
        );
        assert_eq!(seconds_of(&whole, start_end(&whole)), START_SECONDS);
        assert!(to_play(&whole) < 50 * MIB);
        // A start as long as the episode is the episode.
        let long = plan(size, Some(2_400), 4 * MIB, Amount::Seconds(3_600));
        assert_eq!(long, whole);
        assert!(!plan(size, Some(2_400), 4 * MIB, Amount::Seconds(600)).whole());
        // One piece short of it is not whole while it is still being read.
        let short = [size - TAIL_BYTES - 4 * MIB, TAIL_BYTES];
        assert!(matches!(
            assess(&whole, &short, 4 * MIB, false),
            Assessment::Starts { .. }
        ));
        assert_eq!(assess(&whole, &short, 4 * MIB, true), Assessment::Ready);
    }

    /// An episode of 40 minutes at 1 MiB a second.
    fn want(rank: Rank, amount: Amount) -> Want {
        Want {
            size: 2_400 * MIB,
            runtime: Some(2_400),
            piece: MIB,
            amount,
            rank,
            later: (rank == Rank::Later).then_some(1),
            held: None,
            free: false,
        }
    }

    /// The seconds each want got, `None` for no room.
    fn shared(wants: &[Want], room: u64) -> Vec<Option<u32>> {
        let plans = allot(wants, room);
        let used: u64 = wants
            .iter()
            .zip(&plans)
            .filter(|(want, _)| !want.free)
            .filter_map(|(_, plan)| plan.as_ref())
            .map(|plan| plan.bytes)
            .sum();
        assert!(used <= room, "{used} of {room}");
        plans
            .iter()
            .map(|p| p.as_ref().map(|p| p.seconds))
            .collect()
    }

    #[test]
    fn a_large_cache_gives_everyone_what_they_want() {
        let wants = [
            want(Rank::Other, Amount::Seconds(600)),
            want(Rank::Untouched, Amount::Seconds(300)),
            want(Rank::New, Amount::Whole),
            want(Rank::Next, Amount::Whole),
            want(Rank::Later, Amount::Whole),
        ];
        assert_eq!(
            shared(&wants, room(20_000 * MIB, None)),
            [Some(600), Some(300), Some(2400), Some(2400), Some(2400)]
        );
        assert_eq!(room(20_000 * MIB, None), 15_000 * MIB);
        assert_eq!(room(20_000 * MIB, Some(7 * MIB)), 7 * MIB, "a full disk");
    }

    #[test]
    fn short_room_takes_from_the_untouched_series_first() {
        let wants = [
            want(Rank::Untouched, Amount::Seconds(300)),
            want(Rank::Other, Amount::Seconds(600)),
            want(Rank::Later, Amount::Whole),
            want(Rank::New, Amount::Whole),
            want(Rank::Next, Amount::Whole),
        ];
        // Each step has a little less room than the one before.
        let steps = [
            (
                8_200,
                [Some(300), Some(600), Some(2400), Some(2400), Some(2400)],
            ),
            (7_900, [None, Some(600), Some(2400), Some(2400), Some(2400)]),
            (7_500, [None, Some(180), Some(2400), Some(2400), Some(2400)]),
            (6_000, [Some(300), Some(600), None, Some(2400), Some(2400)]),
            (4_000, [Some(300), Some(600), None, Some(600), Some(2400)]),
            (2_000, [None, Some(600), None, Some(600), Some(600)]),
            (1_000, [None, Some(180), None, Some(180), Some(600)]),
            (600, [None, Some(180), None, Some(180), Some(180)]),
            (300, [None, None, None, None, Some(180)]),
            (100, [None; 5]),
        ];
        for (room, expected) in steps {
            assert_eq!(shared(&wants, room * MIB), expected, "{room} MiB");
        }
    }

    #[test]
    fn what_is_here_already_stays_while_there_is_room() {
        // The month is over: only a start is wanted of what came whole.
        let kept = Want {
            held: Some(Amount::Whole),
            ..want(Rank::Other, Amount::Seconds(600))
        };
        assert_eq!(shared(&[kept], 3_000 * MIB), [Some(2400)]);
        let next = want(Rank::Next, Amount::Whole);
        assert_eq!(
            shared(&[kept, next], 4_000 * MIB),
            [Some(600), Some(2400)],
            "not at the cost of another"
        );
        // A series nobody touches is cut down whatever room there is.
        let left = Want {
            rank: Rank::Untouched,
            amount: Amount::Seconds(300),
            ..kept
        };
        assert_eq!(shared(&[left], 9_000 * MIB), [Some(300)]);
    }

    #[test]
    fn what_comes_later_for_one_is_next_for_another() {
        // One watches in a row and has the first two whole. The third is
        // the next episode of another profile, which wants its start.
        let next = want(Rank::Next, Amount::Whole);
        let second = want(Rank::Later, Amount::Whole);
        let third = Want {
            later: Some(2),
            ..want(Rank::Other, Amount::Seconds(600))
        };
        assert_eq!(
            shared(&[third, second, next], 5_700 * MIB),
            [Some(600), Some(2400), Some(2400)],
            "it does not take the room of the one before it"
        );
        assert_eq!(
            shared(&[third, second, next], 7_500 * MIB),
            [Some(2400), Some(2400), Some(2400)]
        );
        // With room for one whole episode the other keeps the start of its
        // next one.
        let shared_second = Want {
            later: Some(1),
            ..third
        };
        assert_eq!(
            shared(&[shared_second, next], 3_100 * MIB),
            [Some(600), Some(2400)]
        );
    }

    #[test]
    fn the_episode_that_plays_takes_no_room() {
        let playing = Want {
            free: true,
            ..want(Rank::Next, Amount::Whole)
        };
        let next = want(Rank::Next, Amount::Whole);
        assert_eq!(
            shared(&[playing, next], 2_500 * MIB),
            [Some(2400), Some(2400)]
        );
    }

    #[test]
    fn verified_bytes_are_judged_by_range() {
        let plan = plan(1_000 * MIB, Some(1000), MIB, Amount::Seconds(100));
        let (head, tail) = (plan.ranges[0].1, TAIL_BYTES);
        assert_eq!(assess(&plan, &[head, tail], MIB, true), Assessment::Ready);
        assert_eq!(
            assess(&plan, &[head - MIB, tail - MIB], MIB, true),
            Assessment::Ready,
            "a boundary piece at each end is excused"
        );
        assert_eq!(
            assess(&plan, &[HEAD_BYTES + 50 * MIB, 0], MIB, true),
            Assessment::Partial { seconds: 50 }
        );
        assert_eq!(
            assess(&plan, &[HEAD_BYTES + 70 * MIB, 0], MIB, true),
            Assessment::Partial { seconds: 70 },
            "not without the end of the file"
        );
        assert_eq!(
            assess(&plan, &[HEAD_BYTES + 70 * MIB, tail], MIB, true),
            Assessment::Starts { seconds: 70 }
        );
        assert_eq!(
            assess(&plan, &[HEAD_BYTES + 50 * MIB, tail], MIB, true),
            Assessment::Partial { seconds: 50 },
            "less than a minute does not start it"
        );
        assert_eq!(assess(&plan, &[MIB, tail], MIB, true), Assessment::Missing);
        assert_eq!(assess(&plan, &[], MIB, true), Assessment::Missing);
        let small = super::plan(80_000, None, 256 * 1024, Amount::Seconds(180));
        assert_eq!(assess(&small, &[], 256 * 1024, true), Assessment::Missing);
        assert_eq!(
            assess(&small, &[80_000], 256 * 1024, true),
            Assessment::Ready
        );
    }
}
