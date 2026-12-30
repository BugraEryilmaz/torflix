//! Choosing what to play from a torrent's file list: the playable video
//! files, the default choice, matching subtitle sidecars and a provisional
//! title from the release name.

use crate::policy::names::episode_in;
use crate::settings::{LANGUAGES, normalize_language};
use serde::{Deserialize, Serialize};

/// Containers the player opens.
pub const VIDEO: &[&str] = &["mkv", "mp4"];

/// Subtitle formats loaded from a torrent beside its video.
pub const SUBTITLES: &[&str] = &["srt", "ass", "ssa", "vtt"];

/// Larger subtitle files are not loaded. Real ones are well under 1 MiB.
pub const SIDECAR_MAX_BYTES: u64 = 4 << 20;

/// At most this many sidecars are loaded for one video.
pub const SIDECARS_MAX: usize = 16;

/// One entry of a torrent's file list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentFile {
    /// Path inside the torrent, joined with `/`.
    pub path: String,
    pub size: u64,
}

impl TorrentFile {
    pub fn new(path: impl Into<String>, size: u64) -> Self {
        Self {
            path: path.into(),
            size,
        }
    }

    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    fn folder(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(folder, _)| folder)
    }

    fn extension(&self) -> Option<String> {
        let (stem, extension) = self.name().rsplit_once('.')?;
        (!stem.is_empty()).then(|| extension.to_ascii_lowercase())
    }

    fn stem(&self) -> &str {
        let name = self.name();
        name.rsplit_once('.')
            .map_or(name, |(stem, _)| if stem.is_empty() { name } else { stem })
    }

    fn has_extension(&self, list: &[&str]) -> bool {
        self.extension().is_some_and(|e| list.contains(&e.as_str()))
    }
}

/// Indexes of the files the player can open, largest first.
pub fn videos(files: &[TorrentFile]) -> Vec<usize> {
    let mut found: Vec<usize> = (0..files.len())
        .filter(|&i| files[i].has_extension(VIDEO))
        .collect();
    found.sort_by_key(|&i| std::cmp::Reverse(files[i].size));
    found
}

/// The file chosen when the viewer does not pick one: the largest video,
/// which skips samples and extras.
pub fn default_video(files: &[TorrentFile]) -> Option<usize> {
    videos(files).first().copied()
}

/// Words in a path that mark a file as something other than the work.
fn extra(file: &TorrentFile) -> bool {
    let lower = file.path.to_lowercase();
    lower
        .split(['/', '.', '_', '-', ' ', '(', ')', '[', ']'])
        .any(|w| {
            matches!(
                w,
                "sample" | "trailer" | "teaser" | "extras" | "featurettes" | "featurette" | "bonus"
            )
        })
        || lower.contains("behind the scenes")
        || lower.contains("making of")
}

/// The video a provider named, matched by its whole path or its last
/// parts, when exactly one file matches.
pub fn named_video(files: &[TorrentFile], wanted: Option<&str>) -> Option<usize> {
    let wanted = wanted?.replace('\\', "/");
    let wanted = wanted.trim_matches('/');
    if wanted.is_empty() {
        return None;
    }
    let videos = videos(files);
    if let Some(&exact) = videos.iter().find(|&&i| files[i].path == wanted) {
        return Some(exact);
    }
    let suffix = format!("/{wanted}");
    let mut found = videos
        .into_iter()
        .filter(|&i| files[i].path.ends_with(&suffix));
    match (found.next(), found.next()) {
        (Some(i), None) => Some(i),
        _ => None,
    }
}

/// The file that holds the wanted work, or `None` when the choice is the
/// viewer's. For an episode, the largest video named with its season and
/// episode. For a film, the largest video that is not a sample or extra,
/// when it clearly dominates: a torrent of several similar videos is
/// ambiguous.
pub fn choose_video(files: &[TorrentFile], episode: Option<(u32, u32)>) -> Option<usize> {
    let found = videos(files);
    match episode {
        Some(wanted) => found.into_iter().find(|&i| {
            crate::policy::names::episode_in(files[i].name()) == Some(wanted)
                || crate::policy::names::episode_in(&files[i].path) == Some(wanted)
        }),
        None => {
            let main: Vec<usize> = found.into_iter().filter(|&i| !extra(&files[i])).collect();
            match main.as_slice() {
                [] => None,
                [only] => Some(*only),
                [first, second, ..] => {
                    (files[*first].size >= files[*second].size.saturating_mul(2)).then_some(*first)
                }
            }
        }
    }
}

/// A subtitle file shipped beside a video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sidecar {
    pub index: usize,
    /// Two-letter code where known, from the file or folder name.
    pub language: Option<String>,
    pub forced: bool,
}

/// The subtitle files that belong to `video`: files named after it in its
/// folder, files in a subtitle folder named after it, and, when the torrent
/// has only one video, every subtitle file.
pub fn sidecars(files: &[TorrentFile], video: usize) -> Vec<Sidecar> {
    let Some(target) = files.get(video) else {
        return Vec::new();
    };
    let stem = target.stem().to_lowercase();
    let only_video = videos(files).len() == 1;
    let mut found: Vec<Sidecar> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.has_extension(SUBTITLES) && f.size > 0 && f.size <= SIDECAR_MAX_BYTES)
        .filter(|(_, f)| {
            // The video's name, then the end or a separator, so `Film10.srt`
            // does not belong to `Film1.mkv`.
            let named = f.folder() == target.folder()
                && f.stem()
                    .to_lowercase()
                    .strip_prefix(&stem)
                    .is_some_and(|rest| {
                        rest.is_empty() || rest.starts_with(['.', '_', '-', ' ', '[', '('])
                    });
            let in_named_folder = f
                .folder()
                .split('/')
                .any(|part| part.to_lowercase() == stem);
            named || in_named_folder || only_video
        })
        .map(|(index, f)| {
            // Tokens after the video's name, then the folder names.
            let name = f.stem().to_lowercase();
            let rest = name.strip_prefix(&stem).unwrap_or(&name);
            let tokens: Vec<&str> = rest
                .split(['.', '_', '-', ' ', '[', ']', '(', ')'])
                .filter(|t| !t.is_empty())
                .collect();
            Sidecar {
                index,
                language: tokens.iter().rev().find_map(|t| language(t)),
                forced: tokens.contains(&"forced"),
            }
        })
        .collect();
    found.truncate(SIDECARS_MAX);
    found
}

/// A language from a file name token: a known two- or three-letter code
/// or an English language name.
fn language(token: &str) -> Option<String> {
    let token = token.to_ascii_lowercase();
    LANGUAGES.iter().find_map(|(two, three, name)| {
        let known = token == *two
            || token == *three
            || normalize_language(&token) == *two && token.len() == 3
            || token == name.to_ascii_lowercase();
        known.then(|| (*two).to_owned())
    })
}

/// Release tags that end the title part of a release name.
const TAGS: &[&str] = &[
    "2160p",
    "1080p",
    "1080i",
    "720p",
    "576p",
    "480p",
    "4k",
    "uhd",
    "hdr",
    "hdr10",
    "bluray",
    "blu-ray",
    "bdrip",
    "brrip",
    "bdremux",
    "remux",
    "web",
    "web-dl",
    "webdl",
    "webrip",
    "hdtv",
    "dvdrip",
    "x264",
    "x265",
    "h264",
    "h265",
    "hevc",
    "avc",
    "xvid",
    "10bit",
    "proper",
    "repack",
    "extended",
    "unrated",
    "remastered",
    "dts",
    "aac",
    "ac3",
    "atmos",
    "imax",
];

fn is_year(token: &str) -> bool {
    token.len() == 4
        && token.bytes().all(|b| b.is_ascii_digit())
        && (1900..=2099).contains(&token.parse::<u32>().unwrap_or(0))
}

/// `S01E02`, `s1e2` or `S01E02E03`.
fn is_episode(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix('s') else {
        return false;
    };
    let Some((season, episode)) = rest.split_once('e') else {
        return false;
    };
    !season.is_empty()
        && season.bytes().all(|b| b.is_ascii_digit())
        && !episode.is_empty()
        && episode
            .split('e')
            .all(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit()))
}

/// A readable title from a release or file name, such as
/// `Night of the Living Dead (1968)` from
/// `Night.of.the.Living.Dead.1968.1080p.BluRay.x264-GRP.mkv`. Release tags,
/// group names and bracketed site names are dropped. The viewer can correct it.
pub fn provisional_title(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or(name);
    let name = match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (VIDEO.contains(&ext.to_ascii_lowercase().as_str())
                    || ext.eq_ignore_ascii_case("torrent")) =>
        {
            stem
        }
        _ => name,
    };
    // Drop bracketed site and group names. Parentheses only separate words,
    // so a parenthesized year is still found.
    let mut cleaned = String::new();
    let mut depth = 0usize;
    for c in name.chars() {
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            '(' | ')' if depth == 0 => cleaned.push(' '),
            _ if depth == 0 => cleaned.push(c),
            _ => {}
        }
    }
    let spaced = cleaned.replace(['.', '_'], " ");
    let mut words: Vec<String> = Vec::new();
    let mut year = None;
    for token in spaced.split_whitespace() {
        // A group suffix such as `x264-GRP` still counts as its tag.
        let tag = token
            .split('-')
            .next()
            .unwrap_or(token)
            .to_ascii_lowercase();
        if TAGS.contains(&token.to_ascii_lowercase().as_str()) || TAGS.contains(&tag.as_str()) {
            break;
        }
        if is_episode(token) {
            words.push(token.to_ascii_uppercase());
            break;
        }
        if is_year(token) && !words.is_empty() {
            year = Some(token.to_owned());
            break;
        }
        words.push(token.to_owned());
    }
    // A trailing separator left by `Title - 2019` or similar.
    while words
        .last()
        .is_some_and(|w| w.chars().all(|c| !c.is_alphanumeric()))
    {
        words.pop();
    }
    let mut title = words.join(" ");
    if title.is_empty() {
        title = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    if title.is_empty() {
        return "Untitled".into();
    }
    if let Some(year) = year {
        title = format!("{title} ({year})");
    }
    title
}

/// What a video's path says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// The film or series to look for, without a year. Empty when nothing
    /// names it.
    pub title: String,
    pub episode: Option<(u32, u32)>,
}

/// Read a video's film or series and episode out of its path. The folders
/// name the series of a file that has only its number: `Show/Season 1/
/// S01E02.mkv`.
pub fn named(path: &str) -> Named {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let Some((file, folders)) = parts.split_last() else {
        return Named {
            title: String::new(),
            episode: None,
        };
    };
    let episode = episode_in(file);
    let mut title = before_number(file);
    if episode.is_some() && title.is_empty() {
        title = folders
            .iter()
            .rev()
            .take(2)
            .map(|folder| before_number(folder))
            .find(|title| !title.is_empty())
            .unwrap_or_default();
    }
    Named { title, episode }
}

/// The name a file or folder starts with, before its year, season or
/// episode.
fn before_number(name: &str) -> String {
    let title = provisional_title(name);
    let tokens: Vec<&str> = title.split_whitespace().collect();
    let numbered = |at: usize| {
        let token = tokens[at].to_ascii_lowercase();
        let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        episode_in(&token).is_some()
            || token.strip_prefix('s').is_some_and(digits)
            || (token == "season" && tokens.get(at + 1).is_some_and(|n| digits(n)))
            || token
                .strip_prefix('(')
                .and_then(|t| t.strip_suffix(')'))
                .is_some_and(is_year)
    };
    let end = (0..tokens.len())
        .find(|&at| numbered(at))
        .unwrap_or(tokens.len());
    tokens[..end]
        .join(" ")
        .trim_end_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '!' | '?' | '.'))
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_named_file_wins_over_the_largest() {
        let files = [
            TorrentFile::new("Pack/Extras/Making of.mkv", 900),
            TorrentFile::new("Pack/Film.mkv", 800),
            TorrentFile::new("Pack/Film.nfo", 1),
        ];
        assert_eq!(named_video(&files, Some("Film.mkv")), Some(1));
        assert_eq!(
            named_video(&files, Some("Pack/Extras/Making of.mkv")),
            Some(0)
        );
        assert_eq!(named_video(&files, Some("Film.nfo")), None);
        assert_eq!(named_video(&files, Some("ilm.mkv")), None);
        assert_eq!(named_video(&files, None), None);
        let twins = [
            TorrentFile::new("A/Film.mkv", 1),
            TorrentFile::new("B/Film.mkv", 1),
        ];
        assert_eq!(named_video(&twins, Some("Film.mkv")), None);
        let nested = [
            TorrentFile::new("Pack/Film.mp4", 1),
            TorrentFile::new("Alternate/Pack/Film.mp4", 9),
        ];
        assert_eq!(named_video(&nested, Some("Pack/Film.mp4")), Some(0));
    }

    fn files(list: &[(&str, u64)]) -> Vec<TorrentFile> {
        list.iter().map(|(p, s)| TorrentFile::new(*p, *s)).collect()
    }

    #[test]
    fn the_largest_video_is_the_default() {
        let list = files(&[
            ("Movie/Sample/sample.mkv", 50),
            ("Movie/Movie.mkv", 7000),
            ("Movie/Movie.avi", 9000),
            ("Movie/Extras/Making of.MP4", 300),
            ("Movie/Movie.nfo", 1),
        ]);
        assert_eq!(videos(&list), [1, 3, 0]);
        assert_eq!(default_video(&list), Some(1));
        assert_eq!(default_video(&files(&[("a.avi", 1)])), None);
    }

    #[test]
    fn the_work_is_chosen_from_packs_and_extras() {
        let film = files(&[
            ("Film/Sample/film-sample.mkv", 50),
            ("Film/Extras/Making of.mkv", 900),
            ("Film/Film.2019.1080p.mkv", 700),
        ]);
        assert_eq!(choose_video(&film, None), Some(2));
        let two = files(&[("a/Part1.mkv", 700), ("a/Part2.mkv", 650)]);
        assert_eq!(
            choose_video(&two, None),
            None,
            "two similar videos are ambiguous"
        );
        let pack = files(&[
            ("Show.S01/Show.S01E01.1080p.mkv", 900),
            ("Show.S01/Show.S01E02.1080p.mkv", 950),
            ("Show.S01/Show.S01E03.1080p.mkv", 940),
        ]);
        assert_eq!(choose_video(&pack, Some((1, 2))), Some(1));
        assert_eq!(choose_video(&pack, Some((1, 9))), None);
    }

    #[test]
    fn sidecars_named_after_the_video_with_languages() {
        let list = files(&[
            ("Pack/Show.S01E01.mkv", 900),
            ("Pack/Show.S01E02.mkv", 900),
            ("Pack/Show.S01E01.en.srt", 10),
            ("Pack/Show.S01E01.fre.forced.srt", 10),
            ("Pack/Show.S01E02.de.srt", 10),
            ("Pack/Subs/Show.S01E01/3_Spanish.ass", 10),
            ("Pack/Show.S01E01.huge.srt", SIDECAR_MAX_BYTES + 1),
            ("Pack/Show.S01E01.empty.srt", 0),
            ("Pack/Show.S01E01.idx", 10),
        ]);
        let found = sidecars(&list, 0);
        assert_eq!(
            found,
            [
                Sidecar {
                    index: 2,
                    language: Some("en".into()),
                    forced: false
                },
                Sidecar {
                    index: 3,
                    language: Some("fr".into()),
                    forced: true
                },
                Sidecar {
                    index: 5,
                    language: Some("es".into()),
                    forced: false
                },
            ]
        );
        assert_eq!(sidecars(&list, 1).len(), 1);
        assert!(sidecars(&list, 99).is_empty());
    }

    #[test]
    fn a_longer_name_is_another_video() {
        let list = files(&[
            ("Film1.mkv", 900),
            ("Film10.mkv", 900),
            ("Film10.en.srt", 10),
            ("Film1.en.srt", 10),
        ]);
        let found: Vec<_> = sidecars(&list, 0).into_iter().map(|s| s.index).collect();
        assert_eq!(found, [3]);
    }

    #[test]
    fn a_single_video_takes_every_subtitle() {
        let list = files(&[
            ("Film (1968)/Film.1968.mkv", 900),
            ("Film (1968)/Subs/English.srt", 10),
            ("Film (1968)/Subs/2_Turkish.srt", 10),
            ("Film (1968)/Subs/notes.srt", 10),
        ]);
        let languages: Vec<_> = sidecars(&list, 0).into_iter().map(|s| s.language).collect();
        assert_eq!(languages, [Some("en".into()), Some("tr".into()), None]);
    }

    #[test]
    fn a_path_names_its_series_and_episode() {
        for (path, title, episode) in [
            (
                "D:\\Series\\Coastline\\Coastline.2019.S01E02.720p.mkv",
                "Coastline",
                Some((1, 2)),
            ),
            (
                "Coastline.S01/The_Coast.s01e03.mkv",
                "The Coast",
                Some((1, 3)),
            ),
            (
                "[grp] Coastline - 1x04 - Ebb.mkv",
                "Coastline",
                Some((1, 4)),
            ),
            ("Coastline - S01 E05.mkv", "Coastline", Some((1, 5))),
            // Only the folders name the series.
            (
                "/tv/Coastline/Season 1/S01E06.mkv",
                "Coastline",
                Some((1, 6)),
            ),
            (
                "/tv/Coastline Season 1/S01E06.mkv",
                "Coastline",
                Some((1, 6)),
            ),
            ("S01E07.mkv", "", Some((1, 7))),
            // A number that is part of a name stays.
            ("24.S02E01.mkv", "24", Some((2, 1))),
            ("1917.2019.2160p.UHD.mkv", "1917", None),
            (
                "Night.of.the.Living.Dead.1968.mkv",
                "Night of the Living Dead",
                None,
            ),
        ] {
            let read = named(path);
            assert_eq!(
                (read.title.as_str(), read.episode),
                (title, episode),
                "{path}"
            );
        }
    }

    #[test]
    fn provisional_titles_from_release_names() {
        for (name, title) in [
            (
                "Night.of.the.Living.Dead.1968.1080p.BluRay.x264-GRP.mkv",
                "Night of the Living Dead (1968)",
            ),
            ("The_Show.S01E02.Pilot.720p.WEB-DL", "The Show S01E02"),
            (
                "[site.example] Coastline (2019) [1080p] [WEBRip]",
                "Coastline (2019)",
            ),
            ("1917.2019.2160p.UHD.mkv", "1917 (2019)"),
            ("Big Buck Bunny", "Big Buck Bunny"),
            ("Folder/clip.mp4", "clip"),
            ("Title - 2160p", "Title"),
            ("x264", "x264"),
            ("", "Untitled"),
        ] {
            assert_eq!(provisional_title(name), title, "{name}");
        }
    }
}
