//! Reading facts out of release, item and file names: words, years,
//! episode numbers, resolution and HDR. Search matching, release ranking
//! and file choice all start here. Names are hints, never proof.

use unicode_normalization::UnicodeNormalization;

/// Lowercase words of letters and digits. Letters lose their accents and
/// other marks, and a leading article is dropped. So is "and", which names
/// write as "&" or leave out just as often.
pub fn words(text: &str) -> Vec<String> {
    let folded: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        // Other scripts' marks, such as those of Japanese, stay in one letter.
        .nfc()
        .map(|c| match c {
            // To Unicode these are letters of their own, without marks.
            'ı' => 'i',
            'đ' => 'd',
            'ł' => 'l',
            'ø' => 'o',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    let mut words: Vec<String> = folded.split_whitespace().map(str::to_owned).collect();
    if words.iter().any(|w| w != "and") {
        words.retain(|w| w != "and");
    }
    if words.len() > 1 && matches!(words[0].as_str(), "the" | "a" | "an") {
        words.remove(0);
    }
    words
}

/// The words of both names, when every word of `wanted` appears in
/// `candidate`, in order. [`words`] reads an apostrophe as a space, and
/// releases write either `Grey.s.Anatomy` or `Greys.Anatomy`: both names are
/// read in the one of these spellings that fits.
pub fn spelled_alike(candidate: &str, wanted: &str) -> Option<(Vec<String>, Vec<String>)> {
    let joined = |text: &str| words(&text.replace(['\'', '’', '‘'], ""));
    [
        (words(candidate), words(wanted)),
        (joined(candidate), joined(wanted)),
    ]
    .into_iter()
    .find(|(candidate, wanted)| {
        let mut rest = candidate.iter();
        wanted.iter().all(|w| rest.any(|c| c == w))
    })
}

/// Every word of `wanted` appears in `candidate`, in order.
pub fn contains_title(candidate: &str, wanted: &str) -> bool {
    spelled_alike(candidate, wanted).is_some()
}

/// The words of a name without those of `title`, whose words say nothing of
/// the release: `italian` in `The.Italian.Job.2003`. A name can hold the
/// title once in every part between slashes, as a path or a name in two
/// languages does. A title word that comes again in its part stays.
pub fn words_beyond(name: &str, title: &str) -> Vec<String> {
    name.split(['/', '\\'])
        .flat_map(|part| {
            let Some((mut found, title)) = spelled_alike(part, title) else {
                return words(part);
            };
            if !title.is_empty()
                && let Some(at) = found.windows(title.len()).position(|w| *w == title)
            {
                found.drain(at..at + title.len());
            }
            found
        })
        .collect()
}

/// The first four-digit year from 1880 to 2099 in a string.
pub fn year_in(text: &str) -> Option<i32> {
    years(text).next()
}

/// The year a name gives for the work `title` of `year`. A year in the
/// title itself, as in Blade Runner 2049 or the series 1923, is no date.
/// When the work is of that year too, the name has to say it again.
pub fn year_beyond(name: &str, title: &str, year: Option<i32>) -> Option<i32> {
    let own: Vec<i32> = years(title).collect();
    let mut rest: Vec<i32> = years(name).collect();
    for y in &own {
        if let Some(at) = rest.iter().position(|r| r == y) {
            rest.remove(at);
        }
    }
    // A name in two languages holds the title's year twice.
    rest.into_iter()
        .find(|y| !own.contains(y) || year.is_some_and(|year| (year - y).abs() <= 1))
}

fn years(text: &str) -> impl Iterator<Item = i32> {
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(3)).filter_map(|i| {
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
    }

    #[test]
    fn spellings_of_a_title() {
        for (release, title) in [
            ("Greys.Anatomy.S20E01", "Grey's Anatomy"),
            ("Greys.Anatomy.S20E01", "Grey’s Anatomy"),
            ("Grey's.Anatomy.S20E01", "Grey’s Anatomy"),
            ("Grey.s.Anatomy.S20E01", "Grey's Anatomy"),
            ("L.Amica.Geniale.S01E01", "L'amica geniale"),
            ("Shogun.2024.S01E01", "Shōgun"),
            // The mark as a character of its own, as macOS writes names.
            ("Sho\u{304}gun.2024.S01E01", "Shogun"),
            ("Lodz.2020", "Łódź"),
            ("Konusanlar.S01E31", "Konuşanlar"),
            ("Konuşanlar.S01E31", "Konusanlar"),
            ("Dogu.S01E01", "Doğu"),
            ("Doğu.S01E01", "Dogu"),
            ("Kizilcik.Serbeti.S03E10", "Kızılcık Şerbeti"),
            ("Kızılcık.Şerbeti.S03E10", "Kizilcik Serbeti"),
            ("Istanbul.S01E01", "İstanbul"),
            ("İstanbul.S01E01", "Istanbul"),
            ("Mr.and.Mrs.Smith.S01E01", "Mr. & Mrs. Smith"),
            ("Mr.Mrs.Smith.S01E01", "Mr. and Mrs. Smith"),
        ] {
            assert!(contains_title(release, title), "{release} for {title}");
        }
        assert_eq!(words("İstanbul"), ["istanbul"]);
        assert_eq!(words("And"), ["and"]);
        // Marks that make another letter in other scripts stay.
        assert_eq!(words("ガメラ"), ["ガメラ"]);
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
        assert_eq!(episode_in("Season 1"), None);
        assert_eq!(height_in("Sintel.2010.1080p.mkv"), Some(1080));
        assert_eq!(height_in("Sintel 4K"), Some(2160));
        assert_eq!(height_in("Sintel 1080"), None);
        assert!(hdr_in("Charge.2160p.HDR10.mkv"));
        assert!(!hdr_in("Shadow.Dragon.mkv"));
    }
}
