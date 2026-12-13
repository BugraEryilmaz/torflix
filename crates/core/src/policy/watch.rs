//! Progress checkpoints and completion for one playback session.
//!
//! The player reports position samples about twice a second. `Watch` turns
//! them into checkpoints: every [`CHECKPOINT_INTERVAL`] of playback, and at
//! once after a pause, a confirmed seek, completion, stop or natural end.
//!
//! A title is complete when at least [`END_RUN`] seconds of uninterrupted
//! playback carry it into its final 5% or to its natural end. Seeking into
//! the credits alone never completes it.

/// Seconds between checkpoints during playback.
pub const CHECKPOINT_INTERVAL: f64 = 10.;
/// The fraction of the duration that playback must cross to complete.
pub const COMPLETE_AT: f64 = 0.95;
/// Seconds of uninterrupted playback a run needs before it can complete.
pub const END_RUN: f64 = 5.;
/// Allowed difference between media time and the clock before a jump counts
/// as a seek. Samples can arrive late, but never run ahead by this much.
const SLACK: f64 = 1.5;

/// One player observation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Monotonic seconds when the player took the sample.
    pub clock: f64,
    /// Media position in seconds, as confirmed by the player.
    pub time: f64,
    pub duration: Option<f64>,
    pub paused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Interval,
    Pause,
    Seek,
    Completed,
    Stopped,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The player reached the end of the file.
    Natural,
    /// The viewer stopped, switched profile or quit.
    Stopped,
}

/// What to persist. After completion the resume position is zero, so the
/// next play starts from the beginning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub completed: bool,
    pub reason: Reason,
}

#[derive(Debug, Default)]
pub struct Watch {
    last: Option<Sample>,
    duration: Option<f64>,
    /// Media position where the current uninterrupted playback began.
    run_start: f64,
    /// Seconds played since then.
    run_played: f64,
    /// Unpaused clock seconds since then, the most `run_played` can be.
    run_clock: f64,
    saved_clock: f64,
    completed: bool,
}

fn millis(seconds: f64) -> u64 {
    (seconds.max(0.) * 1000.).round() as u64
}

impl Watch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn completed(&self) -> bool {
        self.completed
    }

    /// The viewer asked for a seek. The run starts over even if the samples
    /// show only a short jump, as when the seek stops at the end.
    pub fn seeked(&mut self) {
        if let Some(last) = self.last {
            self.run_start = last.time;
        }
        self.run_played = 0.;
        self.run_clock = 0.;
    }

    pub fn observe(&mut self, sample: Sample) -> Option<Checkpoint> {
        if !sample.time.is_finite() || sample.time < 0. || !sample.clock.is_finite() {
            return None;
        }
        if let Some(duration) = sample.duration.filter(|d| d.is_finite() && *d > 0.) {
            self.duration = Some(duration);
        }
        let Some(last) = self.last.replace(sample) else {
            // The first confirmed position, which may be a resume point.
            self.run_start = sample.time;
            self.saved_clock = sample.clock;
            return None;
        };
        let elapsed = (sample.clock - last.clock).max(0.);
        let moved = sample.time - last.time;
        if !(-0.25..=elapsed + SLACK).contains(&moved) {
            self.run_start = sample.time;
            self.run_played = 0.;
            self.run_clock = 0.;
            return Some(self.checkpoint(Reason::Seek));
        }
        // A short jump, such as a seek clamped at the end, passes as
        // playback, but only time that really passed counts as watched.
        if !last.paused {
            self.run_clock += elapsed;
        }
        self.run_played = (self.run_played + moved.max(0.)).min(self.run_clock);
        if !self.completed
            && let Some(duration) = self.duration
        {
            let threshold = duration * COMPLETE_AT;
            if self.run_start < threshold
                && self.run_start + self.run_played >= threshold
                && self.run_played >= END_RUN
            {
                self.completed = true;
                return Some(self.checkpoint(Reason::Completed));
            }
        }
        if sample.paused && !last.paused {
            return Some(self.checkpoint(Reason::Pause));
        }
        if !sample.paused && sample.clock - self.saved_clock >= CHECKPOINT_INTERVAL {
            return Some(self.checkpoint(Reason::Interval));
        }
        None
    }

    /// The final checkpoint. `None` if the player never confirmed a position.
    /// A natural end that completes the title reports `Completed`.
    pub fn finish(&mut self, end: End) -> Option<Checkpoint> {
        self.last?;
        let reason = match end {
            End::Natural if self.completed => Reason::Ended,
            End::Natural => {
                if self.run_played >= END_RUN || self.run_start <= 1. {
                    self.completed = true;
                    Reason::Completed
                } else {
                    Reason::Ended
                }
            }
            End::Stopped => Reason::Stopped,
        };
        let mut checkpoint = self.checkpoint(reason);
        if reason == Reason::Ended
            && !self.completed
            && let Some(duration) = self.duration
        {
            // Resuming at the very end would end again at once, so resume
            // with enough left to finish the title by watching it.
            checkpoint.position_ms = checkpoint.position_ms.min(millis(duration - END_RUN - 1.));
        }
        Some(checkpoint)
    }

    fn checkpoint(&mut self, reason: Reason) -> Checkpoint {
        let last = self.last.expect("checkpoints follow a sample");
        self.saved_clock = last.clock;
        Checkpoint {
            position_ms: if self.completed { 0 } else { millis(last.time) },
            duration_ms: self.duration.map(millis),
            completed: self.completed,
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays from `from` to `to` in half-second samples, starting at `clock`.
    fn play(watch: &mut Watch, clock: &mut f64, from: f64, to: f64) -> Vec<Checkpoint> {
        play_in(watch, clock, from, to, 100.)
    }

    fn play_in(
        watch: &mut Watch,
        clock: &mut f64,
        from: f64,
        to: f64,
        duration: f64,
    ) -> Vec<Checkpoint> {
        let mut out = Vec::new();
        let mut time = from;
        while time <= to + 1e-9 {
            out.extend(watch.observe(Sample {
                clock: *clock,
                time,
                duration: Some(duration),
                paused: false,
            }));
            time += 0.5;
            *clock += 0.5;
        }
        out
    }

    fn reasons(checkpoints: &[Checkpoint]) -> Vec<Reason> {
        checkpoints.iter().map(|c| c.reason).collect()
    }

    #[test]
    fn checkpoints_every_interval_while_playing() {
        let mut watch = Watch::new();
        let mut clock = 0.;
        let saved = play(&mut watch, &mut clock, 0., 35.);
        assert_eq!(reasons(&saved), [Reason::Interval; 3]);
        assert_eq!(saved[0].position_ms, 10_000);
        assert_eq!(saved[2].position_ms, 30_000);
        assert_eq!(saved[0].duration_ms, Some(100_000));
    }

    #[test]
    fn pause_saves_at_once_and_waiting_saves_nothing_more() {
        let mut watch = Watch::new();
        let mut clock = 0.;
        play(&mut watch, &mut clock, 0., 4.);
        let paused = |clock| Sample {
            clock,
            time: 4.,
            duration: Some(100.),
            paused: true,
        };
        let saved = watch.observe(paused(clock)).unwrap();
        assert_eq!((saved.reason, saved.position_ms), (Reason::Pause, 4000));
        for i in 1..100 {
            assert_eq!(watch.observe(paused(clock + i as f64)), None);
        }
    }

    #[test]
    fn a_confirmed_seek_saves_the_new_position() {
        let mut watch = Watch::new();
        let mut clock = 0.;
        play(&mut watch, &mut clock, 0., 3.);
        let saved = play(&mut watch, &mut clock, 13.5, 14.);
        assert_eq!(saved.len(), 1);
        assert_eq!(
            (saved[0].reason, saved[0].position_ms),
            (Reason::Seek, 13_500)
        );
        // Seeking backwards too.
        let saved = play(&mut watch, &mut clock, 2., 2.);
        assert_eq!(
            (saved[0].reason, saved[0].position_ms),
            (Reason::Seek, 2000)
        );
    }

    #[test]
    fn late_samples_are_not_seeks() {
        let mut watch = Watch::new();
        for (clock, time) in [(0., 0.), (1.4, 0.5), (1.5, 1.), (1.6, 1.5), (2.0, 2.0)] {
            assert_eq!(
                watch.observe(Sample {
                    clock,
                    time,
                    duration: None,
                    paused: false
                }),
                None
            );
        }
    }

    #[test]
    fn playing_into_the_final_five_percent_completes() {
        let mut watch = Watch::new();
        let mut clock = 0.;
        play(&mut watch, &mut clock, 90., 94.5);
        let saved = play(&mut watch, &mut clock, 95., 96.);
        assert_eq!(reasons(&saved), [Reason::Completed]);
        assert_eq!(saved[0].position_ms, 0, "the next play starts over");
        assert!(watch.completed());
        let end = watch.finish(End::Stopped).unwrap();
        assert!(end.completed);
    }

    #[test]
    fn seeking_to_the_credits_alone_never_completes() {
        let mut watch = Watch::new();
        let mut clock = 0.;
        play(&mut watch, &mut clock, 0., 20.);
        let saved = play(&mut watch, &mut clock, 97., 99.);
        assert_eq!(reasons(&saved), [Reason::Seek]);
        assert!(!watch.completed());
        let end = watch.finish(End::Stopped).unwrap();
        assert!(!end.completed);
        assert_eq!(end.position_ms, 99_000);
        // Nor does running out the last few seconds after that seek.
        let mut watch = Watch::new();
        play(&mut watch, &mut clock, 0., 20.);
        play(&mut watch, &mut clock, 97., 100.);
        let end = watch.finish(End::Natural).unwrap();
        assert!(!end.completed);
        // It resumes far enough from the end to finish by watching.
        assert_eq!(end.position_ms, 94_000);
        let mut watch = Watch::new();
        play(&mut watch, &mut clock, 94., 100.);
        assert!(watch.finish(End::Natural).unwrap().completed);
    }

    #[test]
    fn a_short_seek_to_the_end_is_not_credited_as_watching() {
        let at = |clock, time, paused| Sample {
            clock,
            time,
            duration: Some(20.),
            paused,
        };
        // Resumed paused just short of 95%, then seeked to the end.
        let mut watch = Watch::new();
        watch.observe(at(0., 18.92, true));
        watch.observe(at(0.5, 18.92, true));
        assert_eq!(watch.observe(at(0.6, 20., true)), None);
        let end = watch.finish(End::Natural).unwrap();
        assert!(!end.completed);
        assert_eq!(end.position_ms, 14_000);
        // A seek the viewer asked for starts a new run, so the half second
        // before a pause does not pay for the jump either.
        let mut watch = Watch::new();
        let mut clock = 0.;
        play_in(&mut watch, &mut clock, 14.25, 18.75, 20.);
        watch.observe(at(5., 18.75, true));
        watch.seeked();
        assert_eq!(watch.observe(at(5.1, 20., true)), None);
        assert!(!watch.finish(End::Natural).unwrap().completed);
        // Half a second of stalled playback does not pay for the jump either.
        let mut watch = Watch::new();
        watch.observe(at(0., 18.92, false));
        watch.observe(at(0.5, 18.92, true));
        assert_eq!(watch.observe(at(0.6, 20., true)), None);
        assert!(!watch.finish(End::Natural).unwrap().completed);
        // Resumed in the credits, 4.25 s played, then the last 1.25 s skipped.
        let mut watch = Watch::new();
        let mut clock = 0.;
        play_in(&mut watch, &mut clock, 114.5, 118.75, 120.);
        watch.observe(Sample {
            clock: clock - 0.45,
            time: 120.,
            duration: Some(120.),
            paused: false,
        });
        assert!(!watch.finish(End::Natural).unwrap().completed);
    }

    #[test]
    fn a_resumed_session_crosses_the_threshold() {
        // Resuming at 94% is a start position, not a seek, and completes
        // once the run has played END_RUN seconds.
        let mut watch = Watch::new();
        let mut clock = 0.;
        let saved = play(&mut watch, &mut clock, 94., 99.);
        assert_eq!(reasons(&saved), [Reason::Completed]);
        assert!(watch.completed());
        // But resuming inside the final 5% needs a natural end.
        let mut watch = Watch::new();
        play_in(&mut watch, &mut clock, 960., 999., 1000.);
        assert!(!watch.completed());
        play_in(&mut watch, &mut clock, 999.5, 1000., 1000.);
        assert!(watch.finish(End::Natural).unwrap().completed);
    }

    #[test]
    fn natural_end_of_a_short_clip_completes() {
        let mut watch = Watch::new();
        for (clock, time) in [(0., 0.), (0.5, 0.5), (1., 1.)] {
            watch.observe(Sample {
                clock,
                time,
                duration: None,
                paused: false,
            });
        }
        assert!(watch.finish(End::Natural).unwrap().completed);
    }

    #[test]
    fn nothing_to_save_without_a_sample() {
        assert_eq!(Watch::new().finish(End::Stopped), None);
        let mut watch = Watch::new();
        let bad = Sample {
            clock: 0.,
            time: f64::NAN,
            duration: None,
            paused: false,
        };
        assert_eq!(watch.observe(bad), None);
        assert_eq!(watch.finish(End::Natural), None);
    }
}
