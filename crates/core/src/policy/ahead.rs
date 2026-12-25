//! The episode after the one that plays: when in an episode it is looked for
//! and its opening fetched, and when the playing one can spare the line.

/// The next episode is looked for once this much of the one that plays is
/// behind the viewer. Half of a short episode leaves ten minutes before its
/// credits, and a search and a start take one or two on a usual line.
const BEHIND: f64 = 0.5;
/// ... and once the viewer has watched this many seconds in this sitting, or
/// half of what was left when it began if that is less. Opening an episode
/// where it was left, or skipping through it, is not watching it.
const WATCHED: f64 = 180.;
/// Two positions further apart than this many seconds are a seek.
const SEEK: f64 = 5.;

/// How far one sitting with an episode has come.
#[derive(Clone, Debug, Default)]
pub struct Sitting {
    last: Option<f64>,
    watched: f64,
    /// What was left of the episode when the sitting began.
    left: Option<f64>,
    due: bool,
}

impl Sitting {
    /// The episode plays at `time` of `duration` seconds. Whether it is time
    /// to look for the next one, from then on for the rest of the sitting.
    pub fn observe(&mut self, time: f64, duration: f64) -> bool {
        let left = *self.left.get_or_insert((duration - time).max(0.));
        let step = time - self.last.replace(time).unwrap_or(time);
        if (0. ..=SEEK).contains(&step) {
            self.watched += step;
        }
        self.due |=
            duration > 0. && time >= duration * BEHIND && self.watched >= WATCHED.min(left / 2.);
        self.due
    }
}

/// The player is comfortably ahead with this many seconds buffered.
const COMFORT: f64 = 45.;
/// Below this many it needs the whole line again, or below half of what it
/// had when the line was shared, if its buffer holds less.
const SHORT: f64 = 20.;

/// Whether the playing episode can spare the line, from what the player has
/// buffered ahead of the picture.
#[derive(Clone, Debug, Default)]
pub struct Spare {
    /// What was buffered when the line was last shared.
    from: Option<f64>,
}

impl Spare {
    /// `ahead` seconds are buffered of the `left` seconds the episode still
    /// has. `full` says the player reads no further ahead for now.
    pub fn observe(&mut self, ahead: f64, left: f64, full: bool) -> bool {
        if ahead + 1. >= left {
            // All the rest of it is here: it needs nothing more.
            self.from.get_or_insert(COMFORT);
            return true;
        }
        match self.from {
            Some(from) if ahead < SHORT.min(from / 2.) => self.from = None,
            None if ahead >= COMFORT || (full && ahead > 0.) => self.from = Some(ahead),
            _ => {}
        }
        self.from.is_some()
    }

    /// The player waits for data, or its position is not known.
    pub fn lost(&mut self) {
        self.from = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Play from `from` to `to` in steps of half a second, and return where
    /// the next episode was due.
    fn play(sitting: &mut Sitting, from: f64, to: f64, duration: f64) -> Option<f64> {
        let steps = ((to - from) * 2.) as usize;
        (0..=steps)
            .map(|i| from + i as f64 / 2.)
            .find(|at| sitting.observe(*at, duration))
    }

    #[test]
    fn the_next_one_is_looked_for_halfway() {
        let due = |minutes: f64| play(&mut Sitting::default(), 0., minutes * 60., minutes * 60.);
        assert_eq!(due(22.), Some(660.));
        assert_eq!(due(45.), Some(1350.));
        // A very short one too.
        assert_eq!(due(4.), Some(120.));
    }

    #[test]
    fn a_look_into_an_episode_does_not_count() {
        // Opened and left after a minute.
        assert_eq!(play(&mut Sitting::default(), 0., 60., 2700.), None);
        // Resumed late and left after a minute.
        assert_eq!(play(&mut Sitting::default(), 1800., 1860., 2700.), None);
        // Skipped through to its last minutes.
        let mut skipped = Sitting::default();
        for at in 0..40 {
            assert!(!skipped.observe(f64::from(at) * 60., 2700.));
        }
        // Watching on from there counts.
        assert!(play(&mut skipped, 2340., 2700., 2700.).is_some());
        // Resumed late and watched on.
        assert_eq!(
            play(&mut Sitting::default(), 1800., 2700., 2700.),
            Some(1980.)
        );
        // With two minutes left, one is enough.
        assert_eq!(
            play(&mut Sitting::default(), 2580., 2700., 2700.),
            Some(2640.)
        );
    }

    #[test]
    fn it_stays_due_after_a_seek_back() {
        let mut sitting = Sitting::default();
        assert!(play(&mut sitting, 0., 700., 1320.).is_some());
        assert!(sitting.observe(10., 1320.));
    }

    #[test]
    fn the_line_is_shared_only_while_the_player_is_well_ahead() {
        let mut spare = Spare::default();
        assert!(!spare.observe(30., 1000., false));
        assert!(spare.observe(45., 1000., false));
        // It may shrink a while before the line is taken back,
        assert!(spare.observe(20., 990., false));
        assert!(!spare.observe(19.5, 980., false));
        // and is shared again only once it is well ahead again.
        assert!(!spare.observe(30., 970., false));
        assert!(spare.observe(46., 960., false));
        spare.lost();
        assert!(!spare.observe(44., 950., false));
    }

    #[test]
    fn a_heavy_file_fills_the_buffer_with_few_seconds() {
        let mut spare = Spare::default();
        assert!(!spare.observe(9., 1000., false));
        assert!(spare.observe(10., 1000., true));
        assert!(spare.observe(5., 1000., false));
        assert!(!spare.observe(4.9, 1000., false));
    }

    #[test]
    fn an_episode_that_is_all_here_needs_nothing() {
        let mut spare = Spare::default();
        assert!(!spare.observe(12., 40., false));
        assert!(spare.observe(30., 30.5, true));
        assert!(spare.observe(2., 2., true));
    }
}
