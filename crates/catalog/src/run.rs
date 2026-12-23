//! One run of maintenance: read what changed, make vectors of it, and put a
//! checked index to use. It can stop anywhere and go on from there, and a
//! run with nothing to do does nothing.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use jiff::{Timestamp, ToSpan, Zoned};
use serde::{Deserialize, Serialize};
use torflix_recommend::{Index, Told};

use crate::build::{self, Checked, Folder};
use crate::encode::Encoder;
use crate::research::Record;
use crate::sources::{self, ITEMS};
use crate::store::{Changes, Store};
use crate::web::{Trouble, Web};

/// What a machine is set up to do, in `config.json` of the catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The one machine that runs maintenance by schedule. Empty: none does.
    pub machine: String,
    /// What services are told is asking. Names no person.
    pub agent: String,
    /// The encoder used where its files are there.
    pub encoder: String,
    /// Names of series are kept in these languages as well.
    pub languages: Vec<String>,
    /// Requests, minutes, and series researched in one run.
    pub requests: usize,
    pub minutes: u64,
    pub research: usize,
    /// Money a run may spend, in US dollars. Nothing here spends any; the
    /// research agent is told of it.
    pub paid: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            machine: String::new(),
            agent: "series-catalog/1.0".into(),
            encoder: "all-MiniLM-L6-v2".into(),
            languages: ["en", "de", "fr", "it", "es", "pt", "tr"]
                .map(str::to_owned)
                .into(),
            requests: 1500,
            minutes: 120,
            research: 40,
            paid: 0.,
        }
    }
}

impl Config {
    pub fn read(folder: &Folder) -> Result<Self> {
        match fs::read(folder.0.join("config.json")) {
            Ok(text) => serde_json::from_slice(&text).context("config.json of the catalog"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn write(&self, folder: &Folder) -> Result<()> {
        Folder::write(
            &folder.0.join("config.json"),
            &serde_json::to_vec_pretty(self)?,
        )
    }
}

/// The name this machine goes by in `config.json`.
pub fn machine() -> String {
    let name = std::env::var("COMPUTERNAME").ok();
    let name = name.or_else(|| {
        let asked = std::process::Command::new("hostname").output().ok()?;
        String::from_utf8(asked.stdout).ok()
    });
    name.unwrap_or_default().trim().to_owned()
}

/// Only one run at a time. A research agent holds the lock over several
/// commands, each of which shows its token and renews it.
pub struct Lock {
    path: PathBuf,
    keep: bool,
    /// Locked for as long as this process works on the catalog. The system
    /// lets go of it when the process ends, however it ends.
    _working: fs::File,
}

#[derive(Serialize, Deserialize)]
struct Held {
    token: String,
    /// When it was taken, and when a command of the run last renewed it.
    since: i64,
    alive: i64,
}

/// A run of several commands that none has renewed for so long was left
/// behind. One of a single command is, once its process is gone.
const LEFT: Duration = Duration::from_secs(4 * 3600);

impl Lock {
    /// Take the lock, or go on with the run whose token is given.
    pub fn take(folder: &Folder, token: Option<&str>) -> Result<Self> {
        fs::create_dir_all(&folder.0)?;
        let path = folder.0.join("run.lock");
        let now = Timestamp::now().as_millisecond();
        let working = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.0.join("working.lock"))
            .context("Cannot take the lock of the catalog")?;
        ensure!(
            working.try_lock().is_ok(),
            "Another run of the catalog is under way"
        );
        for _ in 0..2 {
            let new = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path);
            match new {
                Ok(mut file) => {
                    let held = Held {
                        token: token.unwrap_or_default().to_owned(),
                        since: now,
                        alive: now,
                    };
                    file.write_all(&serde_json::to_vec(&held)?)?;
                    return Ok(Self {
                        path,
                        keep: false,
                        _working: working,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).context("Cannot take the lock of the catalog"),
            }
            let held: Option<Held> = fs::read(&path)
                .ok()
                .and_then(|t| serde_json::from_slice(&t).ok());
            // A lock that cannot be read was cut short while it was written.
            let single = held.as_ref().is_some_and(|h| h.token.is_empty());
            let last = held.as_ref().map(|h| h.alive).or_else(|| {
                let written = fs::metadata(&path).and_then(|m| m.modified()).ok()?;
                Some(Timestamp::try_from(written).ok()?.as_millisecond())
            });
            let last = last.unwrap_or(now);
            if let (Some(mut held), Some(token)) = (held, token)
                && held.token == token
                && !token.is_empty()
            {
                held.alive = now;
                Folder::write(&path, &serde_json::to_vec(&held)?)?;
                return Ok(Self {
                    path,
                    keep: true,
                    _working: working,
                });
            }
            let quiet = Duration::from_millis(now.saturating_sub(last).max(0) as u64);
            let last = Timestamp::from_millisecond(last)?;
            ensure!(
                single || quiet > LEFT,
                "Another run of the catalog is under way since {last}. If it is not, it is taken \
                 over {} hours after its last step",
                LEFT.as_secs() / 3600
            );
            log::warn!("Taking over a run left behind at {last}");
            fs::remove_file(&path)?;
        }
        bail!("Another run of the catalog has just begun")
    }

    /// Leave the lock in place for the next command of this run.
    pub fn hold(mut self) {
        self.keep = true;
    }

    /// The run is over.
    pub fn release(mut self) {
        self.keep = false;
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// How far one run goes.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub until: Instant,
    /// Pages of the listing, for a look at a part of it.
    pub pages: Option<u32>,
    /// Series given vectors, the best known first.
    pub batch: usize,
    /// Series, and names, whose facts are read, which is slow.
    pub facts: usize,
    pub threads: usize,
}

impl Limits {
    pub fn of(config: &Config) -> Self {
        Self {
            until: Instant::now() + Duration::from_secs(config.minutes * 60),
            pages: None,
            batch: usize::MAX,
            facts: usize::MAX,
            threads: std::thread::available_parallelism()
                .map_or(2, |n| n.get() / 2)
                .max(1),
        }
    }

    fn over(&self) -> bool {
        Instant::now() >= self.until
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub period: String,
    pub dry: bool,
    pub listed: Changes,
    /// Series TVmaze no longer has.
    pub gone: usize,
    pub links: usize,
    pub facts: usize,
    /// Of people and countries.
    pub names: usize,
    pub vectors: usize,
    pub vectors_kept: usize,
    pub queued: usize,
    pub waiting: usize,
    pub unclear: usize,
    pub researched: usize,
    pub deferred: usize,
    pub refused: Vec<String>,
    /// What a service would not give, and what became of it.
    pub troubles: Vec<String>,
    pub checked: Option<Checked>,
    pub active: Option<u64>,
    pub encoder: String,
    pub requests: usize,
    pub seconds: u64,
    /// Whether everything that could be read was.
    pub complete: bool,
    pub notes: Vec<String>,
}

impl Report {
    /// Why the index that was made is not in use, if it did not pass.
    pub fn rejected(&self) -> Result<()> {
        self.checked.as_ref().map_or(Ok(()), build::must_pass)
    }

    /// The report as a person reads it.
    pub fn text(&self) -> String {
        let mut out = format!(
            "# Catalog {}{}\n\n",
            self.period,
            if self.dry {
                " (dry run, nothing kept)"
            } else {
                ""
            }
        );
        let mut line = |what: &str, value: String| out.push_str(&format!("- {what}: {value}\n"));
        let l = &self.listed;
        line(
            "Series listed",
            format!("{} new, {} changed, {} as before", l.new, l.changed, l.same),
        );
        line("No longer listed", self.gone.to_string());
        line("Links to other services", self.links.to_string());
        line("Unclear identity, left out", self.unclear.to_string());
        line(
            "Facts read",
            format!("{} series, {} names", self.facts, self.names),
        );
        line(
            "Vectors",
            format!(
                "{} made, {} kept ({})",
                self.vectors,
                self.vectors_kept,
                if self.encoder.is_empty() {
                    "no encoder"
                } else {
                    &self.encoder
                }
            ),
        );
        line(
            "Research",
            format!(
                "{} taken in, {} refused, {} deferred, {} newly queued, {} waiting",
                self.researched,
                self.refused.len(),
                self.deferred,
                self.queued,
                self.waiting
            ),
        );
        if let Some(c) = &self.checked {
            line(
                "Index",
                format!(
                    "{} series, {} with a TMDB number, {} with a synopsis, {} researched, {:.0} MB",
                    c.shows,
                    c.with_tmdb,
                    c.with_synopsis,
                    c.researched,
                    c.bytes as f64 / 1e6
                ),
            );
        }
        line(
            "Version in use",
            self.active.map_or("none".into(), |v| v.to_string()),
        );
        line("Requests", self.requests.to_string());
        line("Time", format!("{} s", self.seconds));
        line(
            "Complete",
            if self.complete {
                "yes"
            } else {
                "no; the next run goes on"
            }
            .into(),
        );
        for (title, list) in [
            ("Troubles", &self.troubles),
            ("Refused records", &self.refused),
            ("Notes", &self.notes),
        ] {
            if !list.is_empty() {
                out.push_str(&format!("\n{title}:\n\n"));
                list.iter().for_each(|t| out.push_str(&format!("- {t}\n")));
            }
        }
        out
    }
}

pub struct Catalog {
    pub folder: Folder,
    pub config: Config,
    pub store: Store,
    encoder: Option<Encoder>,
    /// The day it is, as records and runs write it.
    pub today: String,
}

/// A pass over the listing older than this starts over: what it read is no
/// longer how things are.
const PASS_DAYS: i64 = 5;
/// Facts are read again after so long.
const FACTS_DAYS: i64 = 180;
/// Vectors made between two saves.
const VECTORS: usize = 2000;

pub fn today() -> String {
    Zoned::now().date().to_string()
}

fn days_before(today: &str, days: i64) -> String {
    let day: jiff::civil::Date = today.parse().unwrap_or_default();
    day.saturating_sub(days.days()).to_string()
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        let folder = Folder(path.to_owned());
        fs::create_dir_all(&folder.0)?;
        let config = Config::read(&folder)?;
        let at = folder.0.join("encoder").join(&config.encoder);
        let encoder = match at.join("model.safetensors").is_file() {
            true => Some(Encoder::open(&at, &config.encoder)?),
            false => None,
        };
        Ok(Self {
            store: Store::open(&folder.database())?,
            folder,
            config,
            encoder,
            today: today(),
        })
    }

    #[cfg(test)]
    pub fn for_test(path: &Path, today: &str, encoder: Option<Encoder>) -> Self {
        Self {
            folder: Folder(path.to_owned()),
            config: Config::default(),
            store: Store::open(&path.join("catalog.db")).unwrap(),
            encoder,
            today: today.into(),
        }
    }

    pub fn encoder(&self) -> Option<&Encoder> {
        self.encoder.as_ref()
    }

    /// The month a run counts for.
    pub fn period(&self) -> String {
        self.today[..7].to_owned()
    }

    /// Whether there is nothing left to do this month.
    pub fn done(&self) -> Result<bool> {
        Ok(self.store.done(&self.period())? && self.store.mark("pass")?.is_none())
    }

    /// Everything but research: read what changed, make vectors, and put an
    /// index to use. A source that fails is noted, and what the others gave
    /// is used.
    pub fn refresh(
        &mut self,
        web: &dyn Web,
        limits: &Limits,
        mut progress: impl FnMut(&str),
    ) -> Result<Report> {
        let start = Instant::now();
        let mut report = Report {
            period: self.period(),
            complete: true,
            ..Report::default()
        };
        let run = self
            .store
            .start_run(&report.period, &Timestamp::now().to_string())?;
        let made = self.steps(web, limits, &mut report, &mut progress);
        report.seconds = start.elapsed().as_secs();
        let state = match &made {
            Ok(()) if report.complete => "done",
            Ok(()) => "partly",
            Err(e) => {
                report.troubles.push(format!("{e:#}"));
                "failed"
            }
        };
        let text = report.text();
        self.store
            .end_run(run, &Timestamp::now().to_string(), state, &text)?;
        made.map(|()| report)
    }

    fn steps(
        &mut self,
        web: &dyn Web,
        limits: &Limits,
        report: &mut Report,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        self.list(web, limits, report, progress)?;
        self.link(web, report, progress)?;
        self.find_facts(web, limits, report, progress)?;
        self.find_names(web, limits, report, progress)?;
        self.build(limits, report, progress)
    }

    /// Read the listing from where the last run left it.
    fn list(
        &mut self,
        web: &dyn Web,
        limits: &Limits,
        report: &mut Report,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        if self.store.mark("listed")?.as_deref() == Some(&self.today) {
            return Ok(());
        }
        // "2026-12-01 120": the day the pass began, and the page to go on at.
        let mark = self.store.mark("pass")?;
        let pass = mark.as_deref().and_then(|m| {
            let (since, page) = m.split_once(' ')?;
            Some((since.to_owned(), page.parse::<u32>().ok()?))
        });
        let oldest = days_before(&self.today, PASS_DAYS);
        let (since, first) = pass
            .filter(|(since, _)| *since >= oldest)
            .unwrap_or_else(|| (self.today.clone(), 0));
        for page in first.. {
            if limits.over() || limits.pages.is_some_and(|most| page - first >= most) {
                report.complete = false;
                report
                    .notes
                    .push(format!("The listing was read to page {page}."));
                return Ok(());
            }
            match sources::listing(web, page) {
                Ok(Some(shows)) => {
                    let next = format!("{since} {}", page + 1);
                    let changes = self
                        .store
                        .put_listed(&shows, &self.today, ("pass", &next))?;
                    report.listed.new += changes.new;
                    report.listed.changed += changes.changed;
                    report.listed.same += changes.same;
                    progress(&format!("Reading the list of series: page {}", page + 1));
                }
                Ok(None) => break,
                Err(trouble) => {
                    report.complete = false;
                    report.troubles.push(format!(
                        "TVmaze, page {page}: {trouble}. The next run goes on there."
                    ));
                    return Ok(());
                }
            }
        }
        report.gone = self.store.sweep(&since)?;
        self.store.set_mark("listed", &self.today)?;
        self.store.clear_mark("pass")
    }

    fn link(
        &mut self,
        web: &dyn Web,
        report: &mut Report,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        if self.store.mark("linked")?.as_deref() == Some(&self.today) {
            return Ok(());
        }
        progress("Matching series with other services");
        let had = self.store.links()?.len();
        let (links, why) = match sources::links(web) {
            // Much less than before is an answer cut short.
            Ok(links) if links.len() * 10 < had * 9 => {
                (None, format!("only {} of {had} links came", links.len()))
            }
            Ok(links) => (Some(links), String::new()),
            Err(trouble) => (None, trouble.to_string()),
        };
        match links {
            Some(links) => {
                report.links = links.len();
                self.store.put_links(&links)?;
                self.store.set_mark("linked", &self.today)
            }
            None => {
                report.complete = false;
                report.troubles.push(format!(
                    "Wikidata's links: {why}. The ones from before are used."
                ));
                Ok(())
            }
        }
    }

    fn find_facts(
        &mut self,
        web: &dyn Web,
        limits: &Limits,
        report: &mut Report,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        let gathered = build::gather(&self.store)?;
        let known = self.store.facts()?;
        let old = days_before(&self.today, FACTS_DAYS);
        // Every series again in the time facts last, some in each run, and
        // the best known first.
        let mut wanted: Vec<(bool, u8, &String)> = gathered
            .shows
            .iter()
            .filter_map(|s| {
                let item = gathered.items.get(&s.maze)?;
                let read = known.get(item).map(|(_, day)| day);
                let due = read.is_none_or(|day| *day < old);
                due.then_some((read.is_none(), s.fame, item))
            })
            .collect();
        wanted.sort_by(|a, b| b.cmp(a));
        let left = wanted.len().saturating_sub(limits.facts);
        wanted.truncate(limits.facts);
        let items: Vec<String> = wanted
            .into_iter()
            .map(|(_, _, item)| item.clone())
            .collect();
        let mut failed = 0;
        for (at, some) in items.chunks(ITEMS).enumerate() {
            if limits.over() {
                report.complete = false;
                report
                    .notes
                    .push("Time ran out while reading facts.".into());
                return Ok(());
            }
            progress(&format!(
                "Reading who made them: {} of {}",
                at * ITEMS,
                items.len()
            ));
            match sources::facts(web, some, &self.config.languages) {
                Ok(facts) => {
                    report.facts += facts.len();
                    self.store.put_facts(&facts, &self.today)?;
                }
                Err(trouble) => {
                    failed += 1;
                    report.complete = false;
                    // One bad batch may be its own fault; more are not.
                    if trouble == Trouble::Spent || failed == 3 {
                        report.troubles.push(format!(
                            "Wikidata's facts: {trouble}. {} series wait for the next run.",
                            items.len() - report.facts
                        ));
                        return Ok(());
                    }
                }
            }
        }
        if left > 0 {
            report.complete = false;
            report
                .notes
                .push(format!("{left} series still have no facts."));
        }
        if failed > 0 {
            report.troubles.push(format!(
                "Wikidata's facts: {failed} batches came to nothing."
            ));
        }
        Ok(())
    }

    /// The names of people and countries the facts speak of.
    fn find_names(
        &mut self,
        web: &dyn Web,
        limits: &Limits,
        report: &mut Report,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        let mut wanted = build::nameless(&self.store, &build::gather(&self.store)?)?;
        wanted.truncate(limits.facts);
        for (at, some) in wanted.chunks(ITEMS).enumerate() {
            progress(&format!(
                "Reading names: {} of {}",
                at * ITEMS,
                wanted.len()
            ));
            let trouble = match limits.over() {
                true => "time ran out".to_owned(),
                false => match sources::labels(web, some) {
                    Ok(labels) => {
                        report.names += labels.len();
                        self.store.put_labels(&labels)?;
                        continue;
                    }
                    Err(trouble) => trouble.to_string(),
                },
            };
            report.complete = false;
            report.troubles.push(format!(
                "Wikidata's names: {trouble}. {} wait for the next run.",
                wanted.len() - report.names
            ));
            break;
        }
        Ok(())
    }

    /// Queue what is worth research, make the vectors that are missing, and
    /// put a new index to use if it is any different and passes.
    pub fn build(
        &mut self,
        limits: &Limits,
        report: &mut Report,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        let gathered = build::gather(&self.store)?;
        let records = self.store.records()?;
        report.unclear = gathered.unclear.len();
        let year: i32 = self.today[..4].parse()?;
        let wanted: Vec<(u32, &str, f64)> = gathered
            .shows
            .iter()
            .filter(|s| s.told != Told::Facts && s.tmdb.is_some())
            // Before it is on, there is nothing to say of how it feels.
            .filter(|s| {
                s.premiered
                    .as_deref()
                    .is_some_and(|d| d <= self.today.as_str())
            })
            .filter_map(|s| {
                let ended = s.status == "Ended";
                match records.get(&s.maze) {
                    None => Some((s.maze, "new", worth(s, year))),
                    // Written while it ran, and over since.
                    Some(r) if ended && r.commitment.shape == "ongoing" => {
                        Some((s.maze, "ended since", worth(s, year) + 1.))
                    }
                    Some(_) => None,
                }
            })
            .collect();
        report.queued = self.store.enqueue(&wanted)?;
        report.waiting = self.store.queued()?;

        let encoder = self.encoder.as_ref();
        // Series whose saved vector is of a text they no longer have.
        let mut outdated: HashSet<u32> = HashSet::new();
        let mut wordless = Vec::new();
        if let Some(encoder) = encoder {
            report.encoder = encoder.name().to_owned();
            let had = self.store.inputs(encoder.name())?;
            let mut missing: Vec<(u8, u32, String, String)> = Vec::new();
            for show in &gathered.shows {
                let Some(text) = build::text(show, records.get(&show.maze)) else {
                    wordless.push(show.maze);
                    continue;
                };
                let input = sha1_smol::Sha1::from(&text).digest().to_string();
                match had.get(&show.maze) {
                    Some(old) if *old == input => report.vectors_kept += 1,
                    _ => missing.push((show.fame, show.maze, input, text)),
                }
            }
            outdated = missing.iter().map(|m| m.1).collect();
            missing.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            missing.truncate(limits.batch);
            let all = missing.len();
            for some in missing.chunks(VECTORS) {
                if limits.over() {
                    report.complete = false;
                    report
                        .notes
                        .push("Time ran out while making vectors.".into());
                    break;
                }
                progress(&format!(
                    "Reading descriptions: {} of {all}",
                    report.vectors
                ));
                let texts: Vec<String> = some.iter().map(|m| m.3.clone()).collect();
                let made = encoder.encode_all(&texts, limits.threads);
                let rows: Vec<(u32, String, Vec<f32>)> = some
                    .iter()
                    .zip(made)
                    .map(|((_, maze, input, _), v)| (*maze, input.clone(), v))
                    .collect();
                self.store.put_vectors(encoder.name(), &rows)?;
                rows.iter().for_each(|r| _ = outdated.remove(&r.0));
                report.vectors += rows.len();
            }
        } else {
            report
                .notes
                .push("No encoder is installed: series are compared by their facts alone.".into());
        }

        progress("Building the index");
        let mut vectors = match encoder {
            Some(encoder) => self.store.vectors(encoder.name())?,
            None => Default::default(),
        };
        outdated.extend(wordless);
        vectors.retain(|maze, _| !outdated.contains(maze));
        // The same series, vectors and encoder make the same index.
        let mut print = sha1_smol::Sha1::new();
        print.update(&serde_json::to_vec(&gathered.shows)?);
        print.update(encoder.map_or("", |e| e.name()).as_bytes());
        for show in &gathered.shows {
            for v in vectors.get(&show.maze).into_iter().flatten() {
                print.update(&v.to_le_bytes());
            }
        }
        let print = print.digest().to_string();
        // One that cannot be read is made again.
        let using = self
            .folder
            .in_use()
            .is_some_and(|p| Index::open(&p).is_ok());
        if using && self.store.mark("built")?.as_deref() == Some(&print) {
            report.active = self.folder.active().active;
            report
                .notes
                .push("Nothing changed: the index in use stays.".into());
            return Ok(());
        }
        let fresh = self.store.mark("listed")?.unwrap_or_default();
        let named = encoder.map(|e| (e.name(), e.dims()));
        let version = build::stage(&self.folder, &gathered.shows, &vectors, named, &fresh)?;
        let checked = build::check(&self.folder, version)?;
        report.checked = Some(checked.clone());
        report.active = self.folder.active().active;
        if let Err(e) = build::must_pass(&checked) {
            let _ = fs::remove_file(self.folder.index(version));
            report.complete = false;
            report.troubles.push(e.to_string());
            return Ok(());
        }
        self.folder.activate(version)?;
        self.store.set_mark("built", &print)?;
        report.active = Some(version);
        Ok(())
    }

    /// Take in what research wrote. A record that will not do is refused
    /// with why, its series tried again later, and the others are kept. A
    /// dry report only says what would be refused.
    pub fn take_in(&mut self, files: &[PathBuf], report: &mut Report) -> Result<()> {
        let facts = self.store.facts()?;
        let gathered = build::gather(&self.store)?;
        let later = {
            let day: jiff::civil::Date = self.today.parse()?;
            day.saturating_add(20.days()).to_string()
        };
        for path in files {
            let text = fs::read_to_string(path)
                .with_context(|| format!("Cannot read {}", path.display()))?;
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            for (at, line) in entries(&text).into_iter().enumerate() {
                let record: Record = match serde_json::from_str(&line) {
                    Ok(record) => record,
                    Err(e) => {
                        report
                            .refused
                            .push(format!("{name}, record {}: {e}", at + 1));
                        // Its number may be readable all the same.
                        let maze = serde_json::from_str::<serde_json::Value>(&line)
                            .ok()
                            .and_then(|v| u32::try_from(v["maze"].as_u64()?).ok());
                        if let Some(maze) = maze.filter(|_| !report.dry) {
                            self.store
                                .defer(maze, &later, "its record could not be read")?;
                            report.deferred += 1;
                        }
                        continue;
                    }
                };
                let Some(listed) = self.store.show(record.maze)? else {
                    report.refused.push(format!(
                        "{}: there is no series {}",
                        record.name, record.maze
                    ));
                    continue;
                };
                let item = gathered.items.get(&record.maze);
                let names = item.and_then(|i| facts.get(i)).map(|(f, _)| &f.names[..]);
                let wrong = record.problems(&listed, names.unwrap_or_default(), &self.today);
                if wrong.is_empty() {
                    if !report.dry {
                        self.store.put_record(&record, &self.today)?;
                    }
                    report.researched += 1;
                } else {
                    let why = wrong.join("; ");
                    if !report.dry {
                        self.store.defer(record.maze, &later, &why)?;
                        report.deferred += 1;
                    }
                    report
                        .refused
                        .push(format!("{name}, {}: {why}", listed.name));
                }
            }
        }
        report.waiting = self.store.queued()?;
        Ok(())
    }
}

/// How much a description of a series is worth: what people look for, what
/// is new, and now and then what nobody looks at.
fn worth(show: &torflix_recommend::Show, year: i32) -> f64 {
    let age = show.year().map_or(30, |y| (year - y).max(0));
    let recent = if age <= 1 { 25. } else { 0. };
    // Little-known series that were liked are the ones nobody else tells of.
    let gem = match show.rating {
        Some(r) if r >= 7.8 && show.fame < 70 => 20.,
        _ => 0.,
    };
    let foreign = if show.language == "en" { 0. } else { 5. };
    f64::from(show.fame) + recent + gem + foreign
}

/// Records of a file: a list, one alone, or one on each line.
fn entries(text: &str) -> Vec<String> {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Array(all)) => all.iter().map(|v| v.to_string()).collect(),
        Ok(one) => vec![one.to_string()],
        Err(_) => text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;
    use crate::research::tests::record;
    use serde_json::{Value, json};

    /// Services with a few series, some of which can be out of order.
    struct Fake {
        pages: Vec<Vec<Value>>,
        links: Vec<[&'static str; 5]>,
        /// Starts of addresses that fail, and what went out.
        down: RefCell<Vec<&'static str>>,
        asked: RefCell<BTreeMap<&'static str, usize>>,
    }

    fn row(values: &[(&str, &str)]) -> Value {
        let cells = values.iter().filter(|(_, v)| !v.is_empty());
        cells
            .map(|(k, v)| ((*k).to_owned(), json!({ "value": v })))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    impl Fake {
        fn count(&self, what: &'static str) -> Result<(), Trouble> {
            *self.asked.borrow_mut().entry(what).or_default() += 1;
            match self.down.borrow().contains(&what) {
                true => Err(Trouble::Later("HTTP 503".into())),
                false => Ok(()),
            }
        }

        fn asked(&self) -> BTreeMap<&'static str, usize> {
            std::mem::take(&mut self.asked.borrow_mut())
        }
    }

    impl Web for Fake {
        fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, Trouble> {
            let of = |name| query.iter().find(|(k, _)| *k == name).map_or("", |q| q.1);
            let rows = |rows: Vec<Value>| {
                Ok(json!({"results": {"bindings": rows}})
                    .to_string()
                    .into_bytes())
            };
            if url.contains("tvmaze") {
                let page: usize = of("page").parse().unwrap();
                self.count(if page == 0 { "page 0" } else { "page 1+" })?;
                let page = self.pages.get(page).ok_or(Trouble::Missing)?;
                return Ok(Value::from(page.clone()).to_string().into_bytes());
            }
            if of("query").contains("P4983") {
                self.count("links")?;
                return rows(
                    self.links
                        .iter()
                        .map(|[i, tmdb, maze, imdb, tvdb]| {
                            let item = format!("http://www.wikidata.org/entity/{i}");
                            row(&[
                                ("i", &item),
                                ("tmdb", tmdb),
                                ("maze", maze),
                                ("imdb", imdb),
                                ("tvdb", tvdb),
                            ])
                        })
                        .collect(),
                );
            }
            let ids: Vec<&str> = of("ids").split('|').collect();
            let item = |id: &str| json!([{"rank": "normal", "mainsnak": {"datavalue": {"value": {"id": id}}}}]);
            let mut entities = serde_json::Map::new();
            self.count(if ids.contains(&"Q50") {
                "names"
            } else {
                "facts"
            })?;
            for id in ids {
                let entity = match id {
                    "Q7" => json!({
                        "labels": {"de": {"value": "Der stille Pass"}},
                        "claims": {
                            "P170": item("Q50"), "P161": item("Q51"), "P495": item("Q38"),
                            "P1476": [{"rank": "normal", "mainsnak": {"datavalue":
                                {"value": {"text": "Il passo quieto", "language": "it"}}}}],
                        },
                    }),
                    "Q50" => json!({"labels": {"en": {"value": "Ada Maker"}}}),
                    "Q38" => json!({
                        "labels": {"en": {"value": "Italy"}},
                        "claims": {"P297": [{"rank": "normal", "mainsnak": {"datavalue": {"value": "IT"}}}]},
                    }),
                    _ => json!({"missing": ""}),
                };
                entities.insert(id.to_owned(), entity);
            }
            Ok(json!({ "entities": entities }).to_string().into_bytes())
        }
    }

    fn show(id: u32, name: &str, summary: &str) -> Value {
        json!({
            "id": id, "name": name, "type": "Scripted", "language": "Italian",
            "genres": ["Drama", "Mystery"], "status": "Ended", "averageRuntime": 50,
            "premiered": "2019-03-01", "ended": "2019-04-01", "rating": {"average": 8.1},
            "weight": 40, "network": {"country": {"code": "IT"}},
            "externals": {"thetvdb": null, "imdb": format!("tt{:07}", id + 100)},
            "summary": format!("<p>{summary}</p>"), "updated": 5,
        })
    }

    fn fake() -> Fake {
        let long = "A border guard in a dark village keeps a secret from a teacher.";
        let mut talk = show(9, "Late Talk", long);
        talk["type"] = "Talk Show".into();
        Fake {
            pages: vec![
                vec![
                    show(7, "The Quiet Pass", long),
                    show(8, "Dark Village", long),
                ],
                vec![talk, show(300, "Remake", long), show(301, "Original", long)],
            ],
            links: vec![
                ["Q7", "700", "7", "tt0000107", ""],
                ["Q8", "800", "", "tt0000108", ""],
                ["Q3", "900", "", "tt0000400", ""],
                ["Q3", "900", "", "tt0000401", ""],
            ],
            down: RefCell::default(),
            asked: RefCell::default(),
        }
    }

    fn limits() -> Limits {
        Limits {
            until: Instant::now() + Duration::from_secs(60),
            pages: None,
            batch: usize::MAX,
            facts: usize::MAX,
            threads: 2,
        }
    }

    fn catalog(at: &Path, today: &str) -> Catalog {
        Catalog::for_test(at, today, Some(crate::encode::tests::tiny(true)))
    }

    fn index(catalog: &Catalog) -> Index {
        Index::open(&catalog.folder.in_use().unwrap()).unwrap()
    }

    #[test]
    fn the_first_build_and_a_second_one_with_nothing_new() {
        let dir = tempfile::tempdir().unwrap();
        let web = fake();
        let mut first = catalog(dir.path(), "2026-12-01");
        let report = first.refresh(&web, &limits(), |_| {}).unwrap();
        assert!(report.complete, "{report:?}");
        assert_eq!((report.listed.new, report.facts, report.vectors), (5, 2, 2));
        assert_eq!((report.active, report.unclear), (Some(1), 2));
        let made = index(&first);
        // Not the talk show, and neither of the two with one number.
        let names: Vec<&str> = made.shows().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["The Quiet Pass", "Dark Village"]);
        let quiet = made.show(0);
        assert_eq!((quiet.tmdb, quiet.language.as_str()), (Some(700), "it"));
        assert_eq!(quiet.creators, ["Ada Maker"]);
        assert_eq!(quiet.countries, ["IT"]);
        assert_eq!(quiet.aliases, ["Il passo quieto", "Der stille Pass"]);
        assert_eq!(made.named("der stille pass", None), [0]);
        assert!(first.done().unwrap());
        assert_eq!(first.store.queued().unwrap(), 2);

        // The next month nothing has changed: the lists are read, and no
        // facts, vectors or index are made again.
        web.asked();
        let mut second = catalog(dir.path(), "2027-01-01");
        assert!(!second.done().unwrap());
        let report = second.refresh(&web, &limits(), |_| {}).unwrap();
        assert!(report.complete);
        assert_eq!(
            (report.listed.same, report.facts, report.vectors),
            (5, 0, 0)
        );
        assert_eq!((report.vectors_kept, report.active), (2, Some(1)));
        let asked = web.asked();
        assert_eq!((asked.get("facts"), asked.get("names")), (None, None));
    }

    #[test]
    fn a_run_cut_short_goes_on_where_it_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let web = fake();
        web.down.replace(vec!["page 1+"]);
        let mut catalog = catalog(dir.path(), "2026-12-01");
        let report = catalog.refresh(&web, &limits(), |_| {}).unwrap();
        assert!(!report.complete && !catalog.done().unwrap());
        assert_eq!(report.troubles.len(), 1, "{:?}", report.troubles);
        // What was read is of use already.
        assert_eq!((report.listed.new, report.active), (2, Some(1)));
        web.down.replace(Vec::new());
        web.asked();
        let report = catalog.refresh(&web, &limits(), |_| {}).unwrap();
        assert!(report.complete && catalog.done().unwrap());
        assert_eq!(web.asked().get("page 0"), None, "not from the start");
        // A series deleted since is not in the next one.
        let mut later = web;
        later.pages[0].pop();
        catalog.today = "2027-01-01".into();
        let report = catalog.refresh(&later, &limits(), |_| {}).unwrap();
        assert_eq!(report.gone, 1);
    }

    #[test]
    fn a_source_that_is_down_costs_nothing_that_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let web = fake();
        let mut catalog = catalog(dir.path(), "2026-12-01");
        catalog.refresh(&web, &limits(), |_| {}).unwrap();
        catalog.today = "2027-01-01".into();
        web.down.replace(vec!["links", "facts", "page 0"]);
        let report = catalog.refresh(&web, &limits(), |_| {}).unwrap();
        assert!(!report.complete);
        assert_eq!(report.troubles.len(), 2, "{:?}", report.troubles);
        assert_eq!(index(&catalog).shows().len(), 2);
        assert!(!catalog.done().unwrap());
    }

    #[test]
    fn research_is_taken_in_record_by_record() {
        let dir = tempfile::tempdir().unwrap();
        let web = fake();
        let mut catalog = catalog(dir.path(), "2026-12-01");
        catalog.refresh(&web, &limits(), |_| {}).unwrap();
        let good = record();
        let mut other = record();
        (other.maze, other.name) = (8, "Somebody Else".into());
        let mut unknown = record();
        unknown.maze = 99;
        let file = dir.path().join("batch.jsonl");
        let line = |r: &Record| serde_json::to_string(r).unwrap();
        let text = [
            line(&good),
            line(&other),
            "{\"maze\": 8, broken".into(),
            line(&unknown),
        ];
        fs::write(&file, text.join("\n")).unwrap();
        // A look at what is wrong with them changes nothing.
        let mut look = Report {
            dry: true,
            ..Report::default()
        };
        catalog
            .take_in(std::slice::from_ref(&file), &mut look)
            .unwrap();
        assert_eq!((look.researched, look.refused.len()), (1, 3));
        assert!(catalog.store.records().unwrap().is_empty());
        assert_eq!(catalog.store.waiting(9, "2026-12-01").unwrap().len(), 2);

        let mut report = Report::default();
        catalog.take_in(&[file], &mut report).unwrap();
        assert_eq!(
            (report.researched, report.refused.len()),
            (1, 3),
            "{report:?}"
        );
        // The refused one waits for another try, not in this run.
        assert_eq!(catalog.store.queued().unwrap(), 1);
        assert!(catalog.store.waiting(9, "2026-12-01").unwrap().is_empty());
        assert_eq!(catalog.store.waiting(9, "2027-01-01").unwrap()[0].tries, 1);

        let mut report = Report::default();
        catalog.build(&limits(), &mut report, &mut |_| {}).unwrap();
        assert_eq!(
            (report.vectors, report.vectors_kept),
            (1, 1),
            "only the changed one"
        );
        let made = index(&catalog);
        assert_eq!(made.show(0).told, Told::Researched);
        assert_eq!(made.show(0).traits[0], "slow-burn");
        assert_eq!(made.about().researched, 1);
        // And back again.
        assert_eq!(catalog.folder.roll_back().unwrap(), 1);
        assert_eq!(index(&catalog).about().researched, 0);
        assert_eq!(catalog.folder.roll_back().unwrap(), 2);
    }

    #[test]
    fn a_vector_of_an_older_text_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = catalog(dir.path(), "2026-12-01");
        catalog.refresh(&fake(), &limits(), |_| {}).unwrap();
        catalog.store.put_record(&record(), "2026-12-01").unwrap();
        let none = Limits {
            batch: 0,
            ..limits()
        };
        let mut report = Report::default();
        catalog.build(&none, &mut report, &mut |_| {}).unwrap();
        // One of two is too few, and the index from before stays.
        assert_eq!(report.checked.as_ref().unwrap().with_vector, 1);
        assert!(report.rejected().is_err());
        assert_eq!(report.active, Some(1));
    }

    #[test]
    fn an_index_that_cannot_be_read_is_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = catalog(dir.path(), "2026-12-01");
        catalog.refresh(&fake(), &limits(), |_| {}).unwrap();
        fs::write(catalog.folder.index(1), b"cut short").unwrap();
        let mut report = Report::default();
        catalog.build(&limits(), &mut report, &mut |_| {}).unwrap();
        assert_eq!(report.active, Some(2));
        assert_eq!(index(&catalog).shows().len(), 2);
        // Nor is one a way back, where there is another.
        catalog.store.put_record(&record(), "2026-12-01").unwrap();
        catalog.build(&limits(), &mut report, &mut |_| {}).unwrap();
        fs::write(catalog.folder.index(3), b"cut short").unwrap();
        catalog.build(&limits(), &mut report, &mut |_| {}).unwrap();
        assert_eq!(report.active, Some(4));
        assert_eq!(catalog.folder.roll_back().unwrap(), 2);
    }

    #[test]
    fn another_encoder_makes_all_vectors_anew_and_none_are_mixed() {
        let dir = tempfile::tempdir().unwrap();
        let web = fake();
        let mut catalog = catalog(dir.path(), "2026-12-01");
        catalog.refresh(&web, &limits(), |_| {}).unwrap();
        assert_eq!(index(&catalog).about().encoder, "tiny/1");
        let mut old = Catalog::for_test(dir.path(), "2026-12-01", None);
        let mut report = Report::default();
        old.build(&limits(), &mut report, &mut |_| {}).unwrap();
        let without = index(&old);
        assert_eq!((without.about().dims, without.has_vector(0)), (0, false));
    }

    #[test]
    fn an_index_that_lost_series_is_not_put_to_use() {
        let dir = tempfile::tempdir().unwrap();
        let web = fake();
        let mut catalog = catalog(dir.path(), "2026-12-01");
        catalog.refresh(&web, &limits(), |_| {}).unwrap();
        let mut less = web;
        less.links.remove(1);
        less.links.push(["Q7", "701", "7", "", ""]);
        less.links.push(["Q9", "702", "", "", ""]);
        catalog.today = "2027-01-01".into();
        let report = catalog.refresh(&less, &limits(), |_| {}).unwrap();
        assert!(!report.complete && report.rejected().is_err());
        let problems = report.checked.unwrap().problems;
        assert!(
            problems.iter().any(|p| p.contains("TMDB numbers")),
            "{problems:?}"
        );
        assert_eq!(catalog.folder.active().active, Some(1));
        assert!(!catalog.folder.index(2).exists());
    }

    #[test]
    fn one_run_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder(dir.path().into());
        Lock::take(&folder, Some("agent")).unwrap().hold();
        assert!(Lock::take(&folder, None).is_err());
        assert!(Lock::take(&folder, Some("another")).is_err());
        drop(Lock::take(&folder, Some("agent")).unwrap());
        assert!(Lock::take(&folder, None).is_err(), "still held");
        // Nobody has renewed it for hours.
        let old = Held {
            token: "agent".into(),
            since: 0,
            alive: Timestamp::now().as_millisecond() - 5 * 3_600_000,
        };
        fs::write(
            dir.path().join("run.lock"),
            serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();
        Lock::take(&folder, Some("another")).unwrap().release();
        // A single command is known by its process, however long it takes.
        let working = Lock::take(&folder, None).unwrap();
        let single = Held {
            token: String::new(),
            ..old
        };
        let single = serde_json::to_vec(&single).unwrap();
        fs::write(dir.path().join("run.lock"), &single).unwrap();
        assert!(Lock::take(&folder, None).is_err(), "still working");
        drop(working);
        // What one leaves that was ended is in nobody's way.
        let now = Timestamp::now().as_millisecond();
        let ended = format!(r#"{{"token":"","since":{now},"alive":{now}}}"#);
        fs::write(dir.path().join("run.lock"), ended).unwrap();
        drop(Lock::take(&folder, None).unwrap());
        Lock::take(&folder, None).unwrap();
    }
}
