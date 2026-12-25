//! What each thing that speaks for a series is worth.

use serde::{Deserialize, Serialize};

/// How much each thing counts. The values are what did best on people kept
/// for choosing them; see docs/recommendations.md for how they were chosen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weights {
    /// The model's opinion of the series it knows.
    pub model: f32,
    /// Being about what a whole interest is about.
    pub about: f32,
    /// The same for what was watched lately.
    pub lately: f32,
    /// Makers, cast, genres, terms, language, country and time.
    pub facts: f32,
    /// Being high on the lists of titles related to the history, for whoever
    /// has no model. Not being listed costs nothing.
    pub listed: f32,
    /// How much less that counts for one that is like nothing liked.
    pub apart: f32,
    /// The same for one that is of no finer kind of anything liked either.
    pub strange: f32,
    /// How well it is liked, and how much it is looked at.
    pub liked: f32,
    pub fame: f32,
    /// Being thought poor by most, which is seldom one to begin with.
    pub poor: f32,
    /// Being in a language, a form and of a time the viewer watches.
    pub habit: f32,
    /// Being about what was disliked.
    pub against: f32,
    /// Being more like something disliked than like anything liked, and being
    /// of genres disliked on the whole.
    pub dislike: f32,
    pub genres: f32,
    /// On the first shelf: being of no genre the viewer watches.
    pub foreign: f32,
    /// There: being of the finer kinds of what was liked, or of none of them.
    pub finer: f32,
    /// There: being the next part of a story whose last part was liked.
    pub next: f32,
    /// How much of the opinion the model would likely have is believed for a
    /// series it does not know. At 1 not being known costs nothing.
    pub guess: f32,
    /// Being like a series already on the shelf, and sharing a maker or lead
    /// with one there, for each of them.
    pub alike: f32,
    pub people: f32,
    /// Being of a genre that has more of a shelf beside the first than of the
    /// history.
    pub mixed: f32,
    /// Being of the same line as one already there, such as another "Planet
    /// Earth".
    pub line: f32,
    /// On the shelves beside the first, where less is known of what there
    /// is: how well liked and known it is, and being what is watched.
    pub worthy: f32,
    pub usual: f32,
    /// There too: being much like some titles of the history, and being of the
    /// genres the viewer watches.
    pub close: f32,
    pub kind: f32,
    /// There too: being more like this viewer's history than like what
    /// everybody looks at.
    pub own: f32,
    /// Having been shown for a day without being opened.
    pub shown: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            model: 1.,
            about: 0.1,
            lately: 0.1,
            facts: 0.03,
            listed: 8.,
            apart: 0.1,
            strange: 0.15,
            liked: 0.05,
            fame: 0.03,
            poor: 2.,
            habit: 0.05,
            against: 0.1,
            dislike: 0.2,
            genres: 0.5,
            foreign: 2.5,
            finer: 0.35,
            next: 0.25,
            guess: 1.,
            alike: 0.2,
            people: 0.1,
            mixed: 1.5,
            line: 1.,
            worthy: 0.5,
            usual: 0.5,
            close: 0.4,
            kind: 1.,
            own: 4.,
            shown: 0.03,
        }
    }
}
