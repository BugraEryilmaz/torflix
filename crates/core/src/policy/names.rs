//! Reading facts out of release, item and file names: words, years,
//! episode numbers, resolution and HDR. Search matching, release ranking
//! and file choice all start here. Names are hints, never proof.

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
