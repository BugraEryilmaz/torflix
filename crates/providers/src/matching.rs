//! Heuristics that decide whether a search result is the wanted title. They
//! only flag likely matches. The coverage report lists every decision so a
//! person can count the false matches.

/// Lowercase words of letters and digits. Accented Latin letters lose their
/// accents and a leading article is dropped.
pub fn words(text: &str) -> Vec<String> {
    let folded: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            '&' => ' ',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    let mut words: Vec<String> = folded.split_whitespace().map(str::to_owned).collect();
    if words.len() > 1 && matches!(words[0].as_str(), "the" | "a" | "an") {
        words.remove(0);
    }
    words
}

/// Every word of `wanted` appears in `candidate`, in order.
pub fn contains_title(candidate: &str, wanted: &str) -> bool {
    let candidate = words(candidate);
    let mut rest = candidate.iter();
    words(wanted).iter().all(|w| rest.any(|c| c == w))
}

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

/// The first four-digit year from 1880 to 2099 in a string.
pub fn year_in(text: &str) -> Option<i32> {
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(3)).find_map(|i| {
        let digits = &bytes[i..i + 4];
        let bounded = (i == 0 || !bytes[i - 1].is_ascii_digit())
            && bytes.get(i + 4).is_none_or(|b| !b.is_ascii_digit());
        if !bounded || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let year: i32 = std::str::from_utf8(digits).ok()?.parse().ok()?;
        (1880..2100).contains(&year).then_some(year)
    })
}

/// Season and episode from SxxEyy or NxMM in a file or item name.
pub fn episode_in(text: &str) -> Option<(u32, u32)> {
    let lower = text.to_lowercase();
    let bytes = lower.as_bytes();
    let number = |from: usize| -> Option<(u32, usize)> {
        let len = bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        (1..=3)
            .contains(&len)
            .then(|| (lower[from..from + len].parse().unwrap(), from + len))
    };
    for i in 0..bytes.len() {
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if !boundary {
            continue;
        }
        if bytes[i] == b's'
            && let Some((season, end)) = number(i + 1)
        {
            // S04E01, or with one separator: S04-E01, S04.E01, S04 E01.
            let e = match bytes.get(end) {
                Some(b'-' | b'.' | b' ' | b'_') => end + 1,
                _ => end,
            };
            if bytes.get(e) == Some(&b'e')
                && let Some((episode, _)) = number(e + 1)
            {
                return Some((season, episode));
            }
        }
        if let Some((season, end)) = number(i)
            && bytes.get(end) == Some(&b'x')
            && let Some((episode, after)) = number(end + 1)
            && bytes.get(after).is_none_or(|b| !b.is_ascii_digit())
            && season < 100
        {
            return Some((season, episode));
        }
    }
    None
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
        let tag = |w: &String| w.chars().any(|c| c.is_ascii_digit()) || NOISE.contains(&w.as_str());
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
        // Release names end the show's name right before the number. More
        // title words there name another show: Dark Hole for Dark, or
        // Doctor Who Confidential for Doctor Who.
        if let Some((start, _)) = token {
            let named: Vec<&String> = found[..start].iter().filter(|w| !tag(w)).collect();
            if named.len() >= show.len()
                && named.iter().any(|w| show.contains(w))
                && !named[named.len() - show.len()..]
                    .iter()
                    .copied()
                    .eq(show.iter())
            {
                return Some("different show");
            }
        }
        // They put the episode title right after the number and end it at
        // the first tag: Show.S04E01.Partners.in.Crime.720p.
        let titled = match token {
            Some((_, after)) => found[after..]
                .iter()
                .take_while(|w| !tag(w))
                .filter(|w| !show.contains(w))
                .count(),
            None => found
                .iter()
                .filter(|w| !tag(w) && !show.contains(w))
                .count(),
        };
        return (want.name.is_some() && titled >= 2 && !by_name)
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

/// The vertical resolution named in a release or file title.
pub fn height_in(text: &str) -> Option<u32> {
    words(text).iter().find_map(|w| match w.as_str() {
        "4k" | "uhd" => Some(2160),
        w => w
            .strip_suffix('p')
            .and_then(|n| n.parse().ok())
            .filter(|h| [240, 360, 480, 576, 720, 1080, 1440, 2160].contains(h)),
    })
}

/// A season pack's name: the show and the season, with no episode number,
/// as in `Show S01 Complete` or `Show Season 1`.
pub fn season_pack(candidate: &str, show: &str, season: u32) -> bool {
    if !contains_title(candidate, show) || episode_in(candidate).is_some() {
        return false;
    }
    let found = words(candidate);
    found
        .iter()
        .any(|w| w.strip_prefix('s').and_then(|n| n.parse().ok()) == Some(season))
        || found.windows(2).any(|w| {
            matches!(w[0].as_str(), "season" | "temporada") && w[1].parse().ok() == Some(season)
        })
}

/// HDR as named in a release or file title.
pub fn hdr_in(text: &str) -> bool {
    let w = words(text);
    w.iter()
        .any(|w| matches!(w.as_str(), "hdr" | "hdr10" | "hlg" | "dv" | "dovi"))
        || text.to_lowercase().contains("dolby vision")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert!(contains_title(
            "Night.Of.The.Living.Dead_1080p",
            "Night of the Living Dead"
        ));
        assert!(contains_title("Nosferatu (1922) – Murnau", "Nosferatu"));
        assert!(!contains_title(
            "Living Dead Night",
            "Night of the Living Dead"
        ));
        assert!(contains_title("Métropolis 1927", "Metropolis"));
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
        assert_eq!(
            episode_mismatch("Doctor Who Confidential S04E01", &who),
            Some("different show")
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
            Some("different show")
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
    fn numbers() {
        assert_eq!(year_in("Charade_1963_720p"), Some(1963));
        assert_eq!(year_in("1080p 12345"), None);
        assert_eq!(
            episode_in("Bonanza.S01E05.Mr.Henry.Comstock.mp4"),
            Some((1, 5))
        );
        assert_eq!(episode_in("beverly_hillbillies_1x03"), Some((1, 3)));
        assert_eq!(episode_in("1920x1080"), None);
        assert_eq!(episode_in("Show S04-E01 - Name"), Some((4, 1)));
        assert!(season_pack("Dark S01 Complete 1080p", "Dark", 1));
        assert!(season_pack("Dark - Season 1", "Dark", 1));
        assert!(!season_pack("Dark S02 Complete", "Dark", 1));
        assert!(!season_pack("Dark S01E01", "Dark", 1));
        assert_eq!(height_in("Sintel.2010.1080p.mkv"), Some(1080));
        assert_eq!(height_in("Sintel 4K"), Some(2160));
        assert_eq!(height_in("Sintel 1080"), None);
        // 43 MiB is no 166-minute film; 700 MiB is.
        assert!(too_small(43 << 20, 166));
        assert!(!too_small(700 << 20, 166));
        assert_eq!(episode_in("Season 1"), None);
        assert!(hdr_in("Charge.2160p.HDR10.mkv"));
        assert!(!hdr_in("Shadow.Dragon.mkv"));
    }
}
