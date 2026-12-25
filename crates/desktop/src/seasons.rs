//! Downloading a season, or one episode, for offline viewing. An episode
//! with a source is downloaded at once, and one that a torrent already saved
//! for the series holds gets its source from there: a season pack is found
//! once. The rest are written down as wanted. The background searches for
//! each of them (see `background::follow`) and starts its download.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, anyhow};
use torflix_core::policy::follow::{Number, find};
use torflix_core::policy::jobs::Job;
use torflix_core::policy::names::words;
use torflix_core::policy::release::{Candidate, Locator, Provenance};
use torflix_core::policy::torrent::{named, videos};
use torflix_core::{ProfileId, Work, WorkId, WorkKind};
use torflix_store::{CatalogLink, NewSource, NewTorrent, Repo, SavedCatalog, SavedSource, now_ms};
use torflix_torrent::Metainfo;

use crate::sources;

/// What asking for episodes did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// Downloads that were queued, and their size together.
    pub started: usize,
    pub size: u64,
    /// Episodes that are on this computer or among the downloads already.
    pub here: usize,
    /// Episodes the background looks for a source of.
    pub searching: usize,
}

/// A torrent of several videos that an episode of the series plays from.
struct Pack {
    source: SavedSource,
    metainfo: Metainfo,
}

/// Where an episode can be downloaded from now.
enum Found {
    Work(WorkId),
    /// It is a file of the viewer's own.
    Here,
    Nowhere,
}

fn packs(r: &Repo, catalog: i64) -> Result<Vec<Pack>> {
    let mut packs = Vec::new();
    for source in r.series_sources(catalog)? {
        match torflix_torrent::saved(&r.metainfo(&source.info_hash)?) {
            Ok(metainfo) if videos(&metainfo.files).len() > 1 => {
                packs.push(Pack { source, metainfo })
            }
            Ok(_) => {}
            Err(e) => log::warn!("Cannot read a saved torrent: {e:#}"),
        }
    }
    Ok(packs)
}

/// The library title of an episode, made from a saved pack when there is
/// none yet and a pack holds the episode.
fn source_of(r: &Repo, saved: &SavedCatalog, packs: &[Pack], number: Number) -> Result<Found> {
    let link = CatalogLink {
        id: saved.id,
        episode: Some(number),
    };
    if let Some(work) = r.work_for(&link)? {
        return Ok(match work.kind {
            WorkKind::Torrent { .. } => Found::Work(work.id),
            WorkKind::LocalFile { .. } => Found::Here,
        });
    }
    let Some(episode) = find(&saved.episodes, number) else {
        return Ok(Found::Nowhere);
    };
    for Pack { source, metainfo } in packs {
        // Judged as Find sources judges a pack: the file must be named as
        // this episode of this series.
        let mut listed = Candidate::new(
            metainfo.name.clone(),
            Locator::Magnet(format!("magnet:?xt=urn:btih:{}", metainfo.info_hash)),
            Provenance::default(),
        );
        listed.pack = true;
        // The torrent may hold another show as well. Files of this one are
        // named like it, or like the file the series has from there.
        let show = |path: &str| words(&named(path).title);
        let names = [words(&saved.title.name), show(&source.path)];
        let (indexes, files): (Vec<usize>, Vec<_>) = metainfo
            .files
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, file)| {
                let name = show(&file.path);
                name.is_empty() || names.contains(&name)
            })
            .unzip();
        let Ok(Some(chosen)) = sources::video_for(&listed, &files, &saved.title, Some(episode))
        else {
            continue;
        };
        let file = indexes[chosen];
        let source = NewSource {
            torrent: NewTorrent {
                info_hash: metainfo.info_hash.clone(),
                name: metainfo.name.clone(),
                metainfo: metainfo.bytes.clone(),
                file,
                path: metainfo.files[file].path.clone(),
                size: metainfo.files[file].size,
            },
            quality: source.quality.clone(),
            height: source.height,
            hdr: source.hdr.clone(),
            edition: source.edition.clone(),
            provenance: source.provenance.clone(),
            verified: None,
        };
        let title = sources::work_title(&saved.title, Some(episode));
        match r.add_catalog_torrent(&link, &title, &source) {
            Ok(added) => return Ok(Found::Work(added.work().id)),
            // The viewer has it as another title.
            Err(e) => log::info!("A saved pack's file is not used: {e:#}"),
        }
    }
    Ok(Found::Nowhere)
}

/// The library title of an episode that the torrent `playing` plays from
/// holds as well: the next one of a season pack. None when it holds no file
/// that is surely that episode.
pub fn from_playing(
    r: &Repo,
    saved: &SavedCatalog,
    number: Number,
    playing: WorkId,
) -> Result<Option<Work>> {
    let Some(WorkKind::Torrent { info_hash, .. }) = r.work(playing)?.map(|w| w.kind) else {
        return Ok(None);
    };
    let mut packs = packs(r, saved.id)?;
    packs.retain(|pack| pack.source.info_hash.eq_ignore_ascii_case(&info_hash));
    match source_of(r, saved, &packs, number)? {
        Found::Work(work) => r.work(work),
        Found::Here | Found::Nowhere => Ok(None),
    }
}

/// Download `numbers` of a series for `profile` into `root`: at once where a
/// source is known, and once one is found for the others.
pub fn ask(
    r: &Repo,
    profile: ProfileId,
    catalog: i64,
    numbers: &[Number],
    root: &Path,
) -> Result<Asked> {
    let saved = r
        .catalog(catalog)?
        .ok_or_else(|| anyhow!("The series is no longer saved"))?;
    let packs = packs(r, catalog)?;
    let mut asked = Asked::default();
    for &number in numbers {
        match source_of(r, &saved, &packs, number)? {
            Found::Here => asked.here += 1,
            Found::Work(work) => match r.start_download(profile, work, root)? {
                (download, true) => {
                    asked.started += 1;
                    asked.size += download.size;
                }
                (_, false) => asked.here += 1,
            },
            Found::Nowhere => {
                r.want_download(profile, catalog, number)?;
                // Now, also when the background would look again much later.
                r.enqueue(&lookup(catalog, number), now_ms(), 0)?;
                asked.searching += 1;
            }
        }
    }
    Ok(asked)
}

/// The episodes of a series that `profile` has as files or downloads, or
/// waits for.
pub fn held(r: &Repo, profile: ProfileId, catalog: i64) -> Result<HashSet<Number>> {
    let mut held: HashSet<Number> = r
        .wanted_downloads()?
        .into_iter()
        .filter(|w| w.profile == profile && w.catalog == catalog)
        .map(|w| w.episode)
        .collect();
    let kept: HashSet<WorkId> = r
        .downloads()?
        .into_iter()
        .filter(|d| d.kept_by(profile))
        .filter_map(|d| d.work)
        .collect();
    for (number, (work, ..)) in r.episode_progress(profile, catalog)? {
        if kept.contains(&work)
            || r.work(work)?
                .is_some_and(|w| matches!(w.kind, WorkKind::LocalFile { .. }))
        {
            held.insert(number);
        }
    }
    Ok(held)
}

/// The search for a source of an episode.
pub fn lookup(catalog: i64, number: Number) -> Job {
    Job::Lookup {
        catalog,
        season: number.0,
        number: number.1,
    }
}

/// Save the source found for a wanted episode, and return its library title.
/// None when nobody wants it any more: the viewer stopped looking while it
/// was searched for.
pub fn save_found(
    r: &Repo,
    link: &CatalogLink,
    title: &str,
    source: &NewSource,
) -> Result<Option<WorkId>> {
    let wanted = r.wanted_downloads()?;
    if !wanted
        .iter()
        .any(|w| (w.catalog, Some(w.episode)) == (link.id, link.episode))
    {
        return Ok(None);
    }
    Ok(Some(r.add_catalog_torrent(link, title, source)?.work().id))
}

/// Start the downloads of the wanted episodes that have a source by now.
/// Returns how many were settled.
pub fn settle(r: &Repo, root: &Path) -> Result<usize> {
    let wanted = r.wanted_downloads()?;
    let mut settled = 0;
    let mut series: Vec<i64> = wanted.iter().map(|w| w.catalog).collect();
    series.sort();
    series.dedup();
    for catalog in series {
        let Some(saved) = r.catalog(catalog)? else {
            continue;
        };
        let packs = packs(r, catalog)?;
        for want in wanted.iter().filter(|w| w.catalog == catalog) {
            match source_of(r, &saved, &packs, want.episode)? {
                Found::Nowhere => continue,
                Found::Here => {}
                Found::Work(work) => {
                    r.start_download(want.profile, work, root)?;
                }
            }
            r.forget_wanted(want.profile, catalog, want.episode)?;
            settled += 1;
        }
    }
    Ok(settled)
}

#[cfg(test)]
mod tests {
    use torflix_core::catalog::{CatalogEpisode, CatalogTitle, TitleKind};
    use torflix_store::Db;

    use super::*;

    /// The metainfo of a torrent of files of 1000 bytes.
    fn torrent(name: &str, files: &[&str]) -> Vec<u8> {
        let list: String = files
            .iter()
            .map(|f| format!("d6:lengthi1000e4:pathl{}:{f}ee", f.len()))
            .collect();
        let info = format!(
            "d5:filesl{list}e4:name{}:{name}12:piece lengthi16384e6:pieces20:{}e",
            name.len(),
            "p".repeat(20)
        );
        format!("d4:info{info}e").into_bytes()
    }

    fn save(r: &Repo) -> Result<i64> {
        let title = CatalogTitle {
            kind: TitleKind::Series,
            name: "Coastline".into(),
            original_name: None,
            year: Some(2020),
            original_language: None,
            overview: String::new(),
            runtime: None,
            status: String::new(),
            genres: Vec::new(),
            poster: None,
            ids: Vec::new(),
            releases: Vec::new(),
            credits: Vec::new(),
            seasons: vec![1],
            network: None,
            timezone: None,
        };
        let episodes: Vec<_> = (1..=4)
            .map(|n| CatalogEpisode {
                season: 1,
                number: Some(n),
                name: format!("Part {n}"),
                date: Some("2020-01-01".into()),
                stamp_ms: None,
                special: false,
                providers: Vec::new(),
                conflict: None,
                released: None,
            })
            .collect();
        r.save_catalog(&title, &episodes)
    }

    fn add(r: &Repo, catalog: i64, number: Number, metainfo: &[u8]) -> Result<WorkId> {
        let (link, source) = found(catalog, number, metainfo)?;
        Ok(r.add_catalog_torrent(&link, "Coastline", &source)?
            .work()
            .id)
    }

    fn found(catalog: i64, number: Number, metainfo: &[u8]) -> Result<(CatalogLink, NewSource)> {
        let read = torflix_torrent::saved(metainfo)?;
        let file = read
            .files
            .iter()
            .position(|f| f.path.contains(&format!("E0{}", number.1)))
            .unwrap();
        let link = CatalogLink {
            id: catalog,
            episode: Some(number),
        };
        let source = NewSource {
            torrent: NewTorrent {
                info_hash: read.info_hash,
                name: read.name,
                metainfo: read.bytes,
                file,
                path: read.files[file].path.clone(),
                size: read.files[file].size,
            },
            quality: "1080p".into(),
            height: Some(1080),
            hdr: None,
            edition: None,
            provenance: "torznab".into(),
            verified: None,
        };
        Ok((link, source))
    }

    /// One episode of a pack is in the library. Asking for the season
    /// downloads every episode the pack holds from it, and leaves the one it
    /// lacks to the background, which settles it once it has a source.
    #[test]
    fn a_saved_pack_serves_the_rest_of_its_season() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let root = std::env::temp_dir().join("torflix-no-such-root");
            let catalog = save(r)?;
            add(
                r,
                catalog,
                (1, 1),
                &torrent(
                    "Coastline.S01",
                    &[
                        "Coastline.S01E01.1080p.mkv",
                        "Coastline.S01E02.1080p.mkv",
                        // Another show's file is not this episode.
                        "Coastline.Legacy.S01E03.1080p.mkv",
                        "Coastline.S01E02.en.srt",
                    ],
                ),
            )?;
            let season = [(1, 1), (1, 2), (1, 3), (1, 4)];
            let asked = ask(r, ada, catalog, &season, &root)?;
            assert_eq!(
                asked,
                Asked {
                    started: 2,
                    size: 2000,
                    here: 0,
                    searching: 2
                }
            );
            let files: Vec<_> = r.downloads()?.into_iter().map(|d| d.file).collect();
            assert_eq!(files, [0, 1]);
            assert_eq!(held(r, ada, catalog)?, HashSet::from(season));
            // Asked again, nothing starts twice.
            let again = ask(r, ada, catalog, &season, &root)?;
            assert_eq!((again.started, again.here), (0, 2));
            assert_eq!(settle(r, &root)?, 0, "neither has a source yet");

            // However the third gets one, its download starts.
            add(
                r,
                catalog,
                (1, 3),
                &torrent("Coastline.S01E03", &["Coastline.S01E03.720p.mkv"]),
            )?;
            assert_eq!(settle(r, &root)?, 1);
            assert_eq!(r.downloads()?.len(), 3);
            let left: Vec<_> = r.wanted_downloads()?.iter().map(|w| w.episode).collect();
            assert_eq!(left, [(1, 4)]);

            // Downloaded by hand, it is not waited for: cancelling that
            // download must not start it again.
            let fourth = torrent("Coastline.S01E04", &["Coastline.S01E04.720p.mkv"]);
            let work = add(r, catalog, (1, 4), &fourth)?;
            r.start_download(ada, work, &root)?;
            assert!(r.wanted_downloads()?.is_empty());

            // One whose files are gone is not here: asked for again, or
            // wanted by another profile, it downloads again.
            use torflix_core::policy::download::State;
            let lose = || {
                let id = r.download_for_work(work)?.unwrap().id;
                r.set_download_state(id, State::Missing, None)
            };
            let state = || Ok::<_, anyhow::Error>(r.download_for_work(work)?.unwrap().state);
            lose()?;
            let again = ask(r, ada, catalog, &[(1, 4)], &root)?;
            assert_eq!((again.started, again.here), (1, 0));
            assert_eq!(state()?, State::Queued);
            lose()?;
            let grace = r.create_profile("Grace")?.id;
            r.want_download(grace, catalog, (1, 4))?;
            assert_eq!(settle(r, &root)?, 1);
            assert_eq!(state()?, State::Queued);
            Ok(())
        })
        .unwrap();
    }

    /// A torrent can hold more than one show. Only the files named like the
    /// one the series has from it are its episodes, also once the series
    /// plays that episode from somewhere else.
    #[test]
    fn a_pack_of_two_shows_serves_only_its_own() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let root = std::env::temp_dir().join("torflix-no-such-root");
            let catalog = save(r)?;
            let both = [
                "Coastline.S01E01.1080p.mkv",
                "Ridgeline.S01E02.1080p.mkv",
                "Ridgeline.S01E03.1080p.mkv",
                "Coastline.S01E03.1080p.mkv",
            ];
            add(r, catalog, (1, 1), &torrent("Two.Shows", &both))?;
            let better = torrent("Coastline.S01E01", &["Coastline.S01E01.2160p.mkv"]);
            let work = add(r, catalog, (1, 1), &better)?;
            r.use_source(work, &torflix_torrent::saved(&better)?.info_hash, 0)?;
            let asked = ask(r, ada, catalog, &[(1, 2), (1, 3)], &root)?;
            assert_eq!((asked.started, asked.searching), (1, 1));
            assert_eq!(r.downloads()?[0].file, 3);
            assert_eq!(r.wanted_downloads()?[0].episode, (1, 2));
            Ok(())
        })
        .unwrap();
    }

    /// What is found after the viewer stopped looking is not saved.
    #[test]
    fn a_source_nobody_waits_for_is_not_saved() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let catalog = save(r)?;
            let one = torrent("Coastline.S01E01", &["Coastline.S01E01.720p.mkv"]);
            let (link, source) = found(catalog, (1, 1), &one)?;
            assert_eq!(save_found(r, &link, "Coastline", &source)?, None);
            assert!(r.work_for(&link)?.is_none());
            r.want_download(ada, catalog, (1, 1))?;
            assert!(save_found(r, &link, "Coastline", &source)?.is_some());
            Ok(())
        })
        .unwrap();
    }
}
