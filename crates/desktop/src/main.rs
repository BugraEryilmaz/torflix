use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use torflix_player::Source;
use torflix_torrent::{Cache, Engine};

mod card;
mod controls;
mod home;
mod library;
mod poster;
mod tray;
mod video;

use home::Shell;

const USAGE: &str = "Usage: torflix-desktop [<local.mkv|local.mp4|file.torrent|magnet:...>]... \
                     [--play] [--peer ADDR]... [--cache DIR] [--cache-limit MIB] \
                     [--samples N] [--artwork-delay MS] [--no-tray] [--background] \
                     [--bench-scroll SECONDS]";

/// Where torrents are cached and which peers they use.
pub struct Config {
    peers: Vec<SocketAddr>,
    cache: PathBuf,
    limit: u64,
}

struct Args {
    inputs: Vec<String>,
    config: Config,
    play: bool,
    samples: usize,
    artwork_delay: Duration,
    tray: bool,
    /// Open without activating the app or taking keyboard focus.
    background: bool,
    bench: Option<f64>,
}

fn args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mut parsed = Args {
        inputs: Vec::new(),
        config: Config {
            peers: Vec::new(),
            cache: torflix_torrent::default_folder(),
            limit: 1024,
        },
        play: false,
        samples: 2000,
        artwork_delay: Duration::from_millis(1500),
        tray: true,
        background: false,
        bench: None,
    };
    fn value<T: std::str::FromStr>(arg: Option<String>, error: &str) -> Result<T, String> {
        arg.and_then(|a| a.parse().ok())
            .ok_or_else(|| error.to_owned())
    }
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--peer" => parsed
                .config
                .peers
                .push(value(args.next(), "--peer takes an IP address and port")?),
            "--cache" => parsed.config.cache = args.next().ok_or("--cache takes a folder")?.into(),
            "--cache-limit" => {
                parsed.config.limit = value(args.next(), "--cache-limit takes a size in MiB")?
            }
            "--play" => parsed.play = true,
            "--samples" => parsed.samples = value(args.next(), "--samples takes a card count")?,
            "--artwork-delay" => {
                parsed.artwork_delay =
                    Duration::from_millis(value(args.next(), "--artwork-delay takes milliseconds")?)
            }
            "--no-tray" => parsed.tray = false,
            "--background" => parsed.background = true,
            "--bench-scroll" => {
                let seconds: f64 = value(args.next(), "--bench-scroll takes seconds")?;
                if !(seconds.is_finite() && seconds > 0.) {
                    return Err("--bench-scroll takes a positive number of seconds".into());
                }
                parsed.bench = Some(seconds)
            }
            _ if arg.starts_with("--") => return Err(format!("Unexpected option {arg}")),
            _ => parsed.inputs.push(arg),
        }
    }
    if parsed.play && parsed.inputs.is_empty() {
        return Err("--play needs a file, torrent or magnet link".into());
    }
    Ok(parsed)
}

pub fn is_torrent(input: &str) -> bool {
    input.starts_with("magnet:") || input.to_ascii_lowercase().ends_with(".torrent")
}

/// The engine must outlive the player, which owns the stream until it closes.
pub fn open(input: &str, config: &Config) -> Result<(Source, Option<(Engine, Cache)>), String> {
    if !is_torrent(input) {
        let path = std::path::Path::new(input);
        if !path.is_file() {
            return Err("Cannot find a regular media file".into());
        }
        return Ok((Source::file(path).map_err(|e| e.to_string())?, None));
    }
    let error = |e: anyhow::Error| format!("{e:#}");
    // Trims what earlier sessions left, including after a crash.
    let target = config
        .limit
        .checked_mul(1 << 20)
        .ok_or("--cache-limit is too large")?;
    let cache = Cache::open(&config.cache, target).map_err(|e| e.to_string())?;
    let engine = Engine::new(&config.cache, None, None).map_err(error)?;
    let stream = engine
        .open(input, config.peers.clone(), &cache)
        .map_err(error)?;
    let source = Source {
        name: stream.name.clone(),
        size: stream.size,
        status: Box::new(stream.status()),
        interrupt: Box::new(stream.interrupt()),
        reader: Box::new(stream.into_reader()),
    };
    Ok((source, Some((engine, cache))))
}

fn main() {
    let args = args().unwrap_or_else(|error| {
        eprintln!("{error}\n{USAGE}");
        std::process::exit(2);
    });
    gpui_platform::application().run(move |cx: &mut App| {
        home::bind_keys(cx);
        let (send, commands) = async_channel::unbounded();
        // A timed --play run has nothing to return to, so it skips the tray.
        let tray = if args.tray && !args.play {
            tray::install(send)
                .inspect_err(|e| eprintln!("Tray unavailable, closing quits: {e}"))
                .ok()
        } else {
            None
        };
        let hide_on_close = tray.is_some();
        let shelves = library::shelves(&args.inputs, args.samples);
        let config = Arc::new(args.config);
        let (play, bench, delay) = (args.play, args.bench, args.artwork_delay);
        let background = args.background;
        let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(420.), px(480.))),
                focus: !background,
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title("Torflix");
                let shell = cx.new(|cx| Shell::new(shelves, config, delay, window, cx));
                let weak = shell.downgrade();
                // Closing hides to the tray. Without one it quits, after
                // libmpv has torn down its native window.
                window.on_window_should_close(cx, move |window, cx| {
                    if hide_on_close {
                        tray::hide(window, cx);
                    } else {
                        let _ = weak.update(cx, |shell, cx| shell.quit(cx));
                    }
                    false
                });
                shell.update(cx, |shell, cx| {
                    if play {
                        shell.play_first(window, cx);
                    }
                    if let Some(seconds) = bench {
                        // The first render requests the next frame.
                        shell.bench(seconds);
                    }
                });
                shell
            },
        );
        cx.spawn(async move |cx| {
            let window = window.await?;
            // Keep the icon alive. Without one, the channel is already closed.
            let _tray = tray;
            while let Ok(command) = commands.recv().await {
                window.update(cx, |shell, window, cx| match command {
                    tray::Command::Show => {
                        tray::show(window, cx);
                        shell.restore_focus(window, cx);
                    }
                    tray::Command::Quit => shell.quit(cx),
                })?;
            }
            anyhow::Ok(())
        })
        .detach();
        if !background {
            cx.activate(true);
        }
    });
}
