//! The durable background queue: one job per key, so a follow, a feed or a
//! release file is never checked twice at once, retry delays and leases.

/// What a job does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Job {
    /// Refresh a followed series' details and episodes.
    Schedule(i64),
    /// Search the enabled providers for one episode.
    Lookup {
        catalog: i64,
        season: u32,
        number: u32,
    },
    /// Prepare the start of one file of one torrent.
    Prepare { info_hash: String, file: usize },
    /// Check one feed for new items.
    Feed(String),
}

impl Job {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Schedule(_) => "schedule",
            Self::Lookup { .. } => "lookup",
            Self::Prepare { .. } => "prepare",
            Self::Feed(_) => "feed",
        }
    }

    /// The job's unique key. Enqueueing a key that exists keeps one job.
    pub fn key(&self) -> String {
        match self {
            Self::Schedule(catalog) => format!("schedule:{catalog}"),
            Self::Lookup {
                catalog,
                season,
                number,
            } => format!("lookup:{catalog}:{season}:{number}"),
            Self::Prepare { info_hash, file } => format!("prepare:{info_hash}:{file}"),
            Self::Feed(label) => format!("feed:{label}"),
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        let (kind, rest) = key.split_once(':')?;
        let mut parts = rest.split(':');
        let job = match kind {
            "schedule" => Self::Schedule(parts.next()?.parse().ok()?),
            "lookup" => Self::Lookup {
                catalog: parts.next()?.parse().ok()?,
                season: parts.next()?.parse().ok()?,
                number: parts.next()?.parse().ok()?,
            },
            "prepare" => Self::Prepare {
                info_hash: parts.next()?.to_owned(),
                file: parts.next()?.parse().ok()?,
            },
            // A feed label may itself hold colons.
            "feed" => return Some(Self::Feed(rest.to_owned())),
            _ => return None,
        };
        parts.next().is_none().then_some(job)
    }

    /// Transfers run in their own lane, one at a time.
    pub fn transfers(&self) -> bool {
        matches!(self, Self::Prepare { .. })
    }
}

/// A claimed job is someone's for this long. A lease left by a crash or a
/// hung worker expires, and the job runs again.
pub const LEASE_MS: i64 = 15 * 60_000;
pub const TRANSFER_LEASE_MS: i64 = 45 * 60_000;

/// Delay before retrying a job that failed `attempts` times in a row: one
/// minute, doubling, at most six hours.
pub fn retry_delay(attempts: u32) -> i64 {
    (60_000i64 << attempts.min(9)).min(6 * 3_600_000)
}

/// A stable spread of up to `max_ms` for `key`, so overdue jobs found at
/// startup or after waking do not all start at once.
pub fn jitter(key: &str, max_ms: i64) -> i64 {
    if max_ms <= 0 {
        return 0;
    }
    // FNV-1a.
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    (hash % max_ms as u64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        for job in [
            Job::Schedule(7),
            Job::Lookup {
                catalog: 7,
                season: 2,
                number: 10,
            },
            Job::Prepare {
                info_hash: "ab".repeat(20),
                file: 3,
            },
            Job::Feed("my:feed".into()),
        ] {
            assert_eq!(Job::parse(&job.key()), Some(job.clone()), "{}", job.key());
        }
        assert_eq!(Job::parse("lookup:1:2"), None);
        assert_eq!(Job::parse("lookup:1:2:3:4"), None);
        assert_eq!(Job::parse("other:1"), None);
        assert!(
            Job::Prepare {
                info_hash: String::new(),
                file: 0
            }
            .transfers()
        );
        assert!(!Job::Schedule(1).transfers());
    }

    #[test]
    fn retries_back_off_and_jitter_is_stable() {
        assert_eq!(retry_delay(0), 60_000);
        assert_eq!(retry_delay(3), 480_000);
        assert_eq!(retry_delay(40), 6 * 3_600_000);
        let a = jitter("schedule:1", 30_000);
        assert_eq!(a, jitter("schedule:1", 30_000));
        assert!((0..30_000).contains(&a));
        assert_ne!(a, jitter("schedule:2", 30_000));
        assert_eq!(jitter("x", 0), 0);
    }
}
