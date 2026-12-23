//! Keeps the catalog of series: see docs/catalog.md.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use torflix_catalog::encode::{FILES, KNOWN};
use torflix_catalog::run::{Lock, machine};
use torflix_catalog::web::Online;
use torflix_catalog::{Catalog, Config, Folder, Limits, Report, build, model, research};
use torflix_recommend::Index;
use torflix_recommend::traits;

const USAGE: &str = "torflix-catalog [--folder DIR] [--token T] COMMAND

  status                   what there is, what waits, and which version is in use
  setup [--machine NAME|this] [--research N] [--requests N] [--minutes N] [--encoder NAME]
                           write config.json
  encoder                  download the encoder's files (about 90 MB, no key)
  begin --token T          take the lock for a run of several commands
  run [--force] [--dry-run] [--pages N] [--batch N]
                           read what changed and put a checked index to use
  queue [--take N]         series waiting for research, as JSON
  guide                    the record layout and vocabulary, as JSON
  ingest [--dry-run] FILE|DIR...
                           take researched records in, or only say what is wrong with them
  defer MAZE NOTE          try a series again later
  build                    put what was taken in to use
  check [VERSION]          check an index
  rollback                 go back to the index before
  find NAME                look a series up in the index in use
  model promote NEW MODEL REPORT METHOD
  model rollback MODEL     see docs/recommendations.md
  end --token T            give the lock back

  TORFLIX_CATALOG and TORFLIX_CATALOG_TOKEN stand for --folder and --token.";

/// Where the app keeps its data.
fn usual_folder() -> Result<PathBuf> {
    let home = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let data = match cfg!(windows) {
        true => home("APPDATA").map(|p| p.join("Torflix").join("data")),
        false => home("HOME").map(|p| p.join("Library/Application Support/Torflix")),
    };
    Ok(data.context("Say where with --folder")?.join("catalog"))
}

/// Takes `--name value` out of the arguments.
fn option(args: &mut Vec<String>, name: &str) -> Result<Option<String>> {
    let Some(at) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    args.remove(at);
    ensure!(at < args.len(), "{name} takes a value");
    Ok(Some(args.remove(at)))
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    let had = args.len();
    args.retain(|a| a != name);
    args.len() < had
}

fn number<T: std::str::FromStr>(args: &mut Vec<String>, name: &str) -> Result<Option<T>> {
    let value = option(args, name)?;
    value
        .map(|v| {
            v.parse()
                .ok()
                .with_context(|| format!("{name} takes a number"))
        })
        .transpose()
}

fn keep_report(folder: &Folder, report: &Report) -> Result<()> {
    let text = report.text();
    println!("{text}");
    let now = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S").to_string();
    let path = folder.0.join("reports").join(format!("{now}.md"));
    Folder::write(&path, text.as_bytes())?;
    println!("Report: {}", path.display());
    Ok(())
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let folder = option(&mut args, "--folder")?.or_else(|| set("TORFLIX_CATALOG"));
    let folder = Folder(folder.map_or_else(usual_folder, |f| Ok(f.into()))?);
    let token = option(&mut args, "--token")?.or_else(|| set("TORFLIX_CATALOG_TOKEN"));
    let token = token.as_deref();
    if args.is_empty() {
        bail!("{USAGE}");
    }
    let command = args.remove(0);
    match command.as_str() {
        "status" => status(&folder),
        "setup" => {
            let mut config = Config::read(&folder)?;
            if let Some(name) = option(&mut args, "--machine")? {
                config.machine = if name == "this" { machine() } else { name };
            }
            config.research = number(&mut args, "--research")?.unwrap_or(config.research);
            config.requests = number(&mut args, "--requests")?.unwrap_or(config.requests);
            config.minutes = number(&mut args, "--minutes")?.unwrap_or(config.minutes);
            if let Some(name) = option(&mut args, "--encoder")? {
                ensure!(
                    KNOWN.iter().any(|k| k.name == name),
                    "There is no encoder {name}"
                );
                config.encoder = name;
            }
            config.write(&folder)?;
            println!("{}", serde_json::to_string_pretty(&config)?);
            Ok(())
        }
        "encoder" => fetch_encoder(&folder),
        "begin" => {
            let token = token.context("--token is missing")?;
            Lock::take(&folder, Some(token))?.hold();
            status(&folder)
        }
        "end" => {
            Lock::take(&folder, Some(token.context("--token is missing")?))?.release();
            println!("The run is over.");
            Ok(())
        }
        "run" => run(&folder, token, args),
        "queue" => {
            let catalog = Catalog::open(&folder.0)?;
            let most = number(&mut args, "--take")?.unwrap_or(catalog.config.research);
            let facts = catalog.store.facts()?;
            let gathered = build::gather(&catalog.store)?;
            for row in catalog.store.waiting(most, &catalog.today)? {
                let Some(show) = gathered.shows.iter().find(|s| s.maze == row.maze) else {
                    continue;
                };
                let names = gathered.items.get(&row.maze).and_then(|i| facts.get(i));
                // One series a line, so that a long queue can be read in parts.
                let line = json!({
                    "maze": show.maze, "name": show.name, "year": show.year(),
                    "countries": show.countries, "language": show.language,
                    "genres": show.genres, "form": show.form, "status": show.status,
                    "creators": show.creators, "synopsis": show.overview,
                    "also": names.map(|(f, _)| &f.names),
                    "page": show.page(), "why": row.why, "tries": row.tries, "note": row.note,
                });
                println!("{line}");
            }
            Ok(())
        }
        "guide" => {
            let terms: Vec<_> = traits::TERMS
                .iter()
                .map(|t| json!({"term": t.id, "side": format!("{:?}", t.side), "said": t.said}))
                .collect();
            let scales: Vec<_> = traits::SCALES
                .iter()
                .map(|s| json!({"scale": s.id, "1": s.low, "3": s.middle, "5": s.high}))
                .collect();
            let guide = json!({
                "schema": research::SCHEMA, "vocabulary": traits::VOCABULARY,
                "terms": terms, "scales": scales,
            });
            println!("{}", serde_json::to_string_pretty(&guide)?);
            Ok(())
        }
        "ingest" => {
            let dry = flag(&mut args, "--dry-run");
            ensure!(!args.is_empty(), "Which files?");
            let _lock = Lock::take(&folder, token)?;
            let mut catalog = Catalog::open(&folder.0)?;
            let mut report = Report {
                period: catalog.period(),
                active: folder.active().active,
                dry,
                ..Report::default()
            };
            let mut files: Vec<PathBuf> = Vec::new();
            for given in args.iter().map(PathBuf::from) {
                if !given.is_dir() {
                    files.push(given);
                    continue;
                }
                let inside = std::fs::read_dir(&given)?.collect::<std::io::Result<Vec<_>>>()?;
                let inside = inside.into_iter().map(|e| e.path());
                files.extend(inside.filter(|p| p.extension().is_some_and(|e| e == "json")));
            }
            files.sort();
            catalog.take_in(&files, &mut report)?;
            for why in &report.refused {
                println!("refused: {why}");
            }
            if dry {
                return Ok(());
            }
            println!("{} records taken in", report.researched);
            println!(
                "{} series wait. Put them to use with: torflix-catalog build",
                report.waiting
            );
            Ok(())
        }
        "defer" => {
            let [maze, note] = &args[..] else {
                bail!("Which series, and why?");
            };
            let _lock = Lock::take(&folder, token)?;
            let catalog = Catalog::open(&folder.0)?;
            let later = jiff::Zoned::now()
                .date()
                .saturating_add(jiff::Span::new().days(20));
            catalog.store.defer(maze.parse()?, &later.to_string(), note)
        }
        "build" => {
            let _lock = Lock::take(&folder, token)?;
            let mut catalog = Catalog::open(&folder.0)?;
            let limits = Limits::of(&catalog.config);
            let mut report = Report {
                period: catalog.period(),
                complete: true,
                ..Report::default()
            };
            catalog.build(&limits, &mut report, &mut |step| eprintln!("{step}"))?;
            keep_report(&folder, &report)?;
            report.rejected()
        }
        "check" => {
            let version = match args.first() {
                Some(v) => v.parse()?,
                None => folder.active().active.context("No index is in use")?,
            };
            let checked = build::check(&folder, version)?;
            println!("{}", serde_json::to_string_pretty(&checked)?);
            build::must_pass(&checked)
        }
        "rollback" => {
            let _lock = Lock::take(&folder, token)?;
            println!("Version {} is in use again.", folder.roll_back()?);
            // The next build is not to take the index in use for its own.
            Catalog::open(&folder.0)?.store.clear_mark("built")
        }
        "find" => {
            let path = folder.in_use().context("No index is in use")?;
            let index = Index::open(&path)?;
            for at in index.named(&args.join(" "), None) {
                println!("{}", serde_json::to_string_pretty(index.show(at))?);
            }
            Ok(())
        }
        "model" => match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["promote", new, model, report, method] => {
                let _lock = Lock::take(&folder, token)?;
                let report = std::fs::read_to_string(report)?;
                let wrong = model::objections(&report, method)?;
                model::promote(Path::new(new), Path::new(model), &wrong)?;
                println!("The new model is in place. Open it again in Settings.");
                Ok(())
            }
            ["rollback", model] => {
                let _lock = Lock::take(&folder, token)?;
                model::roll_back(Path::new(model))?;
                println!("The earlier model is back in place.");
                Ok(())
            }
            _ => bail!("{USAGE}"),
        },
        _ => bail!("{USAGE}"),
    }
}

fn status(folder: &Folder) -> Result<()> {
    let catalog = Catalog::open(&folder.0)?;
    let active = folder.active();
    let index = folder.in_use().map(|p| Index::open(&p)).transpose();
    let broken = index.as_ref().err().map(|e| format!("{e:#}"));
    let index = index.ok().flatten();
    let runs: Vec<_> = catalog
        .store
        .runs(6)?
        .into_iter()
        .map(|(period, started, state)| json!({"period": period, "started": started, "state": state}))
        .collect();
    let status = json!({
        "folder": folder.0,
        "config": catalog.config,
        "this_machine": machine(),
        "period": catalog.period(),
        "period_done": catalog.done()?,
        "active": active,
        "index": index.as_ref().map(Index::about),
        "index_trouble": broken,
        "encoder_installed": catalog.encoder().map(|e| e.name()),
        "listed": catalog.store.mark("listed")?,
        "unfinished_listing": catalog.store.mark("pass")?,
        "linked": catalog.store.mark("linked")?,
        "waiting_for_research": catalog.store.queued()?,
        "runs": runs,
    });
    println!("{}", serde_json::to_string_pretty(&status)?);
    Ok(())
}

fn run(folder: &Folder, token: Option<&str>, mut args: Vec<String>) -> Result<()> {
    let force = flag(&mut args, "--force");
    let dry = flag(&mut args, "--dry-run");
    let config = Config::read(folder)?;
    let _lock = Lock::take(folder, token)?;
    // A dry run works on a copy, so that nothing it reads is kept.
    let scratch = folder.0.join("dry-run");
    let at = match dry {
        true => {
            let _ = std::fs::remove_dir_all(&scratch);
            std::fs::create_dir_all(&scratch)?;
            for name in ["catalog.db", "config.json"] {
                let from = folder.0.join(name);
                if from.exists() {
                    std::fs::copy(&from, scratch.join(name))?;
                }
            }
            scratch.clone()
        }
        false => folder.0.clone(),
    };
    let mut catalog = Catalog::open(&at)?;
    if !force && !dry && catalog.done()? {
        println!(
            "{} is done already. --force runs it again.",
            catalog.period()
        );
        return Ok(());
    }
    let mut limits = Limits::of(&config);
    limits.pages = number(&mut args, "--pages")?.or(dry.then_some(3));
    limits.batch = number(&mut args, "--batch")?.unwrap_or(if dry { 200 } else { usize::MAX });
    limits.facts = limits.batch;
    ensure!(args.is_empty(), "{USAGE}");
    let web = Online::new(&config.agent, config.requests)?;
    let made = catalog.refresh(&web, &limits, |step| eprintln!("{step}"));
    drop(catalog);
    if dry {
        let _ = std::fs::remove_dir_all(&scratch);
    }
    let mut report = made?;
    report.requests = web.made();
    report.dry = dry;
    keep_report(folder, &report)?;
    report.rejected()
}

fn fetch_encoder(folder: &Folder) -> Result<()> {
    let config = Config::read(folder)?;
    let known = KNOWN.iter().find(|k| k.name == config.encoder);
    let known = known.context("The encoder of config.json is not known")?;
    let at = folder.0.join("encoder").join(known.name);
    known.fetch(&at, &config.agent)?;
    torflix_catalog::encode::Encoder::open(&at, known.name)?;
    println!("{} ({}) is in {}", known.name, known.licence, at.display());
    for file in FILES {
        println!("  {file}");
    }
    Ok(())
}
