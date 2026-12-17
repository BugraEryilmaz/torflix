//! Preparing the start of an episode before it is played: which byte ranges
//! to fetch, how much of the media cache prepared starts may reserve, and
//! what the verified bytes are worth.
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
/// Prepared starts together reserve at most this share of the cache
/// target, so the title playing keeps room.
pub const SHARE_PERCENT: u64 = 50;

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

/// Plan the start of a file of `size` bytes and `runtime_seconds`, cut into
/// `piece` byte pieces, to hold `seconds` of playback. Without a runtime
/// the bitrate is assumed. The start never exceeds the file.
pub fn plan(size: u64, runtime_seconds: Option<u64>, piece: u64, seconds: u32) -> Plan {
    let piece = piece.max(1);
    let start = match runtime_seconds.filter(|r| *r > 0) {
        Some(runtime) => size.saturating_mul(u64::from(seconds)) / runtime,
        None => ASSUMED_BPS * u64::from(seconds) / 8,
    };
    let start = (start + HEAD_BYTES).min(size);
    let tail = size.saturating_sub(TAIL_BYTES).max(start);
    let mut ranges = vec![(0, start)];
    if tail < size {
        ranges.push((tail, size));
    }
    let round = |(a, b): (u64, u64)| (a / piece * piece, b.div_ceil(piece) * piece);
    let bytes = ranges.iter().map(|r| {
        let (a, b) = round(*r);
        b - a
    });
    Plan {
        bytes: bytes.sum::<u64>().min(size.div_ceil(piece) * piece),
        ranges,
        seconds,
    }
}

/// Whether a plan of `bytes` fits beside `reserved` bytes of other prepared
/// starts in a cache of `target` bytes.
pub fn fits(reserved: u64, bytes: u64, target: u64) -> bool {
    let share = (u128::from(target) * u128::from(SHARE_PERCENT) / 100) as u64;
    reserved.saturating_add(bytes) <= share
}

/// What the verified bytes of a plan's ranges amount to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Assessment {
    /// Every range is there, apart from at most one piece at each end of the
    /// file shared with a neighbouring file, which a web seed may not keep.
    Ready,
    /// The head is there and this many seconds of the start.
    Partial { seconds: u32 },
    /// Too little is there to start from.
    Missing,
}

/// Judge `verified` bytes, one count per range of `plan`.
pub fn assess(plan: &Plan, verified: &[u64], piece: u64) -> Assessment {
    let piece = piece.max(1);
    let complete = plan
        .ranges
        .iter()
        .zip(verified.iter().chain(std::iter::repeat(&0)))
        .all(|((a, b), done)| {
            // Only a range several pieces long may miss its end pieces, so
            // a small file is never ready with nothing cached.
            let slack = if b - a >= 4 * piece { 2 * piece } else { 0 };
            done.saturating_add(slack) >= b - a
        });
    if complete {
        return Assessment::Ready;
    }
    let (start, end) = plan.ranges[0];
    let done = verified.first().copied().unwrap_or(0);
    let length = end - start;
    if done < HEAD_BYTES.min(length) || length <= HEAD_BYTES {
        return Assessment::Missing;
    }
    let share = (done - HEAD_BYTES.min(done)) as f64 / (length - HEAD_BYTES) as f64;
    let seconds = (f64::from(plan.seconds) * share.min(1.)) as u32;
    if seconds == 0 {
        Assessment::Missing
    } else {
        Assessment::Partial { seconds }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_minutes_at_the_average_bitrate() {
        // A 1.2 GB, 45 minute episode in 4 MiB pieces.
        let size = 1_200_000_000;
        let plan = plan(size, Some(45 * 60), 4 * MIB, 180);
        assert_eq!(plan.ranges[0], (0, 80_000_000 + HEAD_BYTES));
        assert_eq!(plan.ranges[1], (size - TAIL_BYTES, size));
        assert_eq!(plan.bytes % (4 * MIB), 0);
        assert!(plan.bytes >= 80_000_000 + HEAD_BYTES + TAIL_BYTES);
        assert_eq!(plan.seconds, 180);
    }

    #[test]
    fn an_unknown_runtime_assumes_8_mbits() {
        let plan = plan(10_000_000_000, None, MIB, 180);
        // About 180 MB at 8 Mbit/s, before headers and rounding.
        assert_eq!(plan.ranges[0].1, 180_000_000 + HEAD_BYTES);
    }

    #[test]
    fn a_small_file_is_planned_whole() {
        let plan = plan(6 * MIB, Some(30), 2 * MIB, 180);
        assert_eq!(plan.ranges, [(0, 6 * MIB)]);
        assert_eq!(plan.bytes, 6 * MIB);
        let odd = super::plan(5 * MIB + 1, Some(30), 2 * MIB, 180);
        assert_eq!(odd.bytes, 6 * MIB, "rounded to pieces, never past the file");
    }

    #[test]
    fn prepared_starts_share_half_the_cache() {
        let target = 2048 * MIB;
        assert!(fits(0, 1024 * MIB, target));
        assert!(!fits(900 * MIB, 200 * MIB, target));
    }

    #[test]
    fn verified_bytes_are_judged_by_range() {
        let plan = plan(1_000 * MIB, Some(1000), MIB, 100);
        let (head, tail) = (plan.ranges[0].1, TAIL_BYTES);
        assert_eq!(assess(&plan, &[head, tail], MIB), Assessment::Ready);
        assert_eq!(
            assess(&plan, &[head - MIB, tail - MIB], MIB),
            Assessment::Ready,
            "a boundary piece at each end is excused"
        );
        assert_eq!(
            assess(&plan, &[HEAD_BYTES + 50 * MIB, 0], MIB),
            Assessment::Partial { seconds: 50 }
        );
        assert_eq!(assess(&plan, &[MIB, tail], MIB), Assessment::Missing);
        assert_eq!(assess(&plan, &[], MIB), Assessment::Missing);
        let small = super::plan(80_000, None, 256 * 1024, 180);
        assert_eq!(assess(&small, &[], 256 * 1024), Assessment::Missing);
        assert_eq!(assess(&small, &[80_000], 256 * 1024), Assessment::Ready);
    }
}
