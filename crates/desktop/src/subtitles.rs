//! Subtitles for playback: provider keys, subtitles fetched earlier and
//! written out for the player, the names delays are remembered under and
//! the automatic online lookup when the wanted subtitles are missing.

use std::path::{Path, PathBuf};

use torflix_core::policy::tracks::{Need, Track};
use torflix_providers::Http;
use torflix_providers::subtitles::{Candidate, Fetched, Keys, Lookup, fetch_first, search};
use torflix_store::{SubtitleMatch, WorkContext};

use crate::platform::credentials::Credentials;

/// Credential names. The OpenSubtitles login is one entry holding the user
/// name and password on two lines.
pub const SUBDL: &str = "subdl";
pub const OPENSUBTITLES_LOGIN: &str = "opensubtitles-login";

/// Torflix's OpenSubtitles application key, set when Torflix is built or in
/// the environment. Viewers never create one: the provider bans keys handed
/// out to users. Each viewer logs in with their own free account instead.
pub fn opensubtitles_app_key() -> Option<String> {
    std::env::var("TORFLIX_OPENSUBTITLES_KEY")
        .ok()
        .or_else(|| option_env!("TORFLIX_OPENSUBTITLES_KEY").map(str::to_owned))
        .filter(|k| !k.trim().is_empty())
}

pub fn keys(credentials: &Credentials) -> Keys {
    let login = credentials.get(OPENSUBTITLES_LOGIN).and_then(|saved| {
        let (user, password) = saved.split_once('\n')?;
        Some((user.to_owned(), password.to_owned()))
    });
    Keys {
        opensubtitles: opensubtitles_app_key(),
        opensubtitles_login: login,
        subdl: credentials.get(SUBDL),
    }
}

/// Whether any provider can be searched.
pub fn searchable(keys: &Keys) -> bool {
    keys.opensubtitles.is_some() || keys.subdl.is_some()
}

/// The name a media file's subtitle delays are remembered under.
pub fn media_key(info_hash: Option<&str>, file: usize, path: Option<&Path>) -> String {
    match (info_hash, path) {
        (Some(hash), _) => format!("{hash}:{file}"),
        (None, Some(path)) => path.to_string_lossy().into_owned(),
        (None, None) => String::new(),
    }
}

/// A subtitle track by meaning, so its delay survives the player numbering
/// tracks differently next time.
pub fn subtitle_key(track: &Track) -> String {
    format!(
        "{}|{}|{}|{}",
        track.spoken().unwrap_or_default(),
        track.title.as_deref().unwrap_or_default(),
        track.is_forced(),
        track.is_hearing_impaired()
    )
}

/// A file name the player reads the language from: `name.lang.ext`.
pub fn tagged_name(name: &str, language: &str) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "subtitles".into());
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_else(|| "srt".into());
    // A stem that already ends in a language tag would read as that one.
    let stem = stem
        .rsplit_once('.')
        .filter(|(_, tag)| {
            (2..=3).contains(&tag.len()) && tag.chars().all(|c| c.is_ascii_alphabetic())
        })
        .map(|(rest, _)| rest.to_owned())
        .unwrap_or(stem);
    let stem = torflix_core::policy::download::safe_name(&stem).replace('.', " ");
    // The language comes from a provider, so it must not name a folder.
    let language: String = language
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(8)
        .collect();
    let language = if language.is_empty() {
        "und"
    } else {
        &language
    };
    format!("{stem}.{language}.{ext}")
}

/// Write subtitles fetched earlier for `work` into `folder`, for the player.
pub fn write_matches(folder: &Path, work: i64, matches: &[SubtitleMatch]) -> Vec<PathBuf> {
    let mut written = Vec::new();
    if matches.is_empty() {
        return written;
    }
    let folder = folder.join(work.to_string());
    if let Err(e) = std::fs::create_dir_all(&folder) {
        log::warn!("Cannot write subtitles for the player: {e}");
        return written;
    }
    for (i, found) in matches.iter().enumerate() {
        // One folder each, so the player titles it by its tagged name, as
        // a download does.
        let dir = folder.join(i.to_string());
        let path = dir.join(tagged_name(&found.name, &found.language));
        match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &found.body)) {
            Ok(()) => written.push(path),
            Err(e) => log::warn!("Cannot write subtitles for the player: {e}"),
        }
    }
    written
}

/// What to ask the providers for, when the catalog knows the title's IMDb ID.
pub fn lookup(context: &WorkContext, need: &Need, release: Option<String>) -> Option<Lookup> {
    Some(Lookup {
        imdb: context.imdb.clone()?,
        episode: context.released,
        languages: need.languages.clone(),
        release,
        want_forced: false,
        hearing_impaired: need.hearing_impaired,
        fps: None,
    })
}

/// A match fetched and ready to save.
pub fn to_match(candidate: &Candidate, fetched: &Fetched, language: &str) -> SubtitleMatch {
    SubtitleMatch {
        provider: candidate.subtitle.provider.to_owned(),
        provider_id: candidate.subtitle.id.clone(),
        language: if candidate.subtitle.language.is_empty() {
            language.to_owned()
        } else {
            torflix_core::settings::normalize_language(&candidate.subtitle.language)
        },
        forced: candidate.subtitle.forced,
        hearing_impaired: candidate.subtitle.hearing_impaired,
        release: candidate.subtitle.release.clone(),
        name: fetched.name.clone(),
        body: fetched.bytes.clone(),
    }
}

/// What an automatic lookup found.
pub enum Auto {
    Fetched(Box<(Candidate, SubtitleMatch)>),
    /// Results, none strong enough to download without asking.
    Uncertain(Vec<Candidate>),
    Nothing(String),
}

/// Search every provider with a key, then download the best strong match,
/// trying the next one when a download fails. Blocks: run it on a worker.
pub fn auto(http: &Http, keys: &Keys, lookup: &Lookup) -> Auto {
    let found = search(http, keys, lookup);
    for failure in &found.failures {
        log::warn!("Subtitle search failed: {failure}");
    }
    let strong: Vec<Candidate> = found
        .candidates
        .iter()
        .filter(|c| c.strong)
        .cloned()
        .collect();
    if strong.is_empty() {
        return if found.candidates.is_empty() {
            Auto::Nothing(match found.failures.first() {
                Some(failure) => format!("No subtitles found online ({failure})"),
                None => "No subtitles found online".into(),
            })
        } else {
            Auto::Uncertain(found.candidates)
        };
    }
    let (fetched, errors) = fetch_first(http, keys, &strong, lookup, 3);
    for error in &errors {
        log::warn!("Subtitle download failed: {error}");
    }
    match fetched {
        Some((candidate, file)) => {
            let language = lookup.languages.first().cloned().unwrap_or_default();
            let saved = to_match(&candidate, &file, &language);
            Auto::Fetched(Box::new((candidate, saved)))
        }
        None => match errors.first() {
            Some(error) => Auto::Nothing(format!("Subtitles could not be downloaded: {error}")),
            None => Auto::Uncertain(found.candidates),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use torflix_core::policy::tracks::TrackKind;

    #[test]
    fn file_names_carry_the_language_for_the_player() {
        assert_eq!(
            tagged_name("Film.2019.1080p.srt", "en"),
            "Film 2019 1080p.en.srt"
        );
        assert_eq!(tagged_name("Film.fr.ass", "de"), "Film.de.ass");
        assert_eq!(tagged_name("x", "en"), "x.en.srt");
        // A provider's language cannot reach outside the folder.
        assert_eq!(tagged_name("Film.srt", "../../../x"), "Film.x.srt");
        assert_eq!(tagged_name("Film.srt", "..\\"), "Film.und.srt");
    }

    #[test]
    fn delays_are_remembered_by_meaning() {
        let track = Track {
            kind: TrackKind::Subtitle,
            language: Some("eng".into()),
            title: Some("SDH".into()),
            ..Default::default()
        };
        assert_eq!(subtitle_key(&track), "en|SDH|false|true");
        assert_eq!(media_key(Some("ab"), 3, None), "ab:3");
        assert_eq!(media_key(None, 0, Some(Path::new("/x/a.mkv"))), "/x/a.mkv");
    }

    #[test]
    fn cached_matches_are_written_with_their_language() {
        let dir = tempfile::tempdir().unwrap();
        let found = SubtitleMatch {
            provider: "subdl".into(),
            provider_id: "/a.zip".into(),
            language: "en".into(),
            forced: false,
            hearing_impaired: false,
            release: String::new(),
            name: "Film.srt".into(),
            body: b"1\n00:00:01,000 --> 00:00:02,000\nHi\n".to_vec(),
        };
        let written = write_matches(dir.path(), 4, &[found]);
        assert_eq!(written.len(), 1);
        assert!(written[0].ends_with("4/0/Film.en.srt"));
        assert!(written[0].is_file());
    }

    #[test]
    fn lookups_need_an_imdb_id() {
        let need = Need {
            languages: vec!["en".into()],
            hearing_impaired: true,
        };
        assert!(lookup(&WorkContext::default(), &need, None).is_none());
        let context = WorkContext {
            imdb: Some("tt0063350".into()),
            // Subtitles are listed under the number releases have.
            episode: Some((2, 1)),
            released: Some((1, 2)),
            ..Default::default()
        };
        let found = lookup(&context, &need, Some("Film.mkv".into())).unwrap();
        assert_eq!(found.episode, Some((1, 2)));
        assert!(found.hearing_impaired);
    }
}
