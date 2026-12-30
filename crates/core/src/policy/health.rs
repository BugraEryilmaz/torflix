//! Provider health: what the last calls to each provider did, and how long
//! to leave a failing one alone. A provider in its cooldown is skipped and
//! reported, so one slow or broken provider never holds up a search.

use serde::{Deserialize, Serialize};

/// How a call ended, in the terms health needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Ok,
    /// Wrong or missing key. No retry helps until Settings change.
    Unauthorized,
    /// The provider asked to wait this many seconds, if it said.
    RateLimited(Option<u64>),
    /// Network, server or parse failure.
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Health {
    pub provider: String,
    /// Unix milliseconds of the last success.
    pub ok_ms: Option<i64>,
    pub failure: Option<String>,
    pub failure_ms: Option<i64>,
    /// Failures since the last success.
    pub failures: u32,
    /// Skip the provider until then.
    pub cooldown_until_ms: Option<i64>,
    /// How long its answers take, in milliseconds: the slowest lately. A
    /// slow answer is remembered, and fades as faster ones follow.
    pub answer_ms: Option<i64>,
}

const FIRST_COOLDOWN_MS: i64 = 30_000;
const MAX_COOLDOWN_MS: i64 = 30 * 60_000;

impl Health {
    pub fn new(provider: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            ..Default::default()
        }
    }

    /// Record a call that ended at `now_ms`.
    pub fn record(&mut self, outcome: &Outcome, now_ms: i64) {
        match outcome {
            Outcome::Ok => {
                self.ok_ms = Some(now_ms);
                self.failures = 0;
                self.cooldown_until_ms = None;
            }
            failed => {
                self.failures = self.failures.saturating_add(1);
                self.failure_ms = Some(now_ms);
                let (text, wait) = match failed {
                    Outcome::Unauthorized => (
                        "The key was refused. Check it in Settings.".to_owned(),
                        MAX_COOLDOWN_MS,
                    ),
                    Outcome::RateLimited(seconds) => (
                        "Too many requests".to_owned(),
                        seconds.map_or(FIRST_COOLDOWN_MS, |s| (s as i64).saturating_mul(1000)),
                    ),
                    Outcome::Failed(why) => (why.clone(), backoff(self.failures)),
                    Outcome::Ok => unreachable!(),
                };
                self.failure = Some(text);
                self.cooldown_until_ms = Some(now_ms.saturating_add(wait.min(MAX_COOLDOWN_MS)));
            }
        }
    }

    /// Record how long an answer took. A slow one is remembered: each
    /// faster answer after it takes a quarter off what is remembered, so a
    /// provider that is slow whenever it has to look is known as slow, and
    /// one that had a bad moment is not for long.
    pub fn answered(&mut self, elapsed_ms: i64) {
        let remembered = self.answer_ms.map_or(0, |ms| ms - ms / 4);
        self.answer_ms = Some(elapsed_ms.max(remembered));
    }

    /// Whether the provider should be skipped at `now_ms`.
    pub fn cooling(&self, now_ms: i64) -> bool {
        self.cooldown_until_ms.is_some_and(|until| now_ms < until)
    }

    /// One line for Settings and the source picker.
    pub fn describe(&self, now_ms: i64) -> String {
        match (&self.failure, self.failures) {
            (Some(failure), n) if n > 0 => {
                let wait = self
                    .cooldown_until_ms
                    .map(|until| (until - now_ms).max(0) / 1000)
                    .filter(|s| *s > 0);
                match wait {
                    Some(s) => format!("{failure}. Trying again in {} s.", s),
                    None if n == 1 => format!("{failure}. Failed once."),
                    None => format!("{failure}. Failed {n} times in a row."),
                }
            }
            _ if self.ok_ms.is_some() => "Working".into(),
            _ => "Not used yet".into(),
        }
    }
}

/// 30 s after the first failure, doubling to 30 min.
fn backoff(failures: u32) -> i64 {
    FIRST_COOLDOWN_MS
        .saturating_mul(1 << failures.saturating_sub(1).min(16))
        .min(MAX_COOLDOWN_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_back_off_and_success_resets() {
        let mut h = Health::new("archive");
        h.record(&Outcome::Failed("HTTP 500".into()), 0);
        assert!(h.cooling(29_999));
        assert!(!h.cooling(30_000));
        h.record(&Outcome::Failed("HTTP 500".into()), 30_000);
        assert_eq!(h.cooldown_until_ms, Some(90_000));
        assert!(h.describe(30_000).contains("Trying again in 60 s"));
        for i in 0..20 {
            h.record(&Outcome::Failed("timeout".into()), i);
        }
        assert_eq!(h.cooldown_until_ms, Some(19 + MAX_COOLDOWN_MS));
        h.record(&Outcome::Ok, 100);
        assert!(!h.cooling(101));
        assert_eq!(h.failures, 0);
        assert_eq!(h.describe(101), "Working");
    }

    #[test]
    fn a_slow_answer_is_remembered_and_fades() {
        let mut h = Health::new("torznab:slow");
        assert_eq!(h.answer_ms, None);
        h.answered(300);
        assert_eq!(h.answer_ms, Some(300));
        // One slow answer is remembered over the quick ones after it,
        h.answered(10_000);
        h.answered(0);
        assert_eq!(h.answer_ms, Some(7_500));
        // less each time,
        h.answered(0);
        h.answered(0);
        h.answered(0);
        assert_eq!(h.answer_ms, Some(3_165));
        // and a slower one replaces what is remembered at once.
        h.answered(9_000);
        assert_eq!(h.answer_ms, Some(9_000));
        // A failure says nothing of how long answers take.
        h.record(&Outcome::Failed("timeout".into()), 0);
        assert_eq!(h.answer_ms, Some(9_000));
    }

    #[test]
    fn rate_limits_and_keys() {
        let mut h = Health::new("torznab");
        h.record(&Outcome::RateLimited(Some(5)), 0);
        assert_eq!(h.cooldown_until_ms, Some(5_000));
        h.record(&Outcome::Unauthorized, 0);
        assert!(h.describe(0).contains("Settings"));
        assert!(h.cooling(MAX_COOLDOWN_MS - 1));
        assert_eq!(Health::new("x").describe(0), "Not used yet");
    }
}
