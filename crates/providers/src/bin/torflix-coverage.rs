//! Run a catalog of titles through every Phase 0C provider and print a
//! Markdown report: identity and dates from TMDB and TVmaze, torrent sources
//! from the Internet Archive, PeerTube and optionally a Torznab endpoint or
//! RSS feed, and subtitles from OpenSubtitles and SubDL.
//!
//! torflix-coverage [--catalog FILE] [--only NAME]... [--peertube HOST]...
//!                  [--index HOST] [--torznab URL] [--feed URL] [--save DIR]
//!                  [--download-test]
//!
//! Keys come from TORFLIX_TMDB_KEY, TORFLIX_OPENSUBTITLES_KEY,
//! TORFLIX_SUBDL_KEY and TORFLIX_TORZNAB_KEY. A provider without a key is
//! skipped and reported; a Torznab endpoint is asked without one.
//! TORFLIX_OPENSUBTITLES_USER and TORFLIX_OPENSUBTITLES_PASSWORD log in
//! before the download test.
//! `--save` writes every response body to DIR for choosing test fixtures.
//! `--download-test` spends one OpenSubtitles download and fetches one SubDL
//! archive.
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Context;
use torflix_providers::archive::Archive;
use torflix_providers::catalog::{Catalog, Title};
use torflix_providers::matching::{
    EpisodeWant, contains_title, episode_in, hdr_in, height_in, mismatch, season_pack, too_small,
    year_beyond, year_in,
};
use torflix_providers::metainfo::{self, Metainfo};
use torflix_providers::opensubtitles::{self, OpenSubtitles};
use torflix_providers::peertube::PeerTube;
use torflix_providers::subdl::{self, SubDl};
use torflix_providers::tmdb::{self, ReleaseKind, Tmdb};
use torflix_providers::torznab::{self, Item, Torznab};
use torflix_providers::tvmaze::Tvmaze;
use torflix_providers::{Episode, Error, Failure, Http, Kind, Source, Subtitle};

const DEFAULT_PEERTUBE: &[&str] = &["video.blender.org", "vod.newellijay.tv", "fedi.video"];
/// Search results examined per provider before giving up.
const EXAMINE: usize = 5;
/// Regions whose release dates the report lists.
const REGIONS: &[&str] = &["US", "GB", "FR", "DE", "CH", "TR", "KR"];

struct Keys {
    tmdb: Option<String>,
    opensubtitles: Option<String>,
    subdl: Option<String>,
    torznab: Option<String>,
    /// An OpenSubtitles username and password for the download test.
    login: Option<(String, String)>,
}

fn key(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|k| k.trim().to_owned())
        .filter(|k| !k.is_empty())
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (mut catalog, mut only, mut hosts, mut index) = (None, Vec::new(), Vec::new(), None);
    let (mut save, mut download_test) = (None, false);
    let (mut torznab, mut feed) = (None, None);
    while let Some(arg) = args.next() {
        let mut value = |name| args.next().with_context(|| format!("{arg} needs {name}"));
        match arg.as_str() {
            "--catalog" => catalog = Some(PathBuf::from(value("FILE")?)),
            "--only" => only.push(value("NAME")?.to_lowercase()),
            "--peertube" => hosts.push(value("HOST")?),
            "--index" => index = Some(value("HOST")?),
            "--torznab" => torznab = Some(value("URL")?),
            "--feed" => feed = Some(value("URL")?),
            "--save" => save = Some(PathBuf::from(value("DIR")?)),
            "--download-test" => download_test = true,
            _ => anyhow::bail!("unexpected argument {arg}"),
        }
    }
    let text = match catalog {
        Some(path) => {
            std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?
        }
        None => include_str!("../../catalog.toml").to_owned(),
    };
    let catalog = Catalog::parse(&text)?;
    if hosts.is_empty() {
        hosts = DEFAULT_PEERTUBE.iter().map(|h| h.to_string()).collect();
    }
    let keys = Keys {
        tmdb: key("TORFLIX_TMDB_KEY"),
        opensubtitles: key("TORFLIX_OPENSUBTITLES_KEY"),
        subdl: key("TORFLIX_SUBDL_KEY"),
        torznab: key("TORFLIX_TORZNAB_KEY"),
        login: key("TORFLIX_OPENSUBTITLES_USER").zip(key("TORFLIX_OPENSUBTITLES_PASSWORD")),
    };
    let http = Http::new(save)?;
    // A feed is fetched once and matched against every title.
    let feed = feed.map(|url| {
        let start = Instant::now();
        let items = torznab::feed(&http, &url);
        (url, items, start.elapsed())
    });
    let run = Run {
        http: &http,
        keys: &keys,
        hosts,
        index,
        torznab,
        feed,
    };

    let mut out = String::new();
    writeln!(out, "# Provider coverage run\n")?;
    writeln!(
        out,
        "Run at {} by torflix-coverage.\n",
        jiff::Timestamp::now().round(jiff::Unit::Second)?
    )?;
    run.failures(&mut out)?;
    let mut summary = Vec::new();
    let mut downloaded = !download_test;
    for title in catalog
        .title
        .iter()
        .filter(|t| only.is_empty() || only.contains(&t.name.to_lowercase()))
    {
        eprintln!("{}", title.name);
        let row = run.title(title, &mut out, &mut downloaded)?;
        summary.push(row);
    }
    writeln!(out, "## Summary\n")?;
    let mut extra = Vec::new();
    if run.index.is_some() {
        extra.push("Index");
    }
    if run.torznab.is_some() {
        extra.push("Torznab");
    }
    if run.feed.is_some() {
        extra.push("Feed");
    }
    let extra: String = extra.iter().map(|e| format!("{e} | ")).collect();
    writeln!(
        out,
        "| Title | Kind | Archive | PeerTube | {extra}OpenSubtitles | SubDL |"
    )?;
    writeln!(
        out,
        "| --- | --- | --- | --- | {}--- | --- |",
        "--- | ".repeat(extra.matches(" | ").count())
    )?;
    for row in &summary {
        writeln!(out, "| {} |", row.join(" | "))?;
    }
    writeln!(out)?;
    run.calls(&mut out)?;
    print!("{out}");
    Ok(())
}

/// The episode to look for and its name.
type Wanted = (Option<(u32, u32)>, Option<String>);

struct Run<'a> {
    http: &'a Http,
    keys: &'a Keys,
    hosts: Vec<String>,
    index: Option<String>,
    torznab: Option<String>,
    /// The feed URL, its items and how long the fetch took.
    feed: Option<(String, Result<Vec<Item>, Error>, Duration)>,
}

/// The outcome of looking for a usable source at one provider.
struct Found {
    examined: Vec<String>,
    usable: Option<(Source, Metainfo)>,
    elapsed: Duration,
    total: Option<u64>,
    error: Option<Error>,
    /// Matching results that offer only a magnet link, which the probe
    /// cannot check without joining the swarm.
    magnets: usize,
}

impl Run<'_> {
    /// Record what each provider answers to a bad key or an unknown ID.
    fn failures(&self, out: &mut String) -> anyhow::Result<()> {
        writeln!(out, "## Failure responses\n")?;
        let bad = "torflix-invalid-key".to_owned();
        let show = |out: &mut String, label: &str, result: Result<String, Error>| {
            let text = match result {
                Ok(ok) => format!("succeeded: {ok}"),
                Err(e) => e.to_string(),
            };
            writeln!(out, "- {label}: {text}")
        };
        show(
            out,
            "TMDB with a bad key",
            Tmdb::new(self.http, bad.clone())
                .find("tt0063350", Kind::Movie)
                .map(|r| format!("{r:?}")),
        )?;
        let os_query = opensubtitles::Query {
            imdb: "tt0063350",
            episode: None,
            languages: &["en"],
        };
        // Popular searches are answered from a CDN cache before the key is
        // checked. A rarely searched language reaches the API.
        show(
            out,
            "OpenSubtitles with a bad key, popular search",
            OpenSubtitles::new(self.http, bad.clone())
                .search(&os_query)
                .map(|r| format!("{} results", r.len())),
        )?;
        let rare = opensubtitles::Query {
            imdb: "tt0063350",
            episode: None,
            languages: &["eu", "is"],
        };
        show(
            out,
            "OpenSubtitles with a bad key, rare search",
            OpenSubtitles::new(self.http, bad.clone())
                .search(&rare)
                .map(|r| format!("{} results", r.len())),
        )?;
        let sd_query = subdl::Query {
            imdb: "tt0063350",
            episode: None,
            languages: &["en"],
        };
        show(
            out,
            "SubDL with a bad key",
            SubDl::new(self.http, bad)
                .search(&sd_query)
                .map(|r| format!("{} results", r.len())),
        )?;
        if let Some(key) = &self.keys.subdl {
            let unknown = subdl::Query {
                imdb: "tt0000000",
                episode: None,
                languages: &["en"],
            };
            show(
                out,
                "SubDL for an unknown IMDb ID",
                SubDl::new(self.http, key.clone())
                    .search(&unknown)
                    .map(|r| format!("{} results", r.len())),
            )?;
        }
        if let Some(key) = &self.keys.tmdb {
            show(
                out,
                "TMDB for an unknown IMDb ID",
                Tmdb::new(self.http, key.clone())
                    .find("tt0000000", Kind::Movie)
                    .map(|r| format!("{r:?}")),
            )?;
            show(
                out,
                "TMDB for a missing movie",
                Tmdb::new(self.http, key.clone())
                    .details(Kind::Movie, 999_999_999)
                    .map(|t| t.name),
            )?;
        }
        show(
            out,
            "TVmaze for an unknown IMDb ID",
            Tvmaze::new(self.http)
                .lookup(Some("tt0000000"), None)
                .map(|r| format!("{:?}", r.map(|s| s.name))),
        )?;
        show(
            out,
            "Archive for a missing item",
            Archive::new(self.http)
                .sources("torflix-no-such-item-0c")
                .map(|r| format!("{} sources", r.len())),
        )?;
        show(
            out,
            "PeerTube for a missing video",
            PeerTube::new(self.http)
                .sources("video.blender.org", "4b1c2d3e-0c0c-4c0c-8c0c-0c0c0c0c0c0c")
                .map(|r| format!("{} sources", r.len())),
        )?;
        writeln!(out)?;
        Ok(())
    }

    fn title(
        &self,
        title: &Title,
        out: &mut String,
        downloaded: &mut bool,
    ) -> anyhow::Result<Vec<String>> {
        writeln!(out, "## {} ({})\n", title.name, title.year)?;
        writeln!(out, "{}. IMDb `{}`.\n", capitalize(&title.why), title.imdb)?;
        let kind = match title.kind {
            Kind::Movie => "movie",
            Kind::Series => "series",
        };

        // Identity and dates.
        let tmdb = self
            .keys
            .tmdb
            .as_ref()
            .map(|k| Tmdb::new(self.http, k.clone()));
        let details = match &tmdb {
            None => {
                writeln!(out, "- TMDB: skipped, no key")?;
                None
            }
            Some(tmdb) => match tmdb.find(&title.imdb, title.kind).and_then(|id| match id {
                Some(id) => tmdb.details(title.kind, id).map(Some),
                None => Ok(None),
            }) {
                Ok(Some(d)) => {
                    writeln!(
                        out,
                        "- TMDB {}: {}, {}, original language `{}`, runtime {}, status {}",
                        d.id,
                        d.name,
                        d.date.as_deref().unwrap_or("no date"),
                        d.original_language,
                        d.runtime
                            .map(|r| format!("{r} min"))
                            .unwrap_or("unknown".into()),
                        if d.status.is_empty() {
                            "unknown"
                        } else {
                            &d.status
                        },
                    )?;
                    Some(d)
                }
                Ok(None) => {
                    writeln!(out, "- TMDB: IMDb ID not found")?;
                    None
                }
                Err(e) => {
                    writeln!(out, "- TMDB: {e}")?;
                    None
                }
            },
        };
        if let Some(d) = &details
            && title.kind == Kind::Movie
        {
            releases(out, &d.releases)?;
        }
        let mut episode = title.episode;
        let mut episode_name = None;
        let expected = details.as_ref().and_then(|d| d.runtime);
        if title.kind == Kind::Series {
            let (wanted, name) = self.schedule(title, tmdb.as_ref(), details.as_ref(), out)?;
            episode = episode.or(wanted);
            episode_name = name;
        }
        writeln!(out)?;

        // Torrent sources.
        let query = title.search.clone().unwrap_or_else(|| title.name.clone());
        let mut row = vec![title.name.clone(), kind.to_owned()];
        if let Some((s, e)) = episode {
            row[0] = format!("{} S{s:02}E{e:02}", title.name);
            writeln!(
                out,
                "Sources for S{s:02}E{e:02}{}:\n",
                episode_name
                    .as_deref()
                    .map(|n| format!(" “{n}”"))
                    .unwrap_or_default()
            )?;
        } else {
            writeln!(out, "Sources:\n")?;
        }
        let want = Want {
            title,
            query: &query,
            episode,
            episode_name: episode_name.as_deref(),
            expected,
        };
        let archive = self.archive(&want);
        self.report_source(out, "Internet Archive", &archive)?;
        row.push(cell(&archive));
        let mut best: Option<Found> = None;
        for host in &self.hosts {
            let found = self.peertube(&want, host, None);
            self.report_source(out, &format!("PeerTube {host}"), &found)?;
            if best
                .as_ref()
                .is_none_or(|b| b.usable.is_none() && found.usable.is_some())
            {
                best = Some(found);
            }
        }
        row.push(best.as_ref().map(cell).unwrap_or_default());
        if let Some(index) = &self.index {
            let found = self.peertube(&want, index, Some(index));
            self.report_source(out, &format!("PeerTube index {index}"), &found)?;
            row.push(cell(&found));
        }
        if let Some(url) = &self.torznab {
            let found = self.torznab(&want, url);
            self.report_source(out, "Torznab", &found)?;
            row.push(cell(&found));
        }
        if let Some((_, items, elapsed)) = &self.feed {
            let mut found = match items {
                Ok(items) => self.items(&want, "feed", items),
                Err(e) => Found::new().fail(e.clone(), Instant::now()),
            };
            found.elapsed += *elapsed;
            self.report_source(out, "Feed", &found)?;
            row.push(cell(&found));
        }
        writeln!(out)?;

        // Subtitles.
        let mut languages: Vec<&str> = vec!["en"];
        languages.extend(title.languages.iter().map(String::as_str));
        writeln!(out, "Subtitles for {}:\n", languages.join(", "))?;
        let imdb = title.imdb.as_str();
        row.push(match &self.keys.opensubtitles {
            None => {
                writeln!(out, "- OpenSubtitles: skipped, no key")?;
                "no key".into()
            }
            Some(key) => {
                let os = OpenSubtitles::new(self.http, key.clone());
                let start = Instant::now();
                let result = os.search(&opensubtitles::Query { imdb, episode, languages: &languages });
                let cell = self.report_subtitles(out, "OpenSubtitles", start.elapsed(), &result, &languages)?;
                if !*downloaded
                    && let Ok(subs) = &result
                    && let Some(first) = subs.first()
                {
                    *downloaded = true;
                    let mut os = OpenSubtitles::new(self.http, key.clone());
                    if let Some((user, password)) = &self.keys.login {
                        match os.login(user, password) {
                            Ok(u) => writeln!(out, "- OpenSubtitles login: {} account, {} downloads allowed, {} remaining", u.level, u.allowed_downloads, u.remaining_downloads.map(|r| r.to_string()).unwrap_or("unknown".into()))?,
                            Err(e) => writeln!(out, "- OpenSubtitles login: {e}")?,
                        }
                    }
                    match os.download(&first.id) {
                        Ok(d) => writeln!(out, "- OpenSubtitles download: link received, {} remaining, resets {}", d.remaining, d.reset_time_utc.as_deref().unwrap_or("unknown"))?,
                        Err(e) => writeln!(out, "- OpenSubtitles download: {e}")?,
                    }
                    if let Some(key) = &self.keys.subdl
                        && let Ok(subs) = SubDl::new(self.http, key.clone()).search(&subdl::Query { imdb, episode, languages: &["en"] })
                        && let Some(first) = subs.first()
                    {
                        match SubDl::new(self.http, key.clone()).download(&first.id) {
                            Ok(bytes) => writeln!(out, "- SubDL download: ZIP archive of {bytes} bytes")?,
                            Err(e) => writeln!(out, "- SubDL download: {e}")?,
                        }
                    }
                }
                cell
            }
        });
        row.push(match &self.keys.subdl {
            None => {
                writeln!(out, "- SubDL: skipped, no key")?;
                "no key".into()
            }
            Some(key) => {
                let start = Instant::now();
                let result = SubDl::new(self.http, key.clone()).search(&subdl::Query {
                    imdb,
                    episode,
                    languages: &languages,
                });
                self.report_subtitles(out, "SubDL", start.elapsed(), &result, &languages)?
            }
        });
        writeln!(out)?;
        Ok(row)
    }

    /// Compare TMDB and TVmaze dates. Returns the episode to look for when
    /// the catalog names none: the latest aired regular episode.
    fn schedule(
        &self,
        title: &Title,
        tmdb: Option<&Tmdb>,
        details: Option<&tmdb::Title>,
        out: &mut String,
    ) -> anyhow::Result<Wanted> {
        let tvmaze = Tvmaze::new(self.http);
        let show = match tvmaze.lookup(Some(&title.imdb), details.and_then(|d| d.tvdb)) {
            Ok(Some(show)) => show,
            Ok(None) => {
                writeln!(out, "- TVmaze: not found by IMDb or TheTVDB ID")?;
                return Ok((title.episode, None));
            }
            Err(e) => {
                writeln!(out, "- TVmaze: {e}")?;
                return Ok((title.episode, None));
            }
        };
        let maze = match tvmaze.episodes(show.id) {
            Ok(e) => e,
            Err(e) => {
                writeln!(out, "- TVmaze {}: episodes failed: {e}", show.id)?;
                return Ok((title.episode, None));
            }
        };
        let now = jiff::Timestamp::now();
        let today = jiff::Zoned::now().date();
        let aired = |e: &&Episode| {
            e.stamp
                .map(|s| s <= now)
                .or(e.date.map(|d| d <= today))
                .unwrap_or(false)
        };
        let latest = maze.iter().rev().find(|e| !e.special && aired(e));
        let upcoming = maze.iter().find(|e| !aired(e));
        writeln!(
            out,
            "- TVmaze {}: {}, {}, {}{}, {} episodes and {} specials listed, {} with a broadcast time",
            show.id,
            show.name,
            show.status,
            show.channel(),
            show.timezone()
                .map(|t| format!(" ({t})"))
                .unwrap_or_default(),
            maze.iter().filter(|e| !e.special).count(),
            maze.iter().filter(|e| e.special).count(),
            maze.iter().filter(|e| e.stamp.is_some()).count(),
        )?;
        if let Some(e) = upcoming {
            writeln!(out, "- Next on TVmaze: {}, {}", label(e), when(e))?;
        }
        if let Some(d) = details
            && let Some((s, e, date)) = &d.next_episode
        {
            writeln!(
                out,
                "- Next on TMDB: S{s:02}E{e:02}, {}",
                if date.is_empty() { "no date" } else { date }
            )?;
        }
        let wanted = title
            .episode
            .or(latest.and_then(|e| Some((e.season, e.number?))));
        let name = wanted
            .and_then(|(s, n)| maze.iter().find(|e| e.season == s && e.number == Some(n)))
            .map(|e| e.name.clone());

        let (Some(tmdb), Some(details)) = (tmdb, details) else {
            return Ok((wanted, name));
        };
        // Compare the wanted season, the latest season and specials.
        let mut seasons: Vec<u32> = wanted.map(|(s, _)| s).into_iter().collect();
        if let Some(e) = latest
            && !seasons.contains(&e.season)
        {
            seasons.push(e.season);
        }
        if details.seasons.contains(&0) {
            seasons.push(0);
        }
        for season in seasons {
            let theirs = match tmdb.season(details.id, season) {
                Ok(e) => e,
                Err(e) => {
                    writeln!(out, "- Season {season}: TMDB failed: {e}")?;
                    continue;
                }
            };
            if season == 0 {
                specials(out, &theirs, &maze)?;
            } else {
                compare(out, season, &theirs, &maze)?;
            }
        }
        Ok((wanted, name))
    }

    fn archive(&self, want: &Want) -> Found {
        let archive = Archive::new(self.http);
        let start = Instant::now();
        let mut found = Found::new();
        let items = match archive.search(want.query, 25) {
            Ok(items) => items,
            Err(e) => return found.fail(e, start),
        };
        found.total = Some(items.len() as u64);
        for item in items.iter().take(EXAMINE) {
            let year = year_in(&item.year).or(want.year_in(&item.title));
            let first = format!("“{}”", item.title);
            if let Some(why) = want.film_mismatch(&item.title, year, None) {
                found.examined.push(format!("{first}: {why}"));
                continue;
            }
            if want.episode.is_some()
                && let Some(year) = year
                && year < want.title.year - 1
            {
                found
                    .examined
                    .push(format!("{first}: earlier than the series"));
                continue;
            }
            let sources = match archive.sources(&item.identifier) {
                Ok(s) => s,
                Err(e) => {
                    found.examined.push(format!("{first}: {e}"));
                    continue;
                }
            };
            if sources.is_empty() {
                found
                    .examined
                    .push(format!("{first}: no torrent or video file"));
                continue;
            }
            let episode_ok = |s: &Source, episode| {
                want.episode_mismatch(&s.file, episode).is_none()
                    || (sources.len() == 1 && want.episode_mismatch(&s.title, episode).is_none())
            };
            let pick = match want.episode {
                Some(episode) => sources.iter().find(|s| episode_ok(s, episode)),
                // The file must not be an extra either. The item title
                // already matched, so check the file name for extras only.
                None => sources.iter().find(|s| {
                    mismatch(
                        &format!("{} {}", want.query, s.file),
                        want.query,
                        None,
                        None,
                        s.seconds,
                        want.expected,
                    )
                    .is_none()
                }),
            };
            let Some(source) = pick else {
                let titled = want.episode.and_then(|episode| {
                    sources.iter().find(|s| {
                        want.episode_mismatch(&s.file, episode) == Some("different episode title")
                    })
                });
                let what = match (want.episode, titled) {
                    (Some(_), Some(s)) => {
                        format!("`{}` has the number but another episode title", s.file)
                    }
                    (Some(_), None) => "none for the episode".into(),
                    (None, _) => "all extras or too short".into(),
                };
                found
                    .examined
                    .push(format!("{first}: {} video files, {what}", sources.len()));
                continue;
            };
            if let Some(usable) = self.verify(source, &mut found) {
                found.examined.push(format!("{first}: usable"));
                found.usable = Some(usable);
                break;
            }
        }
        found.elapsed = start.elapsed();
        found
    }

    /// Search one instance, or an index when `index` is set.
    fn peertube(&self, want: &Want, host: &str, index: Option<&str>) -> Found {
        let peertube = PeerTube::new(self.http);
        let start = Instant::now();
        let mut found = Found::new();
        let result = match index {
            Some(index) => peertube.search_index(index, want.query, 25),
            None => peertube.search(host, want.query, 25),
        };
        let hits = match result {
            Ok((total, hits)) => {
                found.total = Some(total);
                hits
            }
            Err(e) => return found.fail(e, start),
        };
        for hit in hits.iter().filter(|h| !h.live).take(EXAMINE) {
            let first = format!("“{}”", hit.name);
            let reason = match want.episode {
                Some(episode) => want.episode_mismatch(&hit.name, episode),
                None => want.film_mismatch(&hit.name, want.year_in(&hit.name), Some(hit.duration)),
            };
            if let Some(why) = reason {
                found
                    .examined
                    .push(format!("{first}: {why} ({})", duration(Some(hit.duration))));
                continue;
            }
            let host = hit.host().filter(|_| index.is_some()).unwrap_or(host);
            let sources = match peertube.sources(host, &hit.uuid) {
                Ok(s) => s,
                Err(e) => {
                    found.examined.push(format!("{first}: {e}"));
                    continue;
                }
            };
            let Some(source) = sources.first() else {
                found
                    .examined
                    .push(format!("{first} on {host}: no torrent files"));
                continue;
            };
            if let Some(usable) = self.verify(source, &mut found) {
                found.examined.push(format!("{first} on {host}: usable"));
                found.usable = Some(usable);
                break;
            }
        }
        found.elapsed = start.elapsed();
        found
    }

    fn torznab(&self, want: &Want, url: &str) -> Found {
        let torznab = Torznab::new(self.http, url, self.keys.torznab.clone());
        let start = Instant::now();
        let query = match want.episode {
            Some((season, episode)) => torznab::Query::Episode {
                show: want.query,
                season,
                episode,
            },
            None => torznab::Query::Movie {
                imdb: &want.title.imdb,
                title: want.query,
            },
        };
        match torznab.search(&query) {
            Ok(items) => {
                let mut found = self.items(want, "torznab", &items);
                found.elapsed = start.elapsed();
                found
            }
            Err(e) => Found::new().fail(e, start),
        }
    }

    /// Examine Torznab or feed results. Results without the title's words
    /// are counted, not examined, since a feed lists everything it carries.
    fn items(&self, want: &Want, provider: &'static str, items: &[Item]) -> Found {
        let start = Instant::now();
        let mut found = Found::new();
        found.total = Some(items.len() as u64);
        let named: Vec<&Item> = items
            .iter()
            .filter(|i| contains_title(&i.title, want.query))
            .collect();
        if named.len() < items.len() {
            found.examined.push(format!(
                "{} of {} with another title",
                items.len() - named.len(),
                items.len()
            ));
        }
        for item in named.into_iter().take(EXAMINE) {
            let first = format!("“{}”", item.title);
            let swarm = match (item.seeders, item.peers) {
                (Some(s), Some(p)) => format!(" ({s} seeders, {p} peers reported)"),
                (Some(s), None) => format!(" ({s} seeders reported)"),
                _ => String::new(),
            };
            // A season pack is judged by the episode file inside it.
            let pack = want
                .episode
                .is_some_and(|(season, _)| season_pack(&item.title, want.query, season));
            let reason = match want.episode {
                Some(_) if pack => want
                    .year_in(&item.title)
                    .filter(|year| *year < want.title.year - 1)
                    .map(|_| "earlier than the series"),
                Some(episode) => want.episode_mismatch(&item.title, episode),
                None => want.film_mismatch(&item.title, want.year_in(&item.title), None),
            }
            .or(item
                .imdb
                .as_ref()
                .filter(|id| **id != want.title.imdb)
                .map(|_| "different IMDb ID"));
            if let Some(why) = reason {
                found.examined.push(format!("{first}: {why}"));
                continue;
            }
            let Some(source) = item.source(provider) else {
                found.magnets += usize::from(item.magnet.is_some());
                found.examined.push(format!(
                    "{first}: {}{swarm}",
                    if item.magnet.is_some() {
                        "magnet only, not checked"
                    } else {
                        "no torrent link"
                    }
                ));
                continue;
            };
            let mut source = source;
            let meta = match metainfo::fetch(self.http, provider, &source.torrent) {
                Ok(meta) => meta,
                Err(e) => {
                    found.examined.push(format!("{first}: torrent: {e}"));
                    continue;
                }
            };
            // The result's title matched. Pick the file the same way the
            // Archive's files are picked: the episode's file in a pack, and
            // no extras. A film or episode far too small for its length is
            // a trailer or a promo.
            let file = meta
                .videos()
                .filter(|(path, _)| match want.episode {
                    // The file's own name: a folder named for the episode
                    // can hold other files.
                    Some(episode) => want
                        .episode_mismatch(path.rsplit('/').next().unwrap_or(path), episode)
                        .is_none(),
                    None => mismatch(
                        &format!("{} {path}", want.query),
                        want.query,
                        None,
                        None,
                        None,
                        None,
                    )
                    .is_none(),
                })
                .max_by_key(|(_, size)| *size);
            let Some((path, size)) = file else {
                found.examined.push(format!(
                    "{first}: {} videos, {}",
                    meta.videos().count(),
                    if want.episode.is_some() {
                        "none for the episode"
                    } else {
                        "all extras"
                    }
                ));
                continue;
            };
            if let Some(minutes) = want.expected
                && too_small(*size, minutes)
            {
                found.examined.push(format!(
                    "{first}: {} is too small for {minutes} minutes",
                    mib(*size)
                ));
                continue;
            }
            source.file = path.rsplit('/').next().unwrap_or(path).to_owned();
            source.height = source.height.or_else(|| height_in(&source.file));
            found.examined.push(format!("{first}: usable{swarm}"));
            found.usable = Some((source, meta));
            break;
        }
        found.elapsed = start.elapsed();
        found
    }

    /// Fetch the torrent and check that it holds the chosen file. A source
    /// without a file name takes the torrent's largest video file.
    fn verify(&self, source: &Source, found: &mut Found) -> Option<(Source, Metainfo)> {
        match metainfo::fetch(self.http, source.provider, &source.torrent) {
            Ok(meta) if meta.file(&source.file).is_some() && !source.file.is_empty() => {
                Some((source.clone(), meta))
            }
            Ok(meta) if source.file.is_empty() => match meta.largest_video() {
                Some((path, _)) => {
                    let mut source = source.clone();
                    source.file = path.rsplit('/').next().unwrap_or(path).to_owned();
                    Some((source, meta))
                }
                None => {
                    found
                        .examined
                        .push(format!("“{}”: torrent has no video file", source.title));
                    None
                }
            },
            Ok(_) => {
                found
                    .examined
                    .push(format!("“{}”: torrent lacks {}", source.title, source.file));
                None
            }
            Err(e) => {
                found
                    .examined
                    .push(format!("“{}”: torrent: {e}", source.title));
                None
            }
        }
    }

    fn report_source(&self, out: &mut String, label: &str, found: &Found) -> anyhow::Result<()> {
        let total = found
            .total
            .map(|t| format!(", {t} results"))
            .unwrap_or_default();
        match (&found.usable, &found.error) {
            (_, Some(e)) => writeln!(out, "- {label}: {e}")?,
            (None, None) => writeln!(
                out,
                "- {label}: no usable source after {:.1} s{total}",
                found.elapsed.as_secs_f64()
            )?,
            (Some((source, meta)), None) => {
                let size = meta.file(&source.file).map(|f| f.1).or(source.size);
                let hdr = if hdr_in(&source.file) || hdr_in(&source.title) {
                    ", HDR in name"
                } else {
                    ""
                };
                writeln!(
                    out,
                    "- {label}: usable after {:.1} s{total}. [{}]({}) `{}`, {}{}, {}, {}, published {}, licence {}",
                    found.elapsed.as_secs_f64(),
                    source.title,
                    source.page,
                    source.file,
                    source
                        .height
                        .map(|h| format!("{h}p"))
                        .unwrap_or("unknown height".into()),
                    hdr,
                    size.map(mib).unwrap_or("unknown size".into()),
                    duration(source.seconds),
                    source.published.as_deref().unwrap_or("unknown"),
                    source.license.as_deref().unwrap_or("not stated"),
                )?;
                let files = meta.files.len();
                let trackers: Vec<String> = meta
                    .trackers
                    .iter()
                    .map(|t| t.split('/').take(3).collect::<Vec<_>>().join("/"))
                    .collect();
                writeln!(
                    out,
                    "  - Torrent `{}`: {files} files, {} web seeds, trackers {}",
                    meta.hex_hash(),
                    meta.web_seeds.len(),
                    if trackers.is_empty() {
                        "none".into()
                    } else {
                        trackers.join(", ")
                    },
                )?;
                let mut swarms = Vec::new();
                for tracker in meta
                    .trackers
                    .iter()
                    .filter(|t| metainfo::scrape_url(t).is_some())
                {
                    let host = tracker.split('/').nth(2).unwrap_or(tracker);
                    match metainfo::scrape(self.http, tracker, &meta.info_hash) {
                        Ok(s) => swarms.push(format!(
                            "{host} {} seeders, {} leechers, {} completed",
                            s.seeders, s.leechers, s.completed
                        )),
                        Err(e) => swarms.push(format!("{host} {}", e.failure_text())),
                    }
                }
                if !swarms.is_empty() {
                    writeln!(out, "  - Scrape: {}", swarms.join("; "))?;
                }
            }
        }
        if !found.examined.is_empty() {
            writeln!(out, "  - Examined: {}", found.examined.join("; "))?;
        }
        Ok(())
    }

    fn report_subtitles(
        &self,
        out: &mut String,
        label: &str,
        elapsed: Duration,
        result: &Result<Vec<Subtitle>, Error>,
        languages: &[&str],
    ) -> anyhow::Result<String> {
        let subs = match result {
            Ok(subs) => subs,
            Err(e) => {
                writeln!(out, "- {label}: {e}")?;
                return Ok(e.failure_text());
            }
        };
        let mut by_language: BTreeMap<&str, usize> = languages.iter().map(|l| (*l, 0)).collect();
        for s in subs {
            *by_language.entry(language(&s.language)).or_default() += 1;
        }
        let counts: Vec<String> = by_language
            .iter()
            .map(|(l, n)| format!("{l} {n}"))
            .collect();
        let hi = subs.iter().filter(|s| s.hearing_impaired).count();
        let forced = subs.iter().filter(|s| s.forced).count();
        writeln!(
            out,
            "- {label}: {} results in {:.1} s: {}; {hi} for the hearing impaired, {forced} forced",
            subs.len(),
            elapsed.as_secs_f64(),
            counts.join(", "),
        )?;
        let missing: Vec<&str> = by_language
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(l, _)| *l)
            .collect();
        Ok(if missing.is_empty() {
            format!("{}", subs.len())
        } else {
            format!("{}, none in {}", subs.len(), missing.join(" "))
        })
    }

    fn calls(&self, out: &mut String) -> anyhow::Result<()> {
        writeln!(out, "## Calls\n")?;
        writeln!(
            out,
            "| Provider | Calls | Statuses | Median | Slowest | Last quota headers |"
        )?;
        writeln!(out, "| --- | --- | --- | --- | --- | --- |")?;
        let calls = self.http.calls();
        let mut providers: Vec<&str> = calls.iter().map(|c| c.provider).collect();
        providers.dedup();
        providers.sort();
        providers.dedup();
        for provider in providers {
            let mine: Vec<_> = calls.iter().filter(|c| c.provider == provider).collect();
            let mut statuses: BTreeMap<String, usize> = BTreeMap::new();
            for c in &mine {
                *statuses
                    .entry(c.status.map(|s| s.to_string()).unwrap_or("network".into()))
                    .or_default() += 1;
            }
            let mut times: Vec<Duration> = mine.iter().map(|c| c.elapsed).collect();
            times.sort();
            let quota = mine
                .iter()
                .rev()
                .find_map(|c| c.quota.clone())
                .unwrap_or("none".into());
            writeln!(
                out,
                "| {provider} | {} | {} | {} ms | {} ms | {quota} |",
                mine.len(),
                statuses
                    .iter()
                    .map(|(s, n)| format!("{s}×{n}"))
                    .collect::<Vec<_>>()
                    .join(" "),
                times[times.len() / 2].as_millis(),
                times.last().unwrap().as_millis(),
            )?;
        }
        Ok(())
    }
}

struct Want<'a> {
    title: &'a Title,
    query: &'a str,
    episode: Option<(u32, u32)>,
    episode_name: Option<&'a str>,
    /// Expected minutes, to reject trailers and clips.
    expected: Option<u32>,
}

impl Want<'_> {
    fn movie_year(&self) -> Option<i32> {
        (self.title.kind == Kind::Movie).then_some(self.title.year)
    }

    fn year_in(&self, name: &str) -> Option<i32> {
        year_beyond(name, self.query, Some(self.title.year))
    }

    /// Title, extras, year and length checks, and for a film, no episode
    /// number: an episode that shares the film's title is not the film.
    fn film_mismatch(
        &self,
        name: &str,
        year: Option<i32>,
        seconds: Option<u32>,
    ) -> Option<&'static str> {
        mismatch(
            name,
            self.query,
            self.movie_year(),
            year,
            seconds,
            self.expected,
        )
        .or_else(|| {
            (self.title.kind == Kind::Movie && episode_in(name).is_some())
                .then_some("an episode, not the film")
        })
    }

    fn episode_mismatch(&self, name: &str, episode: (u32, u32)) -> Option<&'static str> {
        torflix_providers::matching::episode_mismatch(
            name,
            &EpisodeWant {
                show: self.query,
                year: self.title.year,
                episode,
                name: self.episode_name,
            },
        )
    }
}

impl Found {
    fn new() -> Self {
        Self {
            examined: Vec::new(),
            usable: None,
            elapsed: Duration::ZERO,
            total: None,
            error: None,
            magnets: 0,
        }
    }
    fn fail(mut self, e: Error, start: Instant) -> Self {
        self.error = Some(e);
        self.elapsed = start.elapsed();
        self
    }
}

trait FailureText {
    fn failure_text(&self) -> String;
}

impl FailureText for Error {
    fn failure_text(&self) -> String {
        match &self.failure {
            Failure::Unauthorized => "unauthorized".into(),
            Failure::RateLimited(_) => "rate limited".into(),
            Failure::NotFound => "not found".into(),
            Failure::Status(s) => format!(
                "HTTP {s}{}",
                if self.body.is_empty() {
                    String::new()
                } else {
                    format!(": {}", self.body)
                }
            ),
            Failure::Network(_) => "network error".into(),
            Failure::Timeout(limit) => format!("no answer within {} s", limit.as_secs()),
            Failure::Parse(e) => format!("unreadable: {e}"),
        }
    }
}

fn cell(found: &Found) -> String {
    match (&found.usable, &found.error) {
        (_, Some(e)) => e.failure_text(),
        (None, None) if found.magnets > 0 => "magnet only".into(),
        (None, None) => "none".into(),
        (Some((source, _)), None) => format!(
            "{} {:.1} s",
            source
                .height
                .map(|h| format!("{h}p"))
                .unwrap_or("found".into()),
            found.elapsed.as_secs_f64()
        ),
    }
}

fn releases(out: &mut String, releases: &[tmdb::Release]) -> anyhow::Result<()> {
    if releases.is_empty() {
        return Ok(writeln!(out, "- No TMDB release dates")?);
    }
    let first = |kind: ReleaseKind| releases.iter().find(|r| r.kind == kind);
    let kinds = [
        (ReleaseKind::Premiere, "premiere"),
        (ReleaseKind::Limited, "limited"),
        (ReleaseKind::Theatrical, "theatrical"),
        (ReleaseKind::Digital, "digital"),
        (ReleaseKind::Physical, "physical"),
        (ReleaseKind::Tv, "TV"),
    ];
    let earliest: Vec<String> = kinds
        .iter()
        .filter_map(|(k, name)| first(*k).map(|r| format!("{name} {} {}", r.date, r.country)))
        .collect();
    let countries: std::collections::BTreeSet<&str> =
        releases.iter().map(|r| r.country.as_str()).collect();
    writeln!(
        out,
        "- Release dates in {} countries. Earliest: {}",
        countries.len(),
        earliest.join(", ")
    )?;
    for region in REGIONS {
        let mine: Vec<String> = releases
            .iter()
            .filter(|r| r.country == *region)
            .map(|r| {
                let name = kinds
                    .iter()
                    .find(|(k, _)| *k == r.kind)
                    .map(|k| k.1)
                    .unwrap_or("?");
                if r.note.is_empty() {
                    format!("{name} {}", r.date)
                } else {
                    format!("{name} {} ({})", r.date, r.note)
                }
            })
            .collect();
        if !mine.is_empty() {
            writeln!(out, "  - {region}: {}", mine.join(", "))?;
        }
    }
    Ok(())
}

/// Compare a season's TMDB and TVmaze dates by episode number.
fn compare(
    out: &mut String,
    season: u32,
    tmdb: &[Episode],
    maze: &[Episode],
) -> anyhow::Result<()> {
    let maze: Vec<&Episode> = maze
        .iter()
        .filter(|e| e.season == season && !e.special)
        .collect();
    let (mut same, mut differ, mut only_tmdb, mut undated) = (0, Vec::new(), Vec::new(), 0);
    for e in tmdb {
        match maze.iter().find(|m| m.number == e.number) {
            None => only_tmdb.push(label(e)),
            Some(m) => match (e.date, m.date) {
                (Some(a), Some(b)) if a == b => same += 1,
                (Some(a), Some(b)) => differ.push(format!("{} TMDB {a} TVmaze {b}", label(e))),
                _ => undated += 1,
            },
        }
    }
    let only_maze: Vec<String> = maze
        .iter()
        .filter(|m| !tmdb.iter().any(|e| e.number == m.number))
        .map(|m| label(m))
        .collect();
    write!(
        out,
        "- Season {season}: {} on TMDB, {} on TVmaze, {same} same date",
        tmdb.len(),
        maze.len()
    )?;
    if undated > 0 {
        write!(out, ", {undated} without a date on one side")?;
    }
    writeln!(out)?;
    if !differ.is_empty() {
        writeln!(out, "  - Different dates: {}", shorten(&differ))?;
    }
    if !only_tmdb.is_empty() {
        writeln!(out, "  - Only on TMDB: {}", shorten(&only_tmdb))?;
    }
    if !only_maze.is_empty() {
        writeln!(out, "  - Only on TVmaze: {}", shorten(&only_maze))?;
    }
    Ok(())
}

/// Match TMDB season 0 to TVmaze specials by date.
fn specials(out: &mut String, tmdb: &[Episode], maze: &[Episode]) -> anyhow::Result<()> {
    let maze: Vec<&Episode> = maze.iter().filter(|e| e.special).collect();
    let by_date = tmdb
        .iter()
        .filter(|e| e.date.is_some() && maze.iter().any(|m| m.date == e.date))
        .count();
    let placed: Vec<String> = maze
        .iter()
        .filter(|m| m.season > 0)
        .take(3)
        .map(|m| format!("“{}” in season {}", m.name, m.season))
        .collect();
    writeln!(
        out,
        "- Specials: {} in TMDB season 0, {} on TVmaze, {by_date} TMDB specials share a date with a TVmaze special{}",
        tmdb.len(),
        maze.len(),
        if placed.is_empty() {
            String::new()
        } else {
            format!(
                ". TVmaze files specials within seasons, e.g. {}",
                placed.join(", ")
            )
        },
    )?;
    Ok(())
}

fn label(e: &Episode) -> String {
    match e.number {
        Some(n) => format!("S{:02}E{n:02}", e.season),
        None => format!("special “{}”", e.name),
    }
}

fn when(e: &Episode) -> String {
    match (e.stamp, e.date) {
        (Some(stamp), _) => format!(
            "{} UTC",
            stamp
                .round(jiff::Unit::Minute)
                .unwrap_or(stamp)
                .strftime("%Y-%m-%d %H:%M")
        ),
        (None, Some(date)) => format!("{date}, no time"),
        (None, None) => "no date".into(),
    }
}

fn shorten(items: &[String]) -> String {
    if items.len() <= 4 {
        items.join("; ")
    } else {
        format!("{}; and {} more", items[..4].join("; "), items.len() - 4)
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.0} MiB", bytes as f64 / 1048576.)
}

fn duration(seconds: Option<u32>) -> String {
    match seconds {
        Some(s) => format!("{}:{:02}", s / 60, s % 60),
        None => "unknown length".into(),
    }
}

/// OpenSubtitles writes Brazilian Portuguese as pt-br and SubDL uses names
/// for some languages. Keep the two-letter code for counting.
fn language(code: &str) -> &str {
    code.get(..2).unwrap_or(code)
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}
