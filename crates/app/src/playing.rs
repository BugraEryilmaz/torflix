//! What is read from the library before a title plays, for whichever player.

use std::path::{Path, PathBuf};

use torflix_core::policy::download::State;
use torflix_core::{ProfileId, TrackRule, WorkId};
use torflix_store::{Store, WorkContext};

use crate::home::Source;
use crate::{sources, subtitles};

/// A source measured this recently is not judged again as it starts.
pub const MEASURED_MS: i64 = 5 * 60_000;

/// What the session learned before opening, from the library.
#[derive(Default)]
pub struct Prepared {
    pub context: WorkContext,
    pub rule: Option<TrackRule>,
    /// Remembered delays for this file, by subtitle.
    pub delays: Vec<(String, i64)>,
    /// What delays are remembered under.
    pub media: String,
    /// The file or release name, to match subtitles against.
    pub release: Option<String>,
    /// Subtitle files handed to the player at start.
    pub externals: usize,
    /// Subtitle files of the release that are still being read while it
    /// plays: true until each has been handed to the player or given up.
    pub late: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Playing a completed download, without the network.
    pub offline: bool,
    /// Something the viewer should know before it plays.
    pub notice: Option<String>,
    /// Seconds the title runs, known or usual, to tell a source too slow
    /// to play it. None for a title outside the catalog.
    pub runtime: Option<u64>,
    /// Its source was measured moments ago, and chosen knowing its rate.
    pub measured: bool,
}

/// The torrent file's name, to match subtitles made for this release.
pub fn release(metainfo: &[u8], file: usize) -> Option<String> {
    let parsed = torflix_providers::metainfo::Metainfo::parse(metainfo).ok()?;
    let (path, _) = parsed.files.get(file)?;
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    Some(name.to_owned())
}

/// Read what the library knows about the work: its catalog entry, this
/// series' rule, subtitles kept for it and a completed download, which
/// then plays instead of the torrent. Returns the source to open and the
/// subtitle files to hand the player.
pub fn prepare(
    store: &Store,
    saving: Option<(ProfileId, WorkId)>,
    source: Source,
    subtitle_cache: &Path,
    notice: &dyn Fn(&str),
) -> (Prepared, Source, Vec<PathBuf>) {
    let mut prepared = Prepared {
        media: match &source {
            Source::File(path) => subtitles::media_key(None, 0, Some(path)),
            Source::Torrent { info_hash, file } => {
                subtitles::media_key(Some(info_hash), *file, None)
            }
            Source::Trailer(_) => String::new(),
        },
        release: match &source {
            Source::File(path) => path.file_name().map(|n| n.to_string_lossy().into_owned()),
            Source::Torrent { .. } | Source::Trailer(_) => None,
        },
        ..Default::default()
    };
    let Some((profile, work)) = saving else {
        return (prepared, source, Vec::new());
    };
    let media = prepared.media.clone();
    let torrent = match &source {
        Source::Torrent { info_hash, file } => Some((info_hash.clone(), *file)),
        Source::File(_) | Source::Trailer(_) => None,
    };
    let library = store.run_blocking(move |r| {
        let context = r.work_context(work)?;
        let playing = match &torrent {
            Some((hash, file)) => r
                .sources(work)?
                .into_iter()
                .find(|s| s.info_hash == *hash && s.file == *file),
            None => None,
        };
        let rule = match (context.series, context.catalog_id) {
            (true, Some(series)) => r.track_rule(profile, series)?,
            _ => None,
        };
        let delays = r.subtitle_delays(&media)?;
        let matches = r.subtitle_matches(work)?;
        // Of the very file asked for, else of the one its title plays now.
        let own = match &torrent {
            Some((hash, file)) => r.download_of(hash, *file)?,
            None => None,
        };
        let download = match own.filter(|d| d.state == State::Complete) {
            Some(own) => Some(own),
            None => r.download_for_work(work)?,
        };
        Ok((context, rule, delays, matches, download, playing))
    });
    let (context, rule, delays, matches, download, playing) = match library {
        Ok(found) => found,
        Err(e) => {
            log::warn!("Cannot read subtitles and downloads for this title: {e:#}");
            return (prepared, source, Vec::new());
        }
    };
    // What this source's own length was found to be, else the catalog's,
    // else a usual one.
    prepared.runtime = playing
        .as_ref()
        .and_then(|s| s.duration_ms)
        .map(|ms| ms / 1000)
        .or(context.runtime.map(|minutes| u64::from(minutes) * 60))
        .filter(|seconds| *seconds > 0)
        .or(context.catalog_id.map(|_| match context.series {
            true => sources::EPISODE_SECONDS,
            false => sources::FILM_SECONDS,
        }));
    prepared.measured = playing
        .and_then(|s| s.verified_ms)
        .is_some_and(|at| torflix_store::now_ms() - at < MEASURED_MS);
    prepared.context = context;
    prepared.rule = rule;
    prepared.delays = delays;
    let mut files = Vec::new();
    let mut source = source;
    let mut kept_names = Vec::new();
    if let Some(download) = download.filter(|d| d.state == State::Complete) {
        let video = download.video();
        let intact =
            std::fs::metadata(&video).is_ok_and(|m| m.is_file() && m.len() == download.size);
        if intact {
            log::info!("Playing the downloaded copy");
            prepared.offline = true;
            prepared.release = Some(download.file_name.clone());
            // The file that plays, even if the card's source is stale.
            let media = subtitles::media_key(Some(&download.info_hash), download.file, None);
            if media != prepared.media {
                let key = media.clone();
                prepared.delays = store
                    .run_blocking(move |r| r.subtitle_delays(&key))
                    .unwrap_or_default();
                prepared.media = media;
            }
            for file in download.files.iter().filter(|f| f.kind == "subtitle") {
                let path = download.dir().join(&file.name);
                if path.is_file() {
                    files.push(path);
                    kept_names.push(file.name.clone());
                }
            }
            source = Source::File(video);
        } else {
            log::warn!("A completed download is missing its files");
            let id = download.id;
            let _ = store.run_blocking(move |r| {
                r.set_download_state(id, State::Missing, Some(crate::downloads::GONE))
            });
            prepared.notice =
                Some("The downloaded copy is missing, so this streams. Check Downloads.".into());
            notice("The downloaded copy is missing: streaming instead");
        }
    }
    // Subtitles kept for the work that the download does not already hold.
    let fresh: Vec<_> = matches
        .into_iter()
        .filter(|m| !kept_names.contains(&subtitles::tagged_name(&m.name, &m.language)))
        .collect();
    files.extend(subtitles::write_matches(subtitle_cache, work.0, &fresh));
    (prepared, source, files)
}
