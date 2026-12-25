//! Finer kinds than genres, of the titles most people know: "The Sopranos"
//! and "CSI" are both crime dramas, and nobody means the one by the other.
//! They were sorted by hand, in `tools/recommender/kinds.txt`, and films and
//! series are of the same ones. Of any other title nothing is said here.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;
use torflix_core::policy::suggest::Key;

use crate::story;

/// A kind by its place among all.
pub(crate) type Kind = u16;

#[derive(Deserialize)]
struct Written {
    /// As said of one title: "Mob story".
    name: String,
    /// It says little by itself: two quiet dramas can be very different.
    vague: bool,
    /// What is known for this above all, what is known for it next, and what
    /// is of it as well.
    first: Vec<serde_json::Value>,
    second: Vec<serde_json::Value>,
    more: Vec<serde_json::Value>,
}

/// Of so many kinds, the first ones, a title is known for. A card says no
/// other: "The Batman" has a detective in it, and "Knives Out" is not like it.
const KNOWN_FOR: usize = 2;
/// How much less a title belongs on the shelf of one it is only like by the
/// second thing that one is known for.
pub(crate) const ASIDE: f32 = 0.4;

struct Kinds {
    all: Vec<Written>,
    of: HashMap<Key, Vec<Kind>>,
}

fn kinds() -> &'static Kinds {
    static KINDS: OnceLock<Kinds> = OnceLock::new();
    KINDS.get_or_init(|| {
        let all: Vec<Written> =
            serde_json::from_str(include_str!("kinds.json")).expect("the kinds are valid");
        let mut of: HashMap<Key, Vec<Kind>> = HashMap::new();
        let places: [fn(&Written) -> &Vec<serde_json::Value>; 3] =
            [|k| &k.first, |k| &k.second, |k| &k.more];
        for place in places {
            for (kind, written) in (0..).zip(&all) {
                for key in place(written).iter().filter_map(story::key) {
                    of.entry(key).or_default().push(kind);
                }
            }
        }
        Kinds { all, of }
    })
}

/// Of what kinds a title is, what it is known for first. None where nobody
/// said.
pub(crate) fn of(key: Key) -> &'static [Kind] {
    kinds().of.get(&key).map_or(&[], |own| &own[..])
}

/// A kind as said of one title: "Mob story".
pub(crate) fn name(kind: Kind) -> &'static str {
    &kinds().all[usize::from(kind)].name
}

pub(crate) fn is_vague(kind: Kind) -> bool {
    kinds().all[usize::from(kind)].vague
}

/// The kinds that both titles are of.
fn both<'a>(a: &'a [Kind], b: &'a [Kind]) -> impl Iterator<Item = Kind> + 'a {
    a.iter().copied().filter(|kind| b.contains(kind))
}

/// What a title is known for, of all kinds it is of.
pub(crate) fn known_for(kinds: &[Kind]) -> &[Kind] {
    &kinds[..kinds.len().min(KNOWN_FOR)]
}

/// The kinds that both titles are known for, and one of them before all else.
/// What is only the second thing to say of either makes no likeness: there is
/// love in "Friends" and crime in "The Big Easy". Before all else is as well
/// what comes after one that says little by itself: "Toy Story" is an animated
/// adventure, and that of unlikely friends.
fn both_first<'a>(a: &'a [Kind], b: &'a [Kind]) -> impl Iterator<Item = Kind> + 'a {
    let told = |own: &'a [Kind]| known_for(own).iter().find(|kind| !is_vague(**kind));
    let first = [a.first(), b.first(), told(a), told(b)];
    // What says little is only something in common where it is that of both.
    let alike = is_known_alike(a, b);
    both(known_for(a), known_for(b)).filter(move |kind| match is_vague(*kind) {
        true => alike && a.first() == Some(kind),
        false => first.contains(&Some(kind)),
    })
}

/// Whether a kind is what both titles are known for before all else, and not
/// one of them alone.
fn is_first_of_both(a: &[Kind], b: &[Kind], kind: Kind) -> bool {
    let first = |own: &[Kind]| match own {
        [one, ..] if *one == kind => true,
        [one, two, ..] => is_vague(*one) && *two == kind,
        _ => false,
    };
    first(a) && first(b)
}

/// Whether a card may call two titles alike, as far as their kinds go. "Suits"
/// is about lawyers and hardly ever in court: of what is the first thing to say
/// of one of them only a judge found every fifth card misleading.
pub(crate) fn is_worth_saying(a: &[Kind], b: &[Kind]) -> bool {
    /// Of two that are this for want of a better word every fifth pair had
    /// nothing else in common.
    const NOTHING: [&str; 3] = ["Absurd comedy", "Offbeat comedy-drama", "Quiet drama"];
    let says = |kind: &Kind| !is_vague(*kind) || !NOTHING.contains(&name(*kind));
    let mut both = both_first(a, b).filter(says);
    !common(a, b).known || both.any(|kind| is_first_of_both(a, b, kind))
}

/// What the kinds of two titles have in common.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Common {
    /// How many telling ones both are known for, one of them before all else,
    /// and how many there are besides.
    pub telling: usize,
    pub vague: usize,
    /// Whether it is known of both what they are.
    pub known: bool,
}

pub(crate) fn common(a: &[Kind], b: &[Kind]) -> Common {
    let known = !a.is_empty() && !b.is_empty();
    let shared = both(a, b).count();
    // So it is of most, and hundreds of thousands of pairs are looked at.
    if shared == 0 {
        return Common {
            known,
            ..Common::default()
        };
    }
    let telling = both_first(a, b).filter(|kind| !is_vague(*kind));
    let telling = telling.count();
    Common {
        telling,
        vague: shared - telling,
        known,
    }
}

impl Common {
    /// How much this says that the two are alike, or below zero that they are
    /// not: `one` for a telling kind, `some` for a vague one, `none` where
    /// they share nothing. A second one says less than the first.
    pub fn says(&self, one: f32, some: f32, none: f32) -> f32 {
        if self.none() {
            return -none;
        }
        let telling = [0., one, one + 0.25][self.telling.min(2)];
        telling + some * self.vague.min(2) as f32
    }

    /// Whether it is known that they share nothing.
    pub fn none(&self) -> bool {
        self.known && !self.any()
    }

    pub fn any(&self) -> bool {
        self.telling + self.vague > 0
    }
}

/// Whether another title is of the kind that one is known for first of all.
/// "Noir" is not what whoever asks for more like "The Batman" means. Of one that
/// says little by itself the other must be before all else too, or they share
/// more than that: "Inception" is no heist film for whoever looks for its like.
pub(crate) fn is_first(of: &[Kind], other: &[Kind]) -> bool {
    let Some(first) = of.first() else {
        return true;
    };
    match is_vague(*first) {
        false => known_for(other).contains(first),
        true => {
            let both = known_for(other).contains(first);
            is_known_alike(of, other) || both && common(of, other).telling > 0
        }
    }
}

/// Whether two titles are known for the same before all else.
fn is_known_alike(a: &[Kind], b: &[Kind]) -> bool {
    !a.is_empty() && a.first() == b.first()
}

/// Whether two titles that are sorted have something in common that they are
/// known for, and that tells something.
pub(crate) fn belongs(lead: &[Kind], other: &[Kind]) -> bool {
    common(lead, other).telling > 0 || is_known_alike(lead, other)
}

/// Whether another title may belong on a shelf of more like this one, by their
/// kinds: it is what this is known for first of all, or they share two kinds
/// that both are known for, or that one is before all else what this is known
/// for next. All but the first of these take a greater likeness, see [`ASIDE`]:
/// that there is faith in "Midnight Mass" as well as in "God Friended Me" makes
/// neither like the other.
pub(crate) fn keeps_to(lead: &[Kind], other: &[Kind]) -> bool {
    let next = other
        .first()
        .is_some_and(|first| !is_vague(*first) && known_for(lead).contains(first));
    is_first(lead, other) || common(lead, other).telling >= 2 || next
}

/// Whether a title is erotic, or for children, before all else.
pub(crate) fn is_for_few(kinds: &[Kind]) -> bool {
    const FEW: [&str; 4] = [
        "Cartoon comedy",
        "Children's comedy",
        "Erotic thriller",
        "Story for small children",
    ];
    kinds.first().is_some_and(|kind| FEW.contains(&name(*kind)))
}

/// Of what kind both of two titles are, as a card says it, by their genres
/// only where it is not known what they are: of two that are, and share
/// nothing they are known for, a genre says no more than that.
pub(crate) fn said_or(
    a: &[Kind],
    b: &[Kind],
    genre: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if common(a, b).known {
        return said(a, b);
    }
    // There are animals in "MythBusters", which is no nature documentary.
    genre().filter(|kind| {
        let own = [a, b].into_iter().find(|own| !own.is_empty());
        let Some(what) = kind.strip_suffix(" documentary") else {
            return true;
        };
        let what = what.to_lowercase();
        own.is_none_or(|own| {
            own.iter()
                .any(|kind| name(*kind).to_lowercase().contains(&what))
        })
    })
}

/// Of what kind both of two titles are, as a card says it.
pub(crate) fn said(a: &[Kind], b: &[Kind]) -> Option<String> {
    // What tells most, and then what both are known for most.
    let place = |kind: Kind| {
        let of = |own: &[Kind]| own.iter().position(|k| *k == kind).unwrap_or(KNOWN_FOR);
        let first = is_first_of_both(a, b, kind);
        (!first, is_vague(kind), of(a) + of(b))
    };
    let best = both_first(a, b).min_by_key(|kind| place(*kind));
    best.map(|kind| name(kind).to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use torflix_core::catalog::TitleKind;

    use super::*;

    const SOPRANOS: Key = (TitleKind::Series, 1398);
    const CSI: Key = (TitleKind::Series, 1431);
    const GODFATHER: Key = (TitleKind::Movie, 238);

    #[test]
    fn well_known_titles_are_of_finer_kinds() {
        let all = &kinds().all;
        let names: HashSet<&str> = all.iter().map(|kind| &kind.name[..]).collect();
        assert_eq!(names.len(), all.len(), "a kind is there once");
        let titles = |kind: &Written| kind.first.len() + kind.second.len() + kind.more.len();
        assert!(all.iter().all(|kind| titles(kind) > 0));
        assert!(kinds().of.len() > 4900);
        // Two crime dramas are not of one kind, and a film and a series can be.
        assert_eq!(common(of(SOPRANOS), of(CSI)).telling, 0);
        assert!(common(of(SOPRANOS), of(GODFATHER)).telling > 0);
        assert_eq!(
            said(of(SOPRANOS), of(GODFATHER)).as_deref(),
            Some("Mob story")
        );
        assert_eq!(of((TitleKind::Series, 999_999_999)), &[] as &[Kind]);
        // There is a detective in "The Batman", and it is known for more than
        // that; "Knives Out" is known for being one of these.
        let film = |id| of((TitleKind::Movie, id));
        assert_eq!(said(film(414_906), film(546_554)), None);
        assert_eq!(name(film(546_554)[0]), "Whodunit");
    }

    #[test]
    fn a_shelf_keeps_to_what_a_title_is_known_for() {
        let series = |id| of((TitleKind::Series, id));
        // "Midnight Mass" has faith in it, and is horror before that: what is
        // like it by that alone comes after what is like it.
        let (mass, friended) = (series(97_400), series(81_114));
        assert!(keeps_to(mass, friended) && !is_first(mass, friended));
        assert!(is_first(friended, friended));
        // Of "Heat" that is what follows robbers, and "The Sopranos" does not.
        let heat = of((TitleKind::Movie, 949));
        assert!(!keeps_to(heat, of(SOPRANOS)));
    }

    #[test]
    fn sharing_a_kind_speaks_for_a_likeness_and_sharing_none_against_it() {
        let says = |telling, vague, known| {
            let common = Common {
                telling,
                vague,
                known,
            };
            common.says(1., 0.4, 0.6)
        };
        assert_eq!(says(0, 0, false), 0., "nobody knows");
        assert_eq!(says(0, 0, true), -0.6);
        assert_eq!(says(1, 0, true), 1.);
        assert_eq!(says(3, 0, true), 1.25);
        assert_eq!(says(0, 1, true), 0.4);
        assert_eq!(says(0, 5, true), 0.8);
    }
}
