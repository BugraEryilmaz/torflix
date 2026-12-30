//! Torrent a film on this computer and serve it to the phone, until the
//! desktop app does it. It works in a terminal and opens no window.
//!
//! torflix-serve <magnet:...|file.torrent> [--peer ADDR]... [--cache DIR]
//!               [--cache-limit MIB] [--upload MBIT] [--relay URL | --local]
//!
//! Prints a code to paste into the app on the phone. Whoever has the code
//! can read this film until the program ends. A phone on another network
//! that cannot be reached directly is reached through a public relay, which
//! is slow, or through the one at `--relay`, whose token is read from
//! TORFLIX_RELAY_TOKEN and becomes part of the code. `--local` keeps to the
//! local network: no relay and no address lookup.
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use torflix_companion::{Film, Reach, TorrentFilm, serve};
use torflix_torrent::{Cancel, Limits, default_folder};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (mut input, mut peers, mut reach) = (None, Vec::new(), Reach::PublicRelays);
    let (mut folder, mut limit, mut upload) = (default_folder(), 4096u64, None);
    while let Some(arg) = args.next() {
        let mut value = |name| args.next().with_context(|| format!("{arg} needs {name}"));
        match arg.as_str() {
            "--peer" => peers.push(value("ADDR")?.parse()?),
            "--cache" => folder = PathBuf::from(value("DIR")?),
            "--cache-limit" => limit = value("MIB")?.parse()?,
            "--upload" => {
                let mbit: f64 = value("MBIT")?.parse()?;
                upload = NonZeroU32::new((mbit * 1e6 / 8.) as u32);
            }
            "--local" => reach = Reach::Nearby,
            "--relay" => {
                reach = Reach::Relay {
                    url: value("URL")?.parse()?,
                    token: std::env::var("TORFLIX_RELAY_TOKEN").ok(),
                }
            }
            _ if input.is_none() => input = Some(arg),
            _ => anyhow::bail!("unexpected argument {arg}"),
        }
    }
    let input = input.context("usage: torflix-serve <magnet:...|file.torrent> [--local] ...")?;
    let limit = limit
        .checked_mul(1 << 20)
        .context("--cache-limit is too large")?;
    let limits = Limits {
        upload_bps: upload,
        ..Limits::default()
    };

    println!("Looking for the film...");
    let film = TorrentFilm::open(&input, &peers, &folder, limit, limits, &Cancel::new())?;
    println!("{} ({:.1} MB)", film.name(), film.size() as f64 / 1e6);
    let film = Arc::new(film);
    let local = reach == Reach::Nearby;
    let server = serve(film.clone(), reach)?;
    if !local && !server.is_anywhere() {
        println!("The relay does not answer: the phone must be on the same network.");
    }
    println!(
        "Paste this code into Torflix on the phone:\n\n{}\n",
        server.ticket()
    );
    println!("Press Ctrl-C to stop.");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut every = tokio::time::interval(Duration::from_secs(10));
        let quit = tokio::signal::ctrl_c();
        tokio::pin!(quit);
        loop {
            tokio::select! {
                _ = &mut quit => break,
                _ = every.tick() => {
                    let readers = server.readers();
                    if readers > 0 {
                        println!("{readers} reading   {}", film.figures(true).summary);
                    }
                }
            }
        }
    });
    // The server first: its readers hold on to the film.
    drop(server);
    Ok(())
}
