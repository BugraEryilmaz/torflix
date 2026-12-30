//! The computer's side of the iPhone app without a window, to try the phone
//! with: `cargo run -p torflix-app --example serve_phones -- <folder>`.
//!
//! It keeps its library in the folder, shares it with nobody but the peers in
//! `TORFLIX_PEERS`, and offers every video named after the folder as a file
//! of its own. The code to pair with is printed each time a phone may use a
//! new one.

use std::path::PathBuf;
use std::sync::Arc;

use torflix_app::background::Live;
use torflix_app::phones::{self, News, Start};
use torflix_app::platform::credentials::Credentials;
use torflix_app::platform::paths::Paths;
use torflix_app::{Config, TMDB};
use torflix_companion::Reach;
use torflix_core::DeviceSettings;
use torflix_core::settings::Phones;
use torflix_providers::Http;
use torflix_store::{Db, Store};

fn main() -> anyhow::Result<()> {
    let mut arguments = std::env::args().skip(1).map(PathBuf::from);
    let folder = arguments.next().expect("a folder for the library");
    let paths = Paths::under(&folder);
    paths.create()?;
    let store = Store::spawn(Db::open(&paths.database())?);
    let videos: Vec<PathBuf> = arguments
        .map(std::path::absolute)
        .collect::<Result<_, _>>()?;
    store.run_blocking(move |r| {
        if r.profiles()?.is_empty() {
            let made = r.create_profile("Ada")?;
            r.use_profile(made.id)?;
        }
        for video in videos {
            let size = std::fs::metadata(&video)?.len();
            r.add_local_file(&video, size)?;
        }
        Ok(())
    })?;
    let mut credentials = Credentials::session_only("a test".into());
    if let Ok(token) = std::env::var("TMDB_TOKEN") {
        credentials.set(TMDB, &token);
    }
    let device = DeviceSettings {
        torrents_allowed: true,
        ..Default::default()
    };
    let peers = std::env::var("TORFLIX_PEERS").unwrap_or_default();
    let http = Arc::new(Http::new(None)?);
    let (server, news) = phones::start(Start {
        key: phones::key(&mut credentials),
        reach: Reach::Nearby,
        phones: Phones::default(),
        store,
        live: Arc::new(Live::new(http, &credentials, &device)),
        config: Config {
            peers: peers.split(',').filter_map(|p| p.parse().ok()).collect(),
            cache: Some(paths.media_cache()),
            limit: None,
        },
        background: None,
    })
    .map_err(anyhow::Error::msg)?;
    println!("{}", server.invite());
    while let Ok(news) = news.recv_blocking() {
        match news {
            News::Paired(phone) => {
                println!("Paired with {}\n{}", phone.name, server.invite());
            }
            News::Join { answer, .. } => {
                let _ = answer.send(Err("This is a test: there is no sync".into()));
            }
        }
    }
    Ok(())
}
