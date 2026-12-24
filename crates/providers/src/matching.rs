//! Heuristics that decide whether a search result is the wanted title. They
//! only flag likely matches. The coverage report lists every decision so a
//! person can count the false matches.

pub use torflix_core::policy::names::{
    contains_title, episode_in, hdr_in, height_in, spellings, words, year_in,
};

/// Why a candidate is probably not the wanted title, or None if it looks right.
pub fn mismatch(
    candidate: &str,
    wanted: &str,
    year: Option<i32>,
    candidate_year: Option<i32>,
    seconds: Option<u32>,
    expected_minutes: Option<u32>,
) -> Option<&'static str> {
    let lower = candidate.to_lowercase();
    if !contains_title(candidate, wanted) {
        return Some("different title");
    }
    for extra in [
        "trailer",
        "teaser",
        "making of",
        "behind the scenes",
        "featurette",
        "review",
        "reaction",
        "soundtrack",
        "documentary",
        "sample",
    ] {
        if lower.contains(extra) && !wanted.to_lowercase().contains(extra) {
            return Some("extra, not the work");
        }
    }
    if let (Some(year), Some(found)) = (year, candidate_year)
        && (year - found).abs() > 1
    {
        return Some("different year");
    }
    if let (Some(seconds), Some(minutes)) = (seconds, expected_minutes)
        && seconds < minutes * 60 / 2
    {
        return Some("too short");
    }
    None
}

/// A video this small for its expected length is a trailer, a clip or a
/// promo, below even 200 kbit/s. For sources whose length is not known.
pub fn too_small(bytes: u64, expected_minutes: u32) -> bool {
    bytes < u64::from(expected_minutes) * 60 * 200_000 / 8
}

/// Words in file names that are not part of an episode title.
const NOISE: &[&str] = &[
    "mp4",
    "mkv",
    "avi",
    "m4v",
    "webm",
    "ogv",
    "x264",
    "x265",
    "h264",
    "hevc",
    "web",
    "dl",
    "webrip",
    "bluray",
    "hdtv",
    "dvdrip",
    "aac",
    "ac3",
    "hd",
    "sd",
    "ia",
    "proper",
    "repack",
    "multi",
    "nf",
    "amzn",
    "dsnp",
    "vostfr",
    "french",
    "subbed",
    "dubbed",
    "internal",
    "complete",
    "season",
    "temporada",
    "colorized",
];

/// A release tag rather than a title word: anything with a digit, or a
/// word from [`NOISE`].
fn tag(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_digit()) || NOISE.contains(&word)
}

/// Country tags that release names put after a show's name.
const COUNTRIES: &[&str] = &["us", "usa", "uk", "au", "nz", "ca"];

/// Release names end the show's name right before the episode or season
/// number. More title words there name another show: Dark Hole for Dark,
/// Doctor Who Confidential for Doctor Who, or Bosch Legacy for Bosch. When
/// the words do not even begin as the show's name does, it is more likely
/// the show under a translated name, and the reason says that instead.
///
/// A country right after the name tells two shows of one name apart. Which
/// of them is wanted is not known here, so it counts as no tag at all.
fn another_show(candidate: &str, before: &[String], show: &[String]) -> Option<&'static str> {
    // The show's own words stay, so a name of numbers such as 9-1-1 is
    // still seen.
    let mut named: Vec<&String> = before
        .iter()
        .filter(|w| !tag(w) || show.contains(w))
        .collect();
    // "Us" is a word of the title, as in Between Us for Between.
    let us = candidate
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "Us");
    if named.len() > show.len()
        && named.last().is_some_and(|w| {
            COUNTRIES.contains(&w.as_str()) && !show.contains(w) && !(us && *w == "us")
        })
    {
        named.pop();
    }
    let another = named.len() >= show.len()
        && named.iter().any(|w| show.contains(w))
        && !named[named.len() - show.len()..]
            .iter()
            .copied()
            .eq(show.iter());
    if !another {
        return None;
    }
    let longer = named.len() > show.len() && named[..show.len()].iter().copied().eq(show.iter());
    Some(if longer {
        ANOTHER_SERIES
    } else {
        NAMED_DIFFERENTLY
    })
}

/// The show's whole name and then more of a title: another series.
pub const ANOTHER_SERIES: &str = "it is another series, with a longer name";
/// Some of the show's words in another name: a translation, most likely.
pub const NAMED_DIFFERENTLY: &str = "it is named differently, perhaps in another language";

/// The episode a series search is looking for.
pub struct EpisodeWant<'a> {
    pub show: &'a str,
    /// The year the series began.
    pub year: i32,
    pub episode: (u32, u32),
    /// The episode title from the schedule provider.
    pub name: Option<&'a str>,
}

/// Why a file or video name is not the episode, or None if it names it by
/// number or by its title. A name with the right number that also carries
/// another title is rejected: another series with the same name and
/// numbering is the usual false match.
pub fn episode_mismatch(candidate: &str, want: &EpisodeWant) -> Option<&'static str> {
    mismatch_as_spelled(candidate, want)?;
    let [_, candidate] = spellings(candidate);
    let [_, show] = spellings(want.show);
    let name = want.name.map(|name| {
        let [_, name] = spellings(name);
        name
    });
    let want = EpisodeWant {
        show: &show,
        name: name.as_deref(),
        ..*want
    };
    mismatch_as_spelled(&candidate, &want)
}

/// [`episode_mismatch`] for one of the [`spellings`].
fn mismatch_as_spelled(candidate: &str, want: &EpisodeWant) -> Option<&'static str> {
    let by_name = want
        .name
        .is_some_and(|n| words(n).len() >= 2 && contains_title(candidate, n));
    // A year before the series began names another show or a remake's
    // original, e.g. Dark Shadows (1991) for Dark (2017).
    if let Some(year) = year_in(candidate)
        && year < want.year - 1
    {
        return Some("earlier than the series");
    }
    let found = words(candidate);
    if let Some(numbers) = episode_in(candidate) {
        if numbers != want.episode {
            return Some("different episode number");
        }
        let show = words(want.show);
        // Where the number is among the words: one word like s04e01 or 1x03,
        // or two when a separator splits it, as in S04-E01.
        let token = (0..found.len()).find_map(|p| {
            if episode_in(&found[p]) == Some(numbers) {
                Some((p, p + 1))
            } else {
                let next = found.get(p + 1).filter(|next| episode_in(next).is_none())?;
                (episode_in(&format!("{} {next}", found[p])) == Some(numbers)).then_some((p, p + 2))
            }
        });
        if let Some((start, _)) = token
            && let Some(why) = another_show(candidate, &found[..start], &show)
        {
            return Some(why);
        }
        // They put the episode title right after the number and end it at
        // the first tag: Show.S04E01.Partners.in.Crime.720p.
        let titled: Vec<&String> = match token {
            Some((_, after)) => found[after..]
                .iter()
                .take_while(|w| !tag(w))
                .filter(|w| !show.contains(w))
                .collect(),
            None => found
                .iter()
                .filter(|w| !tag(w) && !show.contains(w))
                .collect(),
        };
        let near = want
            .name
            .is_some_and(|name| near_title(&titled, &words(name)));
        return (want.name.is_some() && titled.len() >= 2 && !by_name && !near)
            .then_some("different episode title");
    }
    // "Episode 1" without a season counts only for the first season.
    let number = want.episode.1.to_string();
    let by_number = want.episode.0 == 1
        && !found.iter().any(|w| w == "season")
        && found
            .windows(2)
            .any(|w| w[0] == "episode" && w[1] == number);
    (!by_number && !by_name).then_some("not the episode")
}

/// Whether the title words of a file name are the wanted episode title but
/// for a slip of whoever named the file: nearly every wanted word is there,
/// a letter apart at most, and little else. `All's Wells That Ends Wells`
/// is `All's Well That Ends Wells`.
fn near_title(titled: &[&String], want: &[String]) -> bool {
    let close = |a: &str, b: &str| a == b || (a.len().min(b.len()) >= 4 && one_edit(a, b));
    let hits = want
        .iter()
        .filter(|w| titled.iter().any(|t| close(t, w)))
        .count();
    want.len() >= 2 && hits * 4 >= want.len() * 3 && titled.len() <= want.len() + 1
}

/// Whether one letter added, dropped or changed turns `a` into `b`.
fn one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if long.len() - short.len() > 1 {
        return false;
    }
    let same = short.iter().zip(&long).take_while(|(x, y)| x == y).count();
    if same == short.len() {
        return true;
    }
    if short.len() == long.len() {
        short[same + 1..] == long[same + 1..]
    } else {
        short[same..] == long[same + 1..]
    }
}

/// A season pack's name: the show and the season, with no episode number,
/// as in `Show S01 Complete` or `Show Season 1`, or a pack of several
/// seasons that holds it, as in `Show S01-S07` or `Show Seasons 1-7`.
pub fn season_pack(candidate: &str, show: &str, season: u32) -> bool {
    spellings(candidate)
        .iter()
        .zip(&spellings(show))
        .any(|(candidate, show)| pack_as_spelled(candidate, show, season))
}

/// [`season_pack`] for one of the [`spellings`].
fn pack_as_spelled(candidate: &str, show: &str, season: u32) -> bool {
    if !contains_title(candidate, show) || episode_in(candidate).is_some() {
        return false;
    }
    let found = words(candidate);
    let show = words(show);
    let tagged = |w: &str| w.strip_prefix('s').and_then(season_number);
    let named = |w: &str| matches!(w, "season" | "seasons" | "temporada" | "temporadas");
    // A range ends past its start, and a year after a season is no end.
    let holds = |from: u32, to: Option<u32>| match to {
        Some(to) if to > from => (from..=to).contains(&season),
        _ => from == season,
    };
    (0..found.len()).any(|i| {
        if another_show(candidate, &found[..i], &show).is_some() {
            return false;
        }
        let next = found.get(i + 1).map(String::as_str);
        if let Some(from) = tagged(&found[i]) {
            return holds(
                from,
                next.and_then(|n| tagged(n).or_else(|| season_number(n))),
            );
        }
        if named(&found[i])
            && let Some(from) = next.and_then(season_number)
        {
            let to = match found.get(i + 2).map(String::as_str) {
                Some("to") => found.get(i + 3).and_then(|n| season_number(n)),
                other => other.and_then(season_number),
            };
            return holds(from, to);
        }
        false
    })
}

/// A season number as release names write it: one or two digits.
fn season_number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.len() <= 2 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(
            mismatch(
                "Night of the living dead Trailer",
                "Night of the Living Dead",
                None,
                None,
                None,
                None
            ),
            Some("extra, not the work")
        );
        assert_eq!(
            mismatch(
                "Sintel",
                "Sintel",
                Some(2010),
                Some(2010),
                Some(888),
                Some(15)
            ),
            None
        );
        assert_eq!(
            mismatch(
                "Charade 1963",
                "Charade",
                Some(2002),
                Some(1963),
                None,
                None
            ),
            Some("different year")
        );
    }

    #[test]
    fn episodes() {
        let who = EpisodeWant {
            show: "Doctor Who",
            year: 2005,
            episode: (4, 1),
            name: Some("Partners in Crime"),
        };
        assert_eq!(
            episode_mismatch("S04E01 - Partners in Crime.mp4", &who),
            None
        );
        assert_eq!(
            episode_mismatch("Doctor.Who.2005.S04E01.720p.mkv", &who),
            None
        );
        // The 1963 series has its own S04E01.
        assert_eq!(
            episode_mismatch("S04E01 - The Smugglers, Episode One.mp4", &who),
            Some("different episode title")
        );
        // Words after the release tags are not an episode title.
        assert_eq!(
            episode_mismatch("Doctor.Who.S04E01.720p.WEB.x264-Some.Group.Name", &who),
            None
        );
        assert_eq!(
            episode_mismatch("Doctor Who S04-E01 The Smugglers", &who),
            Some("different episode title")
        );
        // A slip in the title is still the episode, as in a season pack of
        // The Flash.
        let flash = EpisodeWant {
            show: "The Flash",
            year: 2014,
            episode: (7, 1),
            name: Some("All's Well That Ends Wells"),
        };
        assert_eq!(
            episode_mismatch(
                "The.Flash.S07E01.All's.Wells.That.Ends.Wells.1080p.10bit.BluRay.AAC5.1.HEVC-Vyndros.mkv",
                &flash
            ),
            None
        );
        assert_eq!(
            episode_mismatch("The.Flash.S07E01.Fast.Enough.1080p.BluRay.mkv", &flash),
            Some("different episode title")
        );
        assert_eq!(
            episode_mismatch("S04E01 - Partner in Crimes.mp4", &who),
            None
        );
        assert_eq!(
            episode_mismatch("Doctor Who Confidential S04E01", &who),
            Some(ANOTHER_SERIES)
        );
        // The same show under its Italian name is not called another series.
        let percy = EpisodeWant {
            show: "Percy Jackson and the Olympians",
            year: 2023,
            episode: (3, 8),
            name: None,
        };
        assert_eq!(
            episode_mismatch("Percy Jackson e gli Dei dell'Olimpo S03E08 1080p", &percy),
            Some(NAMED_DIFFERENTLY)
        );
        assert_eq!(
            episode_mismatch("Percy Jackson and the Olympians S03E08 1080p", &percy),
            None
        );
        assert_eq!(
            episode_mismatch("S04E02 - The Fires of Pompeii.mp4", &who),
            Some("different episode number")
        );
        let dark = EpisodeWant {
            show: "Dark",
            year: 2017,
            episode: (1, 1),
            name: Some("Secrets"),
        };
        assert_eq!(
            episode_mismatch("1228-Episode 1(1991).mp4", &dark),
            Some("earlier than the series")
        );
        assert_eq!(episode_mismatch("Dark Episode 1", &dark), None);
        assert_eq!(
            episode_mismatch("Dark hole 2021 - Dark hole 2021 S01E01", &dark),
            Some(ANOTHER_SERIES)
        );
        assert_eq!(
            episode_mismatch("[Group] Dark (2017) S01E01 1080p", &dark),
            None
        );
        assert_eq!(
            episode_mismatch("Dark Episode 12", &dark),
            Some("not the episode")
        );
        let heist = EpisodeWant {
            show: "La Casa de Papel",
            year: 2017,
            episode: (1, 1),
            name: Some("Episode 1"),
        };
        assert_eq!(
            episode_mismatch(
                "La.Casa.De.Papel.S01E01.MULTi.720p.NF.WEB-DL.x264-ARK01.mkv",
                &heist
            ),
            None
        );
    }

    #[test]
    fn packs_and_sizes() {
        assert!(season_pack("Dark S01 Complete 1080p", "Dark", 1));
        assert!(season_pack("Dark - Season 1", "Dark", 1));
        assert!(!season_pack("Dark S02 Complete", "Dark", 1));
        assert!(!season_pack("Dark S01E01", "Dark", 1));
        // Several seasons in one.
        for name in [
            "Bosch S01-S07 1080p AMZN WEB-DL",
            "Bosch.S01-07.Complete.720p",
            "Bosch Seasons 1-7",
            "Bosch Season 1 to 7 Complete",
        ] {
            assert!(season_pack(name, "Bosch", 4), "{name}");
            assert!(!season_pack(name, "Bosch", 8), "{name}");
        }
        // What follows a season is not always the end of a range.
        assert!(season_pack("Bosch Season 4 2018 1080p", "Bosch", 4));
        assert!(!season_pack("Bosch Season 4 2018 1080p", "Bosch", 5));
        assert!(season_pack(
            "Bosch.S04.2160p.AMZN.WEB-DL.DDP5.1",
            "Bosch",
            4
        ));
        // A spin-off is another show.
        assert!(!season_pack("Bosch Legacy S02 1080p", "Bosch", 2));
        assert!(!season_pack(
            "Doctor Who Confidential Season 4",
            "Doctor Who",
            4
        ));
        // A show named in numbers keeps them.
        assert!(!season_pack("9-1-1 Lone Star S04 1080p", "9-1-1", 4));
        assert!(season_pack("9-1-1 S04 1080p", "9-1-1", 4));
        assert!(season_pack(
            "[Group] Doctor Who (2005) Complete Season 4",
            "Doctor Who",
            4
        ));
        // 43 MiB is no 166-minute film; 700 MiB is.
        assert!(too_small(43 << 20, 166));
        assert!(!too_small(700 << 20, 166));
    }
}
