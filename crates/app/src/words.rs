//! Sources, releases and dates in the viewer's words, for every screen that
//! shows them.

use torflix_core::policy::release::{Candidate, Ranked, Verified};
use torflix_core::policy::switch::{Compat, Cut, compatibility};
use torflix_providers::Failure;
use torflix_store::SavedSource;

use crate::status::{ahead, duration};

/// A size: "1.4 GB", "350 MB". Every size and rate the app shows is
/// decimal, a GB being a thousand MB, as drives and release pages count
/// them, so the same amount reads the same wherever it is shown.
pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    // What would round to "1000 MB" is a GB.
    if b >= 999.5e6 {
        format!("{:.1} GB", b / 1e9)
    } else {
        format!("{:.0} MB", b / 1e6)
    }
}

/// A transfer rate, from bits per second: "2.4 MB/s", "350 kB/s".
pub fn rate(bits_per_second: u64) -> String {
    let bytes = bits_per_second as f64 / 8.;
    if bytes >= 999_500. {
        format!("{:.1} MB/s", bytes / 1e6)
    } else {
        format!("{:.0} kB/s", bytes / 1e3)
    }
}

/// How long what is left takes at this rate, in bits a second, when that
/// is worth saying: "about 8 min left", "under a minute left". Nothing for
/// a trickle, or for an estimate of a day or more.
pub fn left(bytes: u64, bits_per_second: u64) -> Option<String> {
    if bits_per_second < 8_000 {
        return None;
    }
    let seconds = bytes as f64 * 8. / bits_per_second as f64;
    if seconds >= 86_400. {
        return None;
    }
    let time = duration(seconds);
    Some(if time.starts_with("under") {
        format!("{time} left")
    } else {
        format!("about {time} left")
    })
}

/// The source and runtime a saved source describes.
pub fn cut(source: &SavedSource, measured: Option<f64>) -> Cut {
    Cut {
        edition: source.edition.clone(),
        duration: measured.or(source.duration_ms.map(|ms| ms as f64 / 1000.)),
        episode: None,
    }
}

/// Why playing a newly saved source must not take over a title's saved
/// position: it resumes, and the new source may be another cut.
pub fn keep_current(
    sources: &[SavedSource],
    (hash, file): (&str, usize),
    mut target: Cut,
    resumes: bool,
) -> Option<String> {
    let is_target = |s: &&SavedSource| s.info_hash.eq_ignore_ascii_case(hash) && s.file == file;
    let current = sources.iter().find(|s| s.current)?;
    if !resumes || is_target(&current) {
        return None;
    }
    // Only a runtime the player measured for this file counts: a listing's
    // runtime is a claim, and the title opens at the saved position with
    // no check by the player.
    target.duration = sources
        .iter()
        .find(is_target)
        .and_then(|s| s.duration_ms)
        .map(|ms| ms as f64 / 1000.);
    match compatibility(&cut(current, None), &target) {
        Compat::Compatible => None,
        Compat::Uncertain(why) | Compat::Incompatible(why) => Some(why),
    }
}

/// A source named for the viewer: what it is and where it is listed, not
/// its release name. "1080p · WEB-DL · H.264 from 1337x".
pub fn source_label(candidate: &Candidate) -> String {
    // All of what its row is headed with: two releases that differ only in
    // their codec or HDR are not said as one.
    let mut what = match candidate.traits().height {
        Some(_) => candidate.quality(),
        None => "a source".into(),
    };
    if candidate.pack {
        what += " (season pack)";
    }
    match candidate.providers() {
        from if from.is_empty() => what,
        from => format!("{what} from {from}"),
    }
}

/// How many share a release, as the sites report it.
pub fn seeders(candidate: &Candidate) -> String {
    if candidate.web_seeded {
        return "served by a web server".to_owned();
    }
    match candidate.seeders() {
        Some(1) => "1 seeder".to_owned(),
        Some(n) => format!("{n} seeders"),
        None => "seeders unknown".to_owned(),
    }
}

/// How much a release weighs. A pack's size is all of its episodes': it
/// says so, as only this episode's file is fetched.
pub fn weight(candidate: &Candidate) -> String {
    match (candidate.size.map(size), candidate.pack) {
        (Some(size), true) => format!("{size} pack"),
        (Some(size), false) => size,
        (None, _) => "Size unknown".into(),
    }
}

/// What a viewer tells sources apart by, in the order the rows show it.
pub fn source_facts(candidate: &Candidate) -> String {
    format!(
        "{}, {}, {}, from {}",
        candidate.quality(),
        weight(candidate),
        seeders(candidate),
        candidate.providers()
    )
}

/// The one release date a film's page says: the day it can be watched at
/// home while that is ahead or a few weeks past, the day it came to cinemas
/// while it is only there, else the day it first came out. Days as the rest
/// of the app says them: counted to up to 30 days ahead, else a date. A
/// release that is ahead or recent names its country when that is not the
/// viewer's; the day a film first came out is the same day for everybody.
pub fn release_said(
    releases: &[&torflix_core::catalog::RegionalRelease],
    region: Option<&str>,
    today: jiff::civil::Date,
) -> Option<String> {
    use torflix_core::catalog::ReleaseKind as Kind;
    let dated: Vec<(jiff::civil::Date, &torflix_core::catalog::RegionalRelease)> = releases
        .iter()
        .filter_map(|r| Some((r.date.parse().ok()?, *r)))
        .collect();
    let back = |days: i64| {
        today
            .checked_sub(jiff::Span::new().days(days))
            .unwrap_or(today)
    };
    let home = |kind: Kind| matches!(kind, Kind::Digital | Kind::Physical | Kind::Tv);
    // Long out at home: only the day it first came out is worth a line.
    let out = dated.iter().any(|(day, r)| home(r.kind) && *day < back(90));
    let at_home = dated
        .iter()
        .find(|(_, r)| home(r.kind))
        .filter(|_| !out)
        .map(|(day, r)| {
            let what = match r.kind {
                Kind::Physical => "Disc release",
                Kind::Tv => "TV premiere",
                _ => "Digital release",
            };
            (what, *day, *r)
        });
    let cinemas = dated
        .iter()
        .find(|(_, r)| matches!(r.kind, Kind::Theatrical | Kind::Limited))
        .filter(|(day, _)| !out && *day >= back(365))
        .map(|(day, r)| {
            let what = match ahead(*day, today) {
                Some(_) => "In cinemas",
                None if *day > today => "In cinemas from",
                None => "In cinemas since",
            };
            (what, *day, *r)
        });
    let first = dated.iter().min_by_key(|(day, _)| *day).map(|(day, r)| {
        let what = match ahead(*day, today) {
            Some(_) if *day > today => "First release",
            _ => "First released",
        };
        (what, *day, *r)
    });
    let dated = at_home.or(cinemas);
    let (what, day, release) = dated.or(first)?;
    let date = ahead(day, today).unwrap_or_else(|| day.strftime("%-d %b %Y").to_string());
    Some(
        match dated.is_none() || region == Some(release.country.as_str()) {
            true => format!("{what} {date}"),
            false => format!("{what} {date} ({})", release.country),
        },
    )
}

/// The dates other listings give for an episode, kept as "tmdb lists
/// 2026-11-01", said as the page says its own date and without the
/// listing's name, which means nothing to a viewer: "Other listings say
/// 1 Nov 2026", or "Other listings say in 4 days" of one soon.
pub fn other_dates(conflict: &str, today: jiff::civil::Date) -> String {
    let mut days: Vec<String> = Vec::new();
    for note in conflict.split("; ") {
        let Some((_, date)) = note.split_once(" lists ") else {
            // A note of another kind is shown as it was kept.
            return conflict.to_owned();
        };
        let day = match date.parse::<jiff::civil::Date>() {
            Ok(day) => ahead(day, today).unwrap_or_else(|| day.strftime("%-d %b %Y").to_string()),
            Err(_) => date.to_owned(),
        };
        if !days.contains(&day) {
            days.push(day);
        }
    }
    format!("Other listings say {}", days.join(" and "))
}

/// Whether another listing's date for an episode is far enough from the
/// page's own (`own`, a day) to be worth a row's line: a week or more.
/// Closer than that it is the same broadcast listed for another country or
/// a day late, which the row's label still says and its line does not.
pub fn dates_far_apart(conflict: &str, own: Option<&str>) -> bool {
    let Some(own) = own.and_then(|day| day.parse::<jiff::civil::Date>().ok()) else {
        return true;
    };
    conflict.split("; ").any(|note| {
        let day = note
            .split_once(" lists ")
            .and_then(|(_, date)| date.parse::<jiff::civil::Date>().ok());
        match day {
            Some(day) => (day - own).get_days().abs() >= 7,
            // A note of another kind is shown.
            None => true,
        }
    })
}

/// A search provider as the viewer knows it: "1337x" for "torznab:1337x".
pub fn provider_name(provider: &str) -> String {
    match provider.split_once(':') {
        Some(("torznab" | "feed" | "peertube", rest)) => rest.to_owned(),
        _ if provider == "archive" => "Internet Archive".into(),
        _ => provider.to_owned(),
    }
}

/// A check found that the release cannot be played now.
pub fn unusable(verified: &Verified) -> bool {
    matches!(
        verified,
        Verified::Slow { .. } | Verified::Failed(_) | Verified::Unanswered
    )
}

/// The mark of a release whose check failed, from why it did: nobody
/// answered for its torrent, its start never came, it was given up as it
/// played, its file is another episode, it holds no video file, or it does
/// not work.
/// What became of the sources that were tried and passed over, counted by
/// what happened to each: "2 did not answer", "1 sent nothing".
pub fn passed_over(candidates: &[Candidate]) -> Vec<String> {
    // In the order a start meets them.
    const CAUSES: [(&str, &str, &str); 7] = [
        ("No answer", "did not answer", "did not answer"),
        ("Sent nothing", "sent nothing", "sent nothing"),
        ("Too slow", "was too slow", "were too slow"),
        ("Did not play", "did not play", "did not play"),
        (
            "Not this episode",
            "was another episode",
            "were another episode",
        ),
        ("No video file", "had no video file", "had no video file"),
        ("Not working", "did not work", "did not work"),
    ];
    let cause = |candidate: &Candidate| match candidate.verified.as_ref()? {
        Verified::Unanswered => Some("No answer"),
        Verified::Slow { .. } => Some("Too slow"),
        Verified::Failed(why) => Some(failed_mark(why)),
        Verified::Readable { .. } => None,
    };
    CAUSES
        .iter()
        .filter_map(|(mark, one, many)| {
            match candidates
                .iter()
                .filter(|c| cause(c) == Some(*mark))
                .count()
            {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {many}")),
            }
        })
        .collect()
}

pub fn failed_mark(why: &str) -> &'static str {
    let lower = why.to_lowercase();
    if lower.starts_with("no data") {
        "Sent nothing"
    } else if lower.starts_with("no answer")
        || lower.contains("timed out")
        || lower.contains("deadline has elapsed")
    {
        "No answer"
    } else if lower.starts_with("it did not play") {
        "Did not play"
    } else if lower.contains("is not this episode") {
        "Not this episode"
    } else if lower.contains("has no .mkv or .mp4 file") {
        "No video file"
    } else {
        "Not working"
    }
}

/// The notes a row shows under its headline before details are asked for,
/// without the one its health word already says.
pub fn brief_notes(ranked: &Ranked) -> Vec<&String> {
    ranked
        .notes
        .iter()
        .filter(|n| *n != "No seeders reported")
        .take(3)
        .collect()
}

/// What keeps a release from being offered, in a word or two. Each reason
/// has a mark of its own: one that fits every reason tells the viewer
/// nothing.
pub fn rejected_mark(why: &str) -> &'static str {
    if why.starts_with("Too small") {
        "Too small"
    } else if why.starts_with("Shorter than") {
        "Too short"
    } else if why.starts_with("A sample") {
        "Sample or extra"
    } else if why.starts_with("Recorded in a cinema") {
        "Cinema recording"
    } else if why.starts_with("Not this episode") {
        "Not this episode"
    } else if why.contains("Settings insists") {
        "Other resolution"
    } else {
        "Set aside"
    }
}

/// A release's quality in the words a viewer chooses by, "1080p · HDR10",
/// and how it was made, "WEB-DL · H.264", apart.
pub fn plain_quality(candidate: &Candidate) -> (String, String) {
    plain_traits(&candidate.traits())
}

/// The same of what any release or file name claims.
pub fn plain_traits(t: &torflix_core::policy::release::Traits) -> (String, String) {
    let mut head: Vec<String> = Vec::new();
    head.extend(t.height.map(|h| match h {
        2000.. => "4K".to_owned(),
        h => format!("{h}p"),
    }));
    head.extend(t.hdr.map(|h| h.label().to_owned()));
    if let Some(edition) = &t.edition {
        let mut letters = edition.chars();
        head.extend(
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect::<String>()),
        );
    }
    let mut made: Vec<String> = Vec::new();
    made.extend(t.origin.map(|o| o.label().to_owned()));
    made.extend(
        t.codec
            .filter(|c| *c != torflix_core::policy::release::Codec::Other)
            .map(|c| c.label().to_owned()),
    );
    let head = match head.is_empty() {
        true => "Quality unknown".to_owned(),
        false => head.join(" · "),
    };
    (head, made.join(" · "))
}

/// One word of how well a release is shared, as the sites claim it from
/// their seeder counts. Once the release was checked, its row's mark says
/// what the check found and this says nothing: a claim never stands beside
/// the check that disproved it, and no row says one thing twice.
pub fn health_word(candidate: &Candidate) -> &'static str {
    match &candidate.verified {
        Some(_) => "",
        None => match (candidate.web_seeded, candidate.seeders()) {
            // Served by a site, not by a swarm: nothing is claimed of it.
            (true, _) => "Web server",
            (_, Some(30..)) => "Health: strong",
            (_, Some(5..)) => "Health: fair",
            (_, Some(1..)) => "Health: weak",
            (_, Some(0)) => "No seeders",
            (_, None) => "Health unknown",
        },
    }
}

/// Whether a note only says a row's mark again: "No answer from its torrent
/// when it was checked" under "No answer", or "Too slow right now: 10.9 of
/// the 16.7 Mbit/s it needs" under "Too slow · 10.9 of 16.7 Mbit/s".
pub fn repeats_mark(mark: &str, note: &str) -> bool {
    let says = mark.split(" · ").next().unwrap_or_default().to_lowercase();
    !says.is_empty() && note.to_lowercase().starts_with(&says)
}

/// What a reason says beyond its row's mark. The mark heads the row with
/// the reason's first words, so the line under it goes on from there: "No
/// answer in 20 s: nobody seems to be sharing it now" under "No answer" is
/// "Nobody seems to be sharing it now". The whole reason is in the details.
pub fn beyond_mark(why: &str) -> String {
    match why.split_once(": ") {
        Some((_, rest)) if !rest.is_empty() => capitalized(rest),
        _ => why.to_owned(),
    }
}

/// A phrase with its first letter in upper case.
pub fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// Why an indexer did not answer, and what to look at.
pub fn indexer_said(failure: &Failure) -> &'static str {
    match failure {
        Failure::Unauthorized => "it refused the API key.",
        Failure::RateLimited(_) => "it has had too many requests for now.",
        Failure::NotFound => "there is no indexer at that address.",
        Failure::Network(_) => "nothing answers at that address. Is Prowlarr or Jackett running?",
        Failure::Timeout(_) => "it took too long to answer.",
        Failure::Status(_) => "it answered with an error.",
        Failure::Parse(_) => "what answers at that address is not an indexer.",
    }
}

/// Why a program's indexers could not be read.
pub fn program_said(failure: &Failure) -> &'static str {
    match failure {
        Failure::NotFound | Failure::Parse(_) => {
            "what answers at that address is neither Jackett nor Prowlarr."
        }
        other => indexer_said(other),
    }
}
