//! The words a series is described with: one list, used by whoever writes
//! descriptions, by the index, and by the reasons Home gives.

/// Changes when a term is taken out or means something else. Adding one
/// does not change what is written already.
pub const VOCABULARY: u32 = 1;

/// What side of a series a term is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Tone,
    Pace,
    Structure,
    Theme,
    Atmosphere,
    Style,
}

pub struct Term {
    pub id: &'static str,
    pub side: Side,
    /// As a reason says it, after "the": "slow-building story".
    pub said: &'static str,
    /// Words of a synopsis that suggest it, lower case, for a series nobody
    /// has described yet. Each stands at the start of a word.
    pub hints: &'static [&'static str],
}

const fn term(
    id: &'static str,
    side: Side,
    said: &'static str,
    hints: &'static [&'static str],
) -> Term {
    Term {
        id,
        side,
        said,
        hints,
    }
}

use Side::*;

pub const TERMS: &[Term] = &[
    term(
        "slow-burn",
        Pace,
        "slow-building story",
        &["slow-burn", "slowly unravel"],
    ),
    term(
        "fast-paced",
        Pace,
        "quick pace",
        &["fast-paced", "race against", "high-octane"],
    ),
    term(
        "contemplative",
        Pace,
        "unhurried mood",
        &["meditative", "contemplative"],
    ),
    term(
        "serialized-mystery",
        Structure,
        "unfolding mystery",
        &[
            "mysterious",
            "mystery",
            "disappearance",
            "unravel",
            "conspiracy",
        ],
    ),
    term(
        "self-contained-cases",
        Structure,
        "case of the week",
        &[
            "each episode",
            "every week",
            "each week",
            "solves crimes",
            "solve crimes",
        ],
    ),
    term(
        "intricate-plot",
        Structure,
        "intricate plot",
        &["intricate", "interwoven", "web of"],
    ),
    term(
        "shifting-timelines",
        Structure,
        "shifting timelines",
        &[
            "flashback",
            "decades apart",
            "past and present",
            "two timelines",
        ],
    ),
    term(
        "anthology",
        Structure,
        "anthology form",
        &["anthology", "each season"],
    ),
    term(
        "large-ensemble",
        Structure,
        "large ensemble",
        &["ensemble", "lives of a group", "intertwin"],
    ),
    term(
        "limited-story",
        Structure,
        "complete, short story",
        &["miniseries", "limited series"],
    ),
    term("deadpan-humor", Tone, "deadpan humor", &["deadpan"]),
    term(
        "dark-humor",
        Tone,
        "dark humor",
        &[
            "dark comedy",
            "black comedy",
            "darkly comic",
            "dark humor",
            "darkly funny",
        ],
    ),
    term(
        "satire",
        Tone,
        "satire",
        &["satire", "satirical", "send-up", "parody", "spoof"],
    ),
    term(
        "gentle-humor",
        Tone,
        "gentle humor",
        &["heartwarming", "feel-good", "charming"],
    ),
    term(
        "absurd-humor",
        Tone,
        "absurd humor",
        &["absurd", "surreal comedy", "zany", "wacky"],
    ),
    term(
        "cringe-humor",
        Tone,
        "awkward humor",
        &["mockumentary", "awkward"],
    ),
    term(
        "banter",
        Tone,
        "sharp banter",
        &["banter", "witty", "wisecrack"],
    ),
    term("bleak", Tone, "bleak tone", &["bleak", "harrowing"]),
    term(
        "hopeful",
        Tone,
        "hopeful spirit",
        &["uplifting", "inspiring", "hopeful"],
    ),
    term(
        "melancholy",
        Tone,
        "quiet sadness",
        &["melanchol", "bittersweet"],
    ),
    term(
        "tense",
        Tone,
        "steady tension",
        &[
            "suspense",
            "tense",
            "gripping",
            "nail-biting",
            "cat-and-mouse",
        ],
    ),
    term(
        "dread",
        Tone,
        "creeping dread",
        &["terrifying", "sinister", "horrif", "chilling", "haunting"],
    ),
    term("tender", Tone, "tenderness", &["tender", "touching"]),
    term(
        "psychological",
        Theme,
        "psychological depth",
        &[
            "psychological",
            "psychologist",
            "psychiatrist",
            "sanity",
            "paranoi",
            "obsess",
        ],
    ),
    term(
        "moral-ambiguity",
        Theme,
        "moral grey areas",
        &["morally", "double life", "moral dilemma", "line between"],
    ),
    term(
        "identity",
        Theme,
        "questions of identity",
        &[
            "identity",
            "who she really is",
            "who he really is",
            "amnesia",
            "memory loss",
        ],
    ),
    term("memory", Theme, "play with memory", &["memories", "memory"]),
    term(
        "time-travel",
        Theme,
        "time travel",
        &[
            "time travel",
            "time-travel",
            "travel back in time",
            "travels back",
            "time loop",
            "time machine",
        ],
    ),
    term(
        "parallel-worlds",
        Theme,
        "parallel worlds",
        &[
            "parallel universe",
            "parallel world",
            "alternate reality",
            "another dimension",
        ],
    ),
    term(
        "alternate-history",
        Theme,
        "alternate history",
        &["alternate history", "alternative history"],
    ),
    term(
        "artificial-intelligence",
        Theme,
        "uneasy look at machines",
        &["artificial intelligence", "android", "robot", "sentient"],
    ),
    term(
        "dystopia",
        Theme,
        "dystopian world",
        &["dystopia", "totalitarian", "post-apocalyp", "apocalypse"],
    ),
    term(
        "survival",
        Theme,
        "fight to survive",
        &["survive", "survival", "stranded", "survivors"],
    ),
    term(
        "space",
        Theme,
        "life in space",
        &[
            "spaceship",
            "starship",
            "galaxy",
            "outer space",
            "space station",
            "interstellar",
        ],
    ),
    term(
        "aliens",
        Theme,
        "contact with aliens",
        &["alien", "extraterrestrial"],
    ),
    term(
        "superpowers",
        Theme,
        "extraordinary powers",
        &[
            "superhero",
            "superhuman",
            "superpower",
            "super-powered",
            "special abilities",
            "supernatural abilities",
        ],
    ),
    term(
        "magic",
        Theme,
        "magic",
        &["magic", "wizard", "witch", "sorcer"],
    ),
    term(
        "myth-and-folklore",
        Theme,
        "myth and folklore",
        &[
            "mytholog",
            "folklore",
            "legend of",
            "ancient gods",
            "demigod",
        ],
    ),
    term(
        "vampires-and-monsters",
        Theme,
        "monsters among people",
        &["vampire", "werewol", "zombie", "monster", "undead"],
    ),
    term(
        "ghosts",
        Theme,
        "ghosts",
        &["ghost", "haunted", "paranormal"],
    ),
    term(
        "religion-and-cults",
        Theme,
        "faith and cults",
        &["cult", "priest", "religio", "monastery"],
    ),
    term(
        "crime-underworld",
        Theme,
        "criminal underworld",
        &[
            "drug lord",
            "drug cartel",
            "cartel",
            "mafia",
            "mob boss",
            "gangster",
            "organized crime",
            "underworld",
            "smuggl",
        ],
    ),
    term(
        "detective-work",
        Theme,
        "detective work",
        &[
            "detective",
            "inspector",
            "investigat",
            "homicide",
            "murder case",
        ],
    ),
    term(
        "serial-killer",
        Theme,
        "hunt for a killer",
        &["serial killer", "serial murder", "killer"],
    ),
    term(
        "heist-and-con",
        Theme,
        "heists and cons",
        &[
            "heist",
            "con artist",
            "con man",
            "thief",
            "thieves",
            "swindl",
        ],
    ),
    term(
        "espionage",
        Theme,
        "spycraft",
        &[
            "spy",
            "spies",
            "espionage",
            "cia ",
            "mi5",
            "mi6",
            "secret agent",
        ],
    ),
    term(
        "terror-and-security",
        Theme,
        "counter-terrorism",
        &[
            "terrorist",
            "terrorism",
            "special forces",
            "national security",
        ],
    ),
    term(
        "politics",
        Theme,
        "political maneuvering",
        &[
            "politic",
            "president",
            "prime minister",
            "election",
            "senator",
            "parliament",
        ],
    ),
    term(
        "power-struggle",
        Theme,
        "struggle for power",
        &[
            "power struggle",
            "throne",
            "struggle for power",
            "fight for control",
            "rival famil",
            "dynasty",
        ],
    ),
    term(
        "royal-court",
        Theme,
        "life at court",
        &["king ", "queen", "royal", "emperor", "palace", "prince"],
    ),
    term(
        "corporate-control",
        Theme,
        "corporate control",
        &["corporation", "company secretly", "corporate"],
    ),
    term(
        "business-and-ambition",
        Theme,
        "ambition",
        &[
            "ambitio",
            "business empire",
            "startup",
            "wall street",
            "entrepreneur",
        ],
    ),
    term(
        "class-and-money",
        Theme,
        "money and class",
        &[
            "wealthy",
            "billionaire",
            "upper-class",
            "working-class",
            "working class",
            "elite",
            "privilege",
        ],
    ),
    term(
        "courtroom",
        Theme,
        "courtroom battles",
        &[
            "lawyer",
            "law firm",
            "attorney",
            "courtroom",
            "prosecutor",
            "judge ",
        ],
    ),
    term(
        "medicine",
        Theme,
        "hospital life",
        &["hospital", "doctor", "surgeon", "nurse", "medical"],
    ),
    term(
        "journalism",
        Theme,
        "newsroom",
        &["journalist", "reporter", "newspaper", "newsroom"],
    ),
    term(
        "prison",
        Theme,
        "life behind bars",
        &["prison", "inmate", "jail"],
    ),
    term(
        "war",
        Theme,
        "war",
        &[
            "world war",
            "wartime",
            "soldier",
            "battlefield",
            "civil war",
            "military",
        ],
    ),
    term(
        "school",
        Theme,
        "school life",
        &[
            "high school",
            "boarding school",
            "students",
            "college",
            "university",
            "classmate",
        ],
    ),
    term(
        "coming-of-age",
        Theme,
        "growing up",
        &[
            "coming-of-age",
            "coming of age",
            "teenage",
            "adolescen",
            "growing up",
        ],
    ),
    term(
        "family-bonds",
        Theme,
        "family bonds",
        &[
            "family",
            "siblings",
            "brothers",
            "sisters",
            "father and",
            "mother and",
        ],
    ),
    term(
        "family-secrets",
        Theme,
        "family secrets",
        &[
            "family secret",
            "dark secret",
            "buried secret",
            "long-buried",
            "secrets",
        ],
    ),
    term(
        "parenthood",
        Theme,
        "parenthood",
        &[
            "single mother",
            "single father",
            "single mom",
            "single dad",
            "parenthood",
            "raising ",
        ],
    ),
    term(
        "marriage",
        Theme,
        "marriage under strain",
        &["marriage", "married", "husband", "divorce", "affair"],
    ),
    term(
        "romance",
        Theme,
        "love story",
        &[
            "falls in love",
            "fall in love",
            "romance",
            "love triangle",
            "love story",
            "romantic",
        ],
    ),
    term(
        "queer-lives",
        Theme,
        "queer lives",
        &["gay ", "lesbian", "lgbt", "queer", "transgender"],
    ),
    term(
        "friendship",
        Theme,
        "friendship",
        &["friendship", "best friend", "group of friends", "friends"],
    ),
    term(
        "found-family",
        Theme,
        "found family",
        &["misfits", "ragtag", "outcasts", "unlikely team"],
    ),
    term(
        "workplace",
        Theme,
        "office life",
        &[
            "workplace",
            "office",
            "coworker",
            "co-worker",
            "employees",
            "colleagues",
        ],
    ),
    term(
        "grief",
        Theme,
        "grief",
        &[
            "grief",
            "grieving",
            "mourning",
            "loss of",
            "death of his",
            "death of her",
        ],
    ),
    term(
        "addiction",
        Theme,
        "addiction",
        &["addict", "alcoholi", "rehab"],
    ),
    term(
        "revenge",
        Theme,
        "revenge",
        &["revenge", "vengeance", "avenge"],
    ),
    term(
        "redemption",
        Theme,
        "redemption",
        &["redemption", "redeem", "second chance", "fresh start"],
    ),
    term(
        "food",
        Theme,
        "food",
        &["chef", "restaurant", "cooking", "kitchen"],
    ),
    term(
        "music-and-stage",
        Theme,
        "music and the stage",
        &[
            "musician", "singer", "band ", "dancer", "theater", "theatre", "pop star", "idol",
        ],
    ),
    term(
        "sport",
        Theme,
        "sport",
        &[
            "football",
            "basketball",
            "baseball",
            "coach",
            "athlete",
            "boxing",
            "wrestling",
            "sports",
        ],
    ),
    term(
        "technology",
        Theme,
        "technology",
        &[
            "hacker",
            "technology",
            "programmer",
            "cyber",
            "virtual reality",
            "video game",
        ],
    ),
    term(
        "nature-and-science",
        Theme,
        "nature and science",
        &["wildlife", "planet", "scientist", "nature", "ocean"],
    ),
    term(
        "true-story",
        Theme,
        "true events",
        &["true story", "based on true", "real-life", "real life"],
    ),
    term(
        "small-town",
        Atmosphere,
        "small-town life",
        &[
            "small town",
            "small-town",
            "village",
            "seaside town",
            "quiet town",
        ],
    ),
    term(
        "big-city",
        Atmosphere,
        "big-city life",
        &["new york", "los angeles", "tokyo", "london", "streets of"],
    ),
    term(
        "period-setting",
        Atmosphere,
        "period setting",
        &[
            "19th century",
            "18th century",
            "17th century",
            "1920s",
            "1930s",
            "1940s",
            "1950s",
            "1960s",
            "1970s",
            "1980s",
            "victorian",
            "medieval",
            "ancient rome",
            "viking",
            "joseon",
            "samurai",
            "century",
        ],
    ),
    term(
        "remote-landscape",
        Atmosphere,
        "remote landscape",
        &[
            "remote",
            "island",
            "arctic",
            "iceland",
            "wilderness",
            "desert",
            "isolated",
        ],
    ),
    term(
        "frontier",
        Atmosphere,
        "frontier",
        &[
            "wild west",
            "old west",
            "cowboy",
            "outlaw",
            "frontier",
            "ranch",
        ],
    ),
    term(
        "clinical",
        Atmosphere,
        "clinical atmosphere",
        &["laboratory", "clinical"],
    ),
    term(
        "eerie",
        Atmosphere,
        "eerie atmosphere",
        &[
            "strange events",
            "strange occurrences",
            "eerie",
            "uncanny",
            "bizarre",
            "strange",
        ],
    ),
    term(
        "cozy",
        Atmosphere,
        "cozy world",
        &["cozy", "cosy", "idyllic"],
    ),
    term(
        "gritty",
        Atmosphere,
        "grit",
        &["gritty", "brutal", "violent", "ruthless"],
    ),
    term(
        "glamour",
        Atmosphere,
        "glamour",
        &["glamorous", "luxur", "fashion", "high society"],
    ),
    term(
        "noir",
        Style,
        "noir style",
        &["noir", "hard-boiled", "hardboiled"],
    ),
    term(
        "stylized",
        Style,
        "bold visual style",
        &["stylized", "stylised"],
    ),
    term(
        "naturalistic",
        Style,
        "naturalistic style",
        &[
            "naturalistic",
            "slice of life",
            "slice-of-life",
            "everyday life",
        ],
    ),
    term(
        "surreal",
        Style,
        "surreal style",
        &["surreal", "dreamlike", "hallucinat"],
    ),
    term(
        "documentary-style",
        Style,
        "documentary eye",
        &["documentary", "docuseries", "archive footage"],
    ),
    term(
        "swashbuckling-action",
        Style,
        "large-scale action",
        &[
            "action-packed",
            "adventure",
            "battle",
            "warrior",
            "martial arts",
        ],
    ),
];

pub fn find(id: &str) -> Option<usize> {
    TERMS.iter().position(|t| t.id == id)
}

/// Terms that may be said aloud of a series nobody has described, with the
/// genres it must be of one of: a documentary on octopuses tells of "aliens"
/// too. "Family" and "teenage" stand in every other synopsis and say nothing
/// of what the series is.
const PLAIN: &[(&str, &[&str])] = &[
    ("time-travel", &["Science Fiction", "Fantasy"]),
    ("parallel-worlds", &["Science Fiction", "Fantasy"]),
    ("alternate-history", &["Science Fiction", "History", "War"]),
    ("space", &["Science Fiction"]),
    ("aliens", &["Science Fiction"]),
    ("superpowers", &["Science Fiction", "Fantasy", "Action"]),
    ("magic", &["Fantasy"]),
    ("vampires-and-monsters", &["Horror", "Fantasy"]),
    ("ghosts", &["Horror", "Fantasy"]),
    ("espionage", &["Thriller", "Action", "Crime", "War"]),
    ("courtroom", &["Crime", "Drama"]),
    ("prison", &["Crime", "Drama"]),
    ("detective-work", &["Crime", "Mystery"]),
    ("royal-court", &["History", "Romance"]),
    ("heist-and-con", &["Crime", "Thriller"]),
];

/// Terms that may be said aloud although they were guessed from a synopsis.
pub fn said_aloud() -> impl Iterator<Item = &'static str> {
    PLAIN.iter().map(|(id, _)| *id)
}

/// Whether a term guessed from a synopsis goes with the genres of a series.
pub fn plain(id: &str, genres: &[String]) -> bool {
    let of = PLAIN.iter().find(|(own, _)| *own == id);
    of.is_some_and(|(_, some)| genres.iter().any(|g| some.contains(&g.as_str())))
}

/// Terms that a synopsis hints at, at most `most`, in the list's order.
/// They are guesses from single words, for a series nobody has described.
pub fn hinted(text: &str, most: usize) -> Vec<&'static str> {
    // Every word starts after a space, whatever sign stands before it.
    let mut plain = String::with_capacity(text.len() + 2);
    plain.push(' ');
    for c in text.to_lowercase().chars() {
        plain.push(if c.is_alphanumeric() || c == '-' {
            c
        } else {
            ' '
        });
    }
    plain.push(' ');
    let single = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = format!(" {single} ");
    TERMS
        .iter()
        .filter(|t| t.hints.iter().any(|h| text.contains(&format!(" {h}"))))
        .map(|t| t.id)
        .take(most)
        .collect()
}

/// How a scale of a description runs, from 1 to 5.
pub struct Scale {
    pub id: &'static str,
    pub low: &'static str,
    pub middle: &'static str,
    pub high: &'static str,
}

/// The scales, each with what 1, 3 and 5 stand for.
pub const SCALES: &[Scale] = &[
    Scale {
        id: "pace",
        low: "scenes linger and little happens in an hour",
        middle: "steady, with quiet stretches",
        high: "a turn every few minutes",
    },
    Scale {
        id: "serialization",
        low: "episodes stand alone in any order",
        middle: "own stories within a longer one",
        high: "one story, unfollowable out of order",
    },
    Scale {
        id: "character",
        low: "types who serve the plot",
        middle: "leads with some inner life",
        high: "the characters' inner lives are the subject",
    },
    Scale {
        id: "intensity",
        low: "comfort viewing",
        middle: "tense or upsetting at times",
        high: "hard to watch at length",
    },
    Scale {
        id: "action",
        low: "none to speak of",
        middle: "a few set pieces in a season",
        high: "in nearly every episode",
    },
    Scale {
        id: "humor",
        low: "none to speak of",
        middle: "relief within a drama",
        high: "made to be funny throughout",
    },
    Scale {
        id: "realism",
        low: "a world with its own rules",
        middle: "our world, heightened",
        high: "could be a documentary",
    },
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn terms_and_scales_are_told_apart() {
        let ids: HashSet<&str> = TERMS.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), TERMS.len());
        let said: HashSet<&str> = TERMS.iter().map(|t| t.said).collect();
        assert_eq!(said.len(), TERMS.len(), "a reason names one term");
        assert!(
            TERMS
                .iter()
                .all(|t| t.hints.iter().all(|h| *h == h.to_lowercase()))
        );
        let scales: HashSet<&str> = SCALES.iter().map(|s| s.id).collect();
        assert_eq!(scales.len(), SCALES.len());
    }

    #[test]
    fn a_synopsis_hints_at_terms_by_whole_word_starts() {
        let found = hinted(
            "A detective, stuck in a time loop (again), returns to a small town.",
            9,
        );
        assert_eq!(found, ["time-travel", "detective-work", "small-town"]);
        assert!(
            hinted("Superficial respite.", 9).is_empty(),
            "not inside a word"
        );
        assert_eq!(hinted("detective time travel small town", 2).len(), 2);
    }
}
