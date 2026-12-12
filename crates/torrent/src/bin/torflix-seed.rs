//! Seed one local file to a controlled swarm for streaming tests.
//!
//! torflix-seed <file> [--listen ADDR] [--rate MBIT_PER_S]
//!
//! Writes `<file>.torrent` beside the file and seeds until Ctrl-C.
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;

use anyhow::Context;
use torflix_torrent::Engine;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut file = None;
    let mut listen: SocketAddr = "127.0.0.1:6881".parse()?;
    let mut rate = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = args.next().context("--listen ADDR")?.parse()?,
            "--rate" => {
                let mbit: f64 = args.next().context("--rate MBIT_PER_S")?.parse()?;
                rate = NonZeroU32::new((mbit * 1e6 / 8.) as u32);
            }
            _ if file.is_none() => file = Some(PathBuf::from(arg)),
            _ => anyhow::bail!("unexpected argument {arg}"),
        }
    }
    let file = file.context("usage: torflix-seed <file> [--listen ADDR] [--rate MBIT_PER_S]")?;
    let folder = file
        .canonicalize()?
        .parent()
        .context("file has no parent folder")?
        .to_owned();
    let engine = Engine::new(&folder, Some(listen), rate)?;
    let torrent = file.with_extension(format!(
        "{}.torrent",
        file.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    std::fs::write(&torrent, engine.seed(&file)?)?;
    println!(
        "Seeding {} on {} at {}. Press Ctrl-C to stop.",
        torrent.display(),
        engine.listen_addr().context("not listening")?,
        rate.map_or("full rate".into(), |r| format!(
            "{} Mbit/s",
            r.get() as f64 * 8e-6
        )),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(tokio::signal::ctrl_c())?;
    Ok(())
}
