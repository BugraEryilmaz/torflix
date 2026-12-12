//! Read a torrent through the streaming engine and cache without a window,
//! for cache and seek tests that should not take over the desktop.
//!
//! torflix-read <file.torrent|magnet:...> --peer ADDR [--cache DIR] [--cache-limit MIB]
//!              [--at FRACTION]... [--read MIB] [--hold SECONDS]
//!
//! Reads `--read` MiB at each `--at` fraction of the file, in order, like a
//! player seeking. Then waits `--hold` seconds with the torrent open, stops the
//! engine and trims the cache as the player does.
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Context;
use torflix_torrent::{Cache, Engine, default_folder};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (mut input, mut peers, mut at) = (None, Vec::new(), Vec::new());
    let (mut folder, mut limit, mut read, mut hold) = (default_folder(), 1024u64, 8u64, 0u64);
    while let Some(arg) = args.next() {
        let mut value = |name| args.next().with_context(|| format!("{arg} needs {name}"));
        match arg.as_str() {
            "--peer" => peers.push(value("ADDR")?.parse()?),
            "--cache" => folder = PathBuf::from(value("DIR")?),
            "--cache-limit" => limit = value("MIB")?.parse()?,
            "--at" => at.push(value("FRACTION")?.parse::<f64>()?),
            "--read" => read = value("MIB")?.parse()?,
            "--hold" => hold = value("SECONDS")?.parse()?,
            _ if input.is_none() => input = Some(arg),
            _ => anyhow::bail!("unexpected argument {arg}"),
        }
    }
    let input = input.context("usage: torflix-read <file.torrent|magnet:...> --peer ADDR ...")?;
    if at.is_empty() {
        at.push(0.);
    }

    let start = Instant::now();
    let log = |line: String| println!("{:7.1} {line}", start.elapsed().as_secs_f64());
    let target = limit
        .checked_mul(1 << 20)
        .context("--cache-limit is too large")?;
    let cache = Cache::open(&folder, target)?;
    let engine = Engine::new(&folder, None, None)?;
    let stream = engine.open(&input, peers, &cache)?;
    let (size, status) = (stream.size, stream.status());
    log(format!("opened {} ({size} bytes)", stream.name));
    let mut reader = stream.into_reader();
    let mut buf = vec![0; 1 << 20];
    for fraction in at {
        let position = ((size as f64 * fraction) as u64).min(size.saturating_sub(1));
        let begun = Instant::now();
        reader.seek(SeekFrom::Start(position))?;
        let mut left = read.saturating_mul(1 << 20).min(size - position);
        while left > 0 {
            let want = buf.len().min(left as usize);
            reader.read_exact(&mut buf[..want])?;
            left -= want as u64;
        }
        log(format!(
            "read at {fraction:.3} in {:.1} s   {}",
            begun.elapsed().as_secs_f64(),
            status()
        ));
    }
    for _ in 0..hold {
        std::thread::sleep(Duration::from_secs(1));
    }
    if hold > 0 {
        log(format!("held {hold} s   {}", status()));
    }
    // Close every torrent handle before stopping, as the player does.
    drop((reader, status));
    drop(engine);
    log(format!("cache trimmed to {} MiB", cache.trim()? >> 20));
    Ok(())
}
