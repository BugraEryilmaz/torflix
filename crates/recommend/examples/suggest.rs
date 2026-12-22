//! What a model makes of a history exported by Trakt, Letterboxd or IMDb:
//!
//! suggest <model file> <export>...

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use torflix_core::catalog::TitleKind;
use torflix_core::policy::suggest::Key;
use torflix_core::policy::taste::Watched;
use torflix_recommend::Model;
use torflix_recommend::import::{History, Said};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let file = args.next().context("suggest <model file> <export>...")?;
    let start = Instant::now();
    let model = Model::open(Path::new(&file))?;
    println!("{:?}, opened in {:?}", model.about(), start.elapsed());
    let mut titles: HashMap<Key, Watched> = HashMap::new();
    let mut missed = HashSet::new();
    for path in args {
        for entry in History::read(&std::fs::read(&path)?)?.entries {
            let of = &entry.title;
            let place = of
                .key()
                .and_then(|key| model.find(key))
                .or_else(|| model.find_imdb(of.imdb?))
                .or_else(|| model.find_name(of.kind, &of.name, of.year));
            let Some(place) = place else {
                missed.insert(of.name.clone());
                continue;
            };
            let key = model.key(place);
            let title = titles
                .entry(key)
                .or_insert_with(|| Watched::new(key, model.name(place), model.year(place)));
            title.last_ms = title.last_ms.max(Some(entry.at_ms));
            title.finished |= key.0 == TitleKind::Movie;
            match entry.said {
                Said::Rated(rating) if entry.episode.is_none() => {
                    title.rating = Some(rating.into())
                }
                Said::Rated(_) => title.episodes += 1,
                Said::Watched(count) if key.0 == TitleKind::Series => title.episodes += count,
                Said::Watched(_) => {}
            }
        }
    }
    println!("{} titles known, {} not", titles.len(), missed.len());
    let history: Vec<Watched> = titles.into_values().collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let start = Instant::now();
    let reading = model.read_history(&history, &[], now, |_| None);
    let left_out = HashSet::new();
    let shelves = [
        ("Recommended", reading.recommended(&left_out, 30)),
        ("Lesser known", reading.lesser_known(&left_out, 20)),
    ];
    println!("suggested in {:?}", start.elapsed());
    for (name, picks) in shelves {
        println!("\n{name}");
        for pick in picks {
            let because: Vec<&str> = pick.because.iter().map(|r| r.name.as_str()).collect();
            let year = pick.year.map(|y| format!(" ({y})")).unwrap_or_default();
            println!(
                "  {}{year}: like {}, of {}",
                pick.name,
                because.join(", "),
                pick.speak
            );
        }
    }
    Ok(())
}
