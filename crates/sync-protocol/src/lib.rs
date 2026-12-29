//! The watch-sync protocol, version 1: the messages the desktop and the
//! sync service exchange, the work keys they share, and the rule that
//! decides whether a change applies. Both sides use this crate, so they
//! cannot disagree about a merge.
//!
//! A record is the current watch state of one movie or episode in a space.
//! Only the work key, position, duration, watched flag, last activity time,
//! generation and revision are shared, for a [`Mark`] its key, kind, value
//! and times, and the viewer's own [`Setting`]s. Titles, sources, files,
//! searches and the device's settings stay on the device.

use serde::{Deserialize, Serialize};

/// The protocol version, sent in the [`HEADER`] of every request.
pub const VERSION: u32 = 1;
/// The request header that names the protocol version.
pub const HEADER: &str = "torflix-sync";
/// The most changes one request may carry.
pub const MAX_CHANGES: usize = 200;
/// The largest request body the service reads.
pub const MAX_BODY: usize = 256 * 1024;
/// The longest work key or operation ID.
pub const MAX_KEY: usize = 64;
/// The longest device name.
pub const MAX_NAME: usize = 40;

/// The shared key of a movie: `tmdb:movie:603`.
pub fn movie_key(tmdb: u64) -> String {
    format!("tmdb:movie:{tmdb}")
}

/// The shared key of an episode, by its series and its season and number
/// there: `tmdb:tv:1399:1:2`.
pub fn episode_key(tmdb: u64, season: u32, number: u32) -> String {
    format!("tmdb:tv:{tmdb}:{season}:{number}")
}

/// A work key's parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Movie(u64),
    Episode {
        series: u64,
        season: u32,
        number: u32,
    },
}

impl Key {
    pub fn parse(key: &str) -> Option<Self> {
        fn number(s: &str) -> Option<&str> {
            (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
        }
        let mut parts = key.split(':');
        let key = match (parts.next()?, parts.next()?) {
            ("tmdb", "movie") => Key::Movie(number(parts.next()?)?.parse().ok()?),
            ("tmdb", "tv") => Key::Episode {
                series: number(parts.next()?)?.parse().ok()?,
                season: number(parts.next()?)?.parse().ok()?,
                number: number(parts.next()?)?.parse().ok()?,
            },
            _ => return None,
        };
        parts.next().is_none().then_some(key)
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Key::Movie(id) => f.write_str(&movie_key(id)),
            Key::Episode {
                series,
                season,
                number,
            } => f.write_str(&episode_key(series, season, number)),
        }
    }
}

/// The watch state of one work in a space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub key: String,
    /// The space revision of the change that made this record. Grows with
    /// every applied change in the space.
    pub revision: u64,
    /// Grows with every reset: a watched or unwatched mark, a cleared
    /// position or a rewatch. Checkpoints from an older generation never
    /// apply.
    pub generation: u64,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub watched: bool,
    /// When the change was made, by the device's clock. For display only.
    pub activity_ms: i64,
}

/// What a change does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Playback reached a position. `completed` when it finished.
    Progress {
        position_ms: u64,
        duration_ms: Option<u64>,
        completed: bool,
    },
    /// Start a new generation, watched or not, at the beginning.
    Reset { watched: bool },
}

/// One change to one work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Unique per change, so a retried request applies it once.
    pub op: String,
    pub key: String,
    /// The revision of the record this change was made from, 0 for none.
    pub base: u64,
    /// The generation it belongs to. A reset names the new generation.
    pub generation: u64,
    pub activity_ms: i64,
    pub action: Action,
}

impl Change {
    /// Why the service refuses it, if it does.
    pub fn invalid(&self) -> Option<&'static str> {
        if self.op.is_empty()
            || self.op.len() > MAX_KEY
            || !self
                .op
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Some("bad operation ID");
        }
        if self.key.len() > MAX_KEY || Key::parse(&self.key).is_none() {
            return Some("bad work key");
        }
        match self.action {
            Action::Progress {
                duration_ms: Some(0),
                ..
            } => Some("zero duration"),
            Action::Reset { .. } if self.generation == 0 => Some("a reset needs a new generation"),
            _ => None,
        }
    }
}

/// What became of one change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outcome {
    /// Applied. The record as it now stands.
    Applied { record: Record },
    /// Not applied: it was made from an older state. The current record,
    /// to reconcile with.
    Stale { record: Record },
    /// Refused as malformed.
    Invalid { reason: String },
}

/// Apply `change` to `current`, giving the new record with `revision`, or
/// `None` when the change is stale.
///
/// - A reset applies when it starts a newer generation than the record's,
///   whatever happened in the older one.
/// - Progress from an older generation never applies.
/// - Progress made from the current revision applies, even backwards: a
///   viewer who seeks back means it.
/// - Progress from an older revision of the same generation applies only if
///   it completes the work: completion wins over ordinary checkpoints. Any
///   other is stale, and the device decides.
pub fn apply(current: Option<&Record>, change: &Change, revision: u64) -> Option<Record> {
    let generation = current.map_or(0, |r| r.generation);
    let based = change.base == current.map_or(0, |r| r.revision);
    let record = |position_ms, duration_ms, watched, generation| Record {
        key: change.key.clone(),
        revision,
        generation,
        position_ms,
        duration_ms,
        watched,
        activity_ms: change.activity_ms,
    };
    match change.action {
        Action::Reset { watched } => (change.generation > generation).then(|| {
            record(
                0,
                current.and_then(|r| r.duration_ms),
                watched,
                change.generation,
            )
        }),
        Action::Progress {
            position_ms,
            duration_ms,
            completed,
        } => {
            if change.generation < generation {
                return None;
            }
            let same = change.generation == generation;
            if same && !based && !completed {
                return None;
            }
            let duration_ms = duration_ms.or(current.and_then(|r| r.duration_ms));
            let watched = completed || (same && current.is_some_and(|r| r.watched));
            Some(record(position_ms, duration_ms, watched, change.generation))
        }
    }
}

/// `GET /v1/state`: every record in the caller's space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The space revision. The ETag names it, so an unchanged space
    /// answers 304.
    pub revision: u64,
    pub records: Vec<Record>,
}

/// A mark's kind: a rating from 1 to 10.
pub const RATING: &str = "rating";
/// A title watched elsewhere: how many episodes, or 1 for a movie.
pub const SEEN: &str = "seen";
/// A title the viewer stopped watching.
pub const STOPPED: &str = "stopped";
/// What the viewer thinks of a title, in a word: 1 disliked, 2 neutral,
/// 3 liked, 4 loved.
pub const OPINION: &str = "opinion";
/// A title not to be suggested again, whatever was thought of it.
pub const HIDDEN: &str = "hidden";
/// A title not to be suggested for so many days.
pub const LATER: &str = "later";
/// A series the viewer follows: 1, or 2 without notifications of it.
pub const FOLLOW: &str = "follow";
/// A title on the watchlist.
pub const WATCHLIST: &str = "watchlist";
/// A favorite.
pub const FAVORITE: &str = "favorite";

/// What a mark is on: a movie, a series, or one of its episodes. A series
/// is `tmdb:tv:1399`, the others are written as work keys are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkKey {
    pub movie: bool,
    pub tmdb: u64,
    pub episode: Option<(u32, u32)>,
}

impl MarkKey {
    pub fn parse(key: &str) -> Option<Self> {
        let (movie, tmdb, episode) = match Key::parse(key) {
            Some(Key::Movie(tmdb)) => (true, tmdb, None),
            Some(Key::Episode {
                series,
                season,
                number,
            }) => (false, series, Some((season, number))),
            None => {
                let id = key.strip_prefix("tmdb:tv:")?;
                let digits = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
                (false, id.parse().ok().filter(|_| digits)?, None)
            }
        };
        // What SQLite can hold, and TMDB counts from 1.
        (1..=i64::MAX as u64).contains(&tmdb).then_some(Self {
            movie,
            tmdb,
            episode,
        })
    }
}

impl std::fmt::Display for MarkKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.movie, self.episode) {
            (true, _) => f.write_str(&movie_key(self.tmdb)),
            (false, Some((season, number))) => f.write_str(&episode_key(self.tmdb, season, number)),
            (false, None) => write!(f, "tmdb:tv:{}", self.tmdb),
        }
    }
}

/// No clock says more: the last millisecond of the year 9999.
const LATEST_MS: i64 = 253_402_300_799_999;

/// What a viewer says of a title: a rating, that they watched it elsewhere,
/// or that they stopped. Unlike a [`Record`] it has no history to protect,
/// so of two marks of one kind on one title the newer simply stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub key: String,
    /// [`RATING`], [`SEEN`], [`STOPPED`], [`OPINION`], [`HIDDEN`],
    /// [`LATER`], [`FOLLOW`], [`WATCHLIST`], [`FAVORITE`], or a kind added
    /// later, which a device that does not know it leaves alone.
    pub what: String,
    /// 0 takes the mark back.
    pub value: u32,
    /// When it was rated, last seen or stopped. For display.
    pub at_ms: i64,
    /// When the mark was made or changed, which decides between two.
    pub changed_ms: i64,
}

impl Mark {
    /// Why the service refuses it, if it does.
    pub fn invalid(&self) -> Option<&'static str> {
        let word = |b: u8| b.is_ascii_lowercase() || b == b'-';
        if self.key.len() > MAX_KEY || MarkKey::parse(&self.key).is_none() {
            Some("bad mark key")
        } else if self.what.is_empty() || self.what.len() > 16 || !self.what.bytes().all(word) {
            Some("bad mark kind")
        } else if ![self.at_ms, self.changed_ms]
            .iter()
            .all(|at| (0..=LATEST_MS).contains(at))
        {
            Some("bad mark time")
        } else {
            None
        }
    }
}

/// `GET /v1/marks?after=<revision>`: the marks changed since, and the
/// revision to ask from next time. `POST /v1/marks` sends up to
/// [`MAX_CHANGES`] of them, with the revision ignored, and is answered with
/// no marks. A service from before marks answers 404.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks {
    pub marks: Vec<Mark>,
    pub revision: u64,
    /// In an answer to marks sent: some were new and did not fit in the
    /// space. The others were kept.
    #[serde(default)]
    pub full: bool,
}

/// The most settings a space keeps, and one request may carry.
pub const MAX_SETTINGS: usize = 64;

/// One of the viewer's settings, such as their languages. The one changed
/// last stands, whole. Of two changed at the same time the space's does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    /// A device leaves alone what it does not know.
    pub name: String,
    /// As JSON.
    pub value: String,
    /// When it was changed, or 0 if that was not noted.
    pub changed_ms: i64,
}

impl Setting {
    /// Why the service refuses it, if it does.
    pub fn invalid(&self) -> Option<&'static str> {
        let word = |b: u8| b.is_ascii_lowercase() || b == b'_';
        if self.name.is_empty() || self.name.len() > 32 || !self.name.bytes().all(word) {
            Some("bad setting name")
        } else if self.value.len() > 1000 {
            Some("setting too long")
        } else if !(0..=LATEST_MS).contains(&self.changed_ms) {
            Some("bad setting time")
        } else {
            None
        }
    }
}

/// `POST /v1/settings`: this device's changed settings, answered with all
/// the space has. A service from before settings answers 404.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub settings: Vec<Setting>,
}

/// Why a change to a work new to a full space is [`Outcome::Invalid`].
pub const FULL: &str = "the space is full";

/// `POST /v1/changes`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpResult {
    pub op: String,
    pub outcome: Outcome,
}

/// The answer to `POST /v1/changes`, one result per change in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Results {
    pub results: Vec<OpResult>,
    pub revision: u64,
}

/// `POST /v1/spaces`: make a space with this device in it. The answer is
/// [`Paired`], as for an invitation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSpace {
    /// The device's name, shown on the others' device lists.
    pub device: String,
}

/// `POST /v1/pair`: redeem an invitation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pair {
    pub invitation: String,
    /// The device's name, shown on the others' device lists.
    pub device: String,
}

/// A credential for one device in one space. Only its digest is stored by
/// the service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paired {
    pub space: String,
    pub device: u64,
    pub credential: String,
}

/// `POST /v1/invitations`: a single-use code for another device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    pub code: String,
    pub expires_ms: i64,
}

/// `GET /v1/devices`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: u64,
    pub name: String,
    pub paired_ms: i64,
    pub last_seen_ms: Option<i64>,
    /// The device asking.
    pub current: bool,
}

/// `DELETE /v1/space` must name the space it deletes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSpace {
    pub space: String,
}

/// Every error answer's body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(revision: u64, generation: u64, position_ms: u64, watched: bool) -> Record {
        Record {
            key: movie_key(603),
            revision,
            generation,
            position_ms,
            duration_ms: Some(8_160_000),
            watched,
            activity_ms: 1,
        }
    }

    fn progress(base: u64, generation: u64, position_ms: u64, completed: bool) -> Change {
        Change {
            op: format!("op-{base}-{position_ms}"),
            key: movie_key(603),
            base,
            generation,
            activity_ms: 2,
            action: Action::Progress {
                position_ms,
                duration_ms: None,
                completed,
            },
        }
    }

    fn reset(base: u64, generation: u64, watched: bool) -> Change {
        Change {
            action: Action::Reset { watched },
            ..progress(base, generation, 0, false)
        }
    }

    #[test]
    fn keys_round_trip_and_refuse_anything_else() {
        assert_eq!(Key::parse("tmdb:movie:603"), Some(Key::Movie(603)));
        let episode = Key::parse("tmdb:tv:1399:0:2").unwrap();
        assert_eq!(episode.to_string(), episode_key(1399, 0, 2));
        for bad in [
            "tmdb:movie:",
            "tmdb:movie:-1",
            "tmdb:movie:603:1",
            "tmdb:tv:1:2",
            "imdb:movie:603",
            "tmdb:movie:+3",
        ] {
            assert_eq!(Key::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn progress_from_the_current_revision_applies_even_backwards() {
        let current = record(5, 1, 2_220_000, false);
        let next = apply(Some(&current), &progress(5, 1, 600_000, false), 6).unwrap();
        assert_eq!(next.position_ms, 600_000);
        assert_eq!(next.revision, 6);
        assert_eq!(next.duration_ms, Some(8_160_000), "kept");
        // The first change to a work.
        let first = apply(None, &progress(0, 0, 1_000, false), 1).unwrap();
        assert_eq!((first.generation, first.position_ms), (0, 1_000));
    }

    #[test]
    fn a_stale_checkpoint_waits_for_the_device_unless_it_completes() {
        let current = record(7, 1, 2_220_000, false);
        assert_eq!(
            apply(Some(&current), &progress(5, 1, 900_000, false), 8),
            None
        );
        let done = apply(Some(&current), &progress(5, 1, 8_100_000, true), 8).unwrap();
        assert!(done.watched, "completion wins");
        // A finished work stays finished in its generation.
        let watched = record(7, 1, 0, true);
        let later = apply(Some(&watched), &progress(7, 1, 60_000, false), 8).unwrap();
        assert!(later.watched);
    }

    #[test]
    fn a_reset_starts_a_generation_older_checkpoints_cannot_undo() {
        let current = record(7, 1, 2_220_000, true);
        // Marked unwatched on a device that had not seen revision 7.
        let reset = apply(Some(&current), &reset(4, 2, false), 8).unwrap();
        assert_eq!(
            (reset.generation, reset.position_ms, reset.watched),
            (2, 0, false)
        );
        // A late checkpoint from a player opened before the reset.
        assert_eq!(
            apply(Some(&reset), &progress(8, 1, 3_000_000, true), 9),
            None
        );
        // Two devices resetting to the same generation: the second is stale.
        assert_eq!(
            apply(Some(&reset), &super::tests::reset(7, 2, true), 9),
            None
        );
        // Progress in the new generation applies.
        let rewatch = apply(Some(&reset), &progress(8, 2, 30_000, false), 9).unwrap();
        assert_eq!((rewatch.generation, rewatch.position_ms), (2, 30_000));
    }

    #[test]
    fn marks_are_on_movies_series_and_episodes() {
        for (text, movie, tmdb, episode) in [
            ("tmdb:movie:603", true, 603, None),
            ("tmdb:tv:1399", false, 1399, None),
            ("tmdb:tv:1399:0:2", false, 1399, Some((0, 2))),
        ] {
            let key = MarkKey::parse(text).unwrap();
            assert_eq!((key.movie, key.tmdb, key.episode), (movie, tmdb, episode));
            assert_eq!(key.to_string(), text);
        }
        for bad in [
            "tmdb:tv:",
            "tmdb:tv:1:2",
            "tmdb:tv:+1",
            "tmdb:tv:x",
            "tv:1",
            "tmdb:tv:0",
            "tmdb:movie:0",
            "tmdb:movie:18446744073709551615",
        ] {
            assert_eq!(MarkKey::parse(bad), None, "{bad}");
        }
        let mut mark = Mark {
            key: "tmdb:tv:1399".into(),
            what: RATING.into(),
            value: 8,
            at_ms: 1,
            changed_ms: 1,
        };
        assert_eq!(mark.invalid(), None);
        // A kind from a later version is kept for the devices that know it.
        mark.what = "mood".into();
        assert_eq!(mark.invalid(), None);
        mark.what = "a b".into();
        assert_eq!(mark.invalid(), Some("bad mark kind"));
        mark.what = RATING.into();
        mark.changed_ms = i64::MAX;
        assert_eq!(mark.invalid(), Some("bad mark time"));
    }

    #[test]
    fn malformed_changes_are_named() {
        let mut change = progress(0, 0, 1, false);
        assert_eq!(change.invalid(), None);
        change.op = "a b".into();
        assert_eq!(change.invalid(), Some("bad operation ID"));
        change.op = "x".into();
        change.key = "movie:1".into();
        assert_eq!(change.invalid(), Some("bad work key"));
        let bad = reset(0, 0, true);
        assert_eq!(bad.invalid(), Some("a reset needs a new generation"));
    }

    #[test]
    fn messages_use_tagged_json() {
        let json = serde_json::to_string(&reset(3, 2, false)).unwrap();
        assert!(
            json.contains(r#""action":{"type":"reset","watched":false}"#),
            "{json}"
        );
        let outcome: Outcome =
            serde_json::from_str(r#"{"type":"invalid","reason":"bad work key"}"#).unwrap();
        assert_eq!(
            outcome,
            Outcome::Invalid {
                reason: "bad work key".into()
            }
        );
    }
}
