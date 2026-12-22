//! Where an episode's intro and end credits are. The file's own chapters
//! know best; times looked up online are for one cut of the episode, which
//! may not be this one, so both have to make sense in the file that plays.

/// A stretch of the file: where it starts and ends, in seconds.
pub type Span = (f64, f64);

/// The next episode is offered over this many final seconds of an episode
/// nothing is known about: where end credits usually run.
pub const CREDITS: f64 = 40.;

/// An intro is no shorter and no longer than this, in seconds.
const INTRO: std::ops::RangeInclusive<f64> = 5. ..=240.;

/// The intro of a file `duration` seconds long: the one its chapters name,
/// or else the one that was looked up. An intro is in the first half.
pub fn intro(chapter: Option<Span>, found: Option<Span>, duration: f64) -> Option<Span> {
    [chapter, found]
        .into_iter()
        .flatten()
        .find(|(from, to)| *from >= 0. && *to <= duration / 2. && INTRO.contains(&(to - from)))
}

/// How long before the end of a file `duration` seconds long its end credits
/// start: where its chapters say, or else where they were looked up, or else
/// its last seconds, which in a short episode are its last quarter.
pub fn credits(chapter: Option<f64>, found: Option<f64>, duration: f64) -> f64 {
    known_credits(chapter, found, duration).unwrap_or(CREDITS.min(duration / 4.))
}

/// The same, or None when neither says so in a way that makes sense.
pub fn known_credits(chapter: Option<f64>, found: Option<f64>, duration: f64) -> Option<f64> {
    [chapter, found]
        .into_iter()
        .flatten()
        .map(|at| duration - at)
        .find(|left| *left > 5. && *left < duration / 2.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_own_chapters_come_before_what_was_looked_up() {
        let (chapter, found) = (Some((60., 150.)), Some((62., 140.)));
        assert_eq!(intro(chapter, found, 1500.), chapter);
        assert_eq!(intro(None, found, 1500.), found);
        assert_eq!(intro(None, None, 1500.), None);
        assert_eq!(credits(Some(1400.), Some(1380.), 1500.), 100.);
        assert_eq!(credits(None, Some(1380.), 1500.), 120.);
    }

    /// Times that cannot be this file's are passed over for the next best.
    #[test]
    fn times_that_do_not_fit_the_file_are_passed_over() {
        // A chapter called Intro that is the whole first act.
        assert_eq!(intro(Some((0., 600.)), None, 1500.), None);
        assert_eq!(
            intro(Some((0., 600.)), Some((60., 150.)), 1500.),
            Some((60., 150.))
        );
        assert_eq!(intro(None, Some((60., 62.)), 1500.), None, "too short");
        assert_eq!(intro(None, Some((900., 960.)), 1500.), None, "too late");
        assert_eq!(intro(None, Some((-5., 60.)), 1500.), None);
        assert_eq!(intro(None, Some((f64::NAN, 60.)), 1500.), None);
        // Credits past the end of a shorter cut, or in its first half.
        assert_eq!(credits(None, Some(1600.), 1500.), CREDITS);
        assert_eq!(credits(Some(300.), None, 1500.), CREDITS);
        assert_eq!(credits(Some(300.), Some(1400.), 1500.), 100.);
        // Nothing known: the last seconds, a short episode's last quarter.
        assert_eq!(credits(None, None, 1500.), 40.);
        assert_eq!(credits(None, None, 60.), 15.);
    }
}
