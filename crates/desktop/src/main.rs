use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use torflix_player::Source;
use torflix_store::{Db, Store};
use torflix_torrent::{Cache, Engine};

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("Torflix supports Windows and macOS only.");

mod platform;
mod ui;

use platform::credentials::Credentials;
use platform::paths::Paths;
use platform::{instance, tray};
use ui::home::{Services, Shell, Start};

const USAGE: &str = "Usage: torflix-desktop [<local.mkv|local.mp4|file.torrent|magnet:...>]... \
                     [--profile NAME] [--data-dir DIR] [--play] [--peer ADDR]... [--cache DIR] \
                     [--cache-limit MIB] [--samples N] [--artwork-delay MS] [--no-tray] \
                     [--background] [--bench-scroll SECONDS]";

/// Where torrents are cached and which peers they use.
#[derive(Clone)]
pub struct Config {
    peers: Vec<SocketAddr>,
    /// Defaults to the media folder in the platform cache directory.
    cache: Option<PathBuf>,
    /// MiB. Overrides the device setting for this run.
    limit: Option<u64>,
}

struct Args {
    inputs: Vec<String>,
    config: Config,
    profile: Option<String>,
    data: Option<PathBuf>,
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
            cache: None,
            limit: None,
        },
        profile: None,
        data: None,
        play: false,
        samples: 0,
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
            "--cache" => {
                parsed.config.cache = Some(args.next().ok_or("--cache takes a folder")?.into())
            }
            "--cache-limit" => {
                parsed.config.limit = Some(value(args.next(), "--cache-limit takes a size in MiB")?)
            }
            "--profile" => parsed.profile = Some(args.next().ok_or("--profile takes a name")?),
            "--data-dir" => {
                parsed.data = Some(args.next().ok_or("--data-dir takes a folder")?.into())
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

/// An existing `.mkv` or `.mp4` file, as an absolute path, and its size.
pub fn local_media(path: &Path) -> Result<(PathBuf, u64), String> {
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let supported = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mkv") || e.eq_ignore_ascii_case("mp4"));
    if !supported {
        return Err("Choose an .mkv or .mp4 file".into());
    }
    let metadata = std::fs::metadata(&path).map_err(|_| "Cannot find that file".to_owned())?;
    if !metadata.is_file() {
        return Err("Cannot find a regular media file".into());
    }
    Ok((path, metadata.len()))
}

/// The engine must outlive the player, which owns the stream until it closes.
/// `limit` is the cache target in MiB.
pub fn open(
    input: &str,
    config: &Config,
    limit: u64,
) -> Result<(Source, Option<(Engine, Cache)>), String> {
    if !is_torrent(input) {
        let path = Path::new(input);
        if !path.is_file() {
            return Err("Cannot find the file. Was it moved or its drive disconnected?".into());
        }
        return Ok((Source::file(path).map_err(|e| e.to_string())?, None));
    }
    let error = |e: anyhow::Error| format!("{e:#}");
    let folder = config
        .cache
        .clone()
        .unwrap_or_else(torflix_torrent::default_folder);
    // Trims what earlier sessions left, including after a crash.
    let target = limit
        .checked_mul(1 << 20)
        .ok_or("The cache limit is too large")?;
    let cache = Cache::open(&folder, target).map_err(|e| e.to_string())?;
    let engine = Engine::new(&folder, None, None).map_err(error)?;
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

fn fail(message: impl std::fmt::Display, code: i32) -> ! {
    log::error!("{message}");
    log::logger().flush();
    std::process::exit(code);
}

fn main() {
    let args = args().unwrap_or_else(|error| {
        eprintln!("{error}\n{USAGE}");
        std::process::exit(2);
    });
    let paths = match &args.data {
        Some(root) => Paths::under(root),
        None => Paths::system().unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1)
        }),
    };
    if let Err(e) = paths.create() {
        eprintln!("Cannot create Torflix's folders: {e}");
        std::process::exit(1);
    }
    platform::log::init(&paths.logs);
    log::info!("Torflix {} starting", env!("CARGO_PKG_VERSION"));
    // Held until main returns. GPUI drops the run closure after startup, so
    // the lock must not move into it.
    let _instance = match instance::acquire(&paths.data) {
        Ok(instance) => instance,
        Err(instance::Error::AlreadyRunning) => fail(
            "Torflix is already running. Open it from the taskbar, dock or tray.",
            3,
        ),
        Err(e) => fail(e, 1),
    };
    let db = Db::open(&paths.database()).unwrap_or_else(|e| fail(format!("{e:#}"), 1));
    let store = Store::spawn(db);

    // Local files join the library. Torrents play without saved history.
    let mut transient = Vec::new();
    let mut play = None;
    for input in &args.inputs {
        let target = if is_torrent(input) {
            transient.push(input.clone());
            input.clone()
        } else {
            let (path, size) = match local_media(Path::new(input)) {
                Ok(found) => found,
                Err(e) => fail(format!("{e}: {}", platform::redact::Sensitive(input)), 2),
            };
            let saved = path.clone();
            store
                .run_blocking(move |r| r.add_local_file(&saved, size))
                .unwrap_or_else(|e| fail(format!("{e:#}"), 1));
            path.to_string_lossy().into_owned()
        };
        play.get_or_insert(target);
    }
    let start =
        Start::load(&store, args.profile.clone()).unwrap_or_else(|e| fail(format!("{e:#}"), 1));
    if args.play && start.active.is_none() {
        fail("--play needs a profile: add --profile NAME", 2);
    }
    let play = play.filter(|_| args.play);
    let mut config = args.config;
    config.cache.get_or_insert_with(|| paths.media_cache());
    let services = Services {
        store,
        credentials: Credentials::os(),
        paths,
        config,
        transient,
        samples: args.samples,
        artwork_delay: args.artwork_delay,
    };
    let (bench, background, want_tray) = (args.bench, args.background, args.tray);

    gpui_platform::application().run(move |cx: &mut App| {
        ui::home::bind_keys(cx);
        let (send, commands) = async_channel::unbounded();
        // A timed --play run has nothing to return to, so it skips the tray.
        let tray = if want_tray && play.is_none() {
            tray::install(send)
                .inspect_err(|e| log::warn!("Tray unavailable, closing quits: {e}"))
                .ok()
        } else {
            None
        };
        let has_tray = tray.is_some();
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
                let shell = cx.new(|cx| Shell::new(services, start, window, cx));
                let weak = shell.downgrade();
                // Closing hides to the tray if the viewer wants that. Otherwise
                // it quits, after libmpv has torn down its native window and
                // the last progress is saved.
                window.on_window_should_close(cx, move |window, cx| {
                    let hide = has_tray
                        && weak
                            .read_with(cx, |shell, _| shell.device.close_to_tray)
                            .unwrap_or(true);
                    if hide {
                        tray::hide(window, cx);
                    } else {
                        let _ = weak.update(cx, |shell, cx| shell.quit(cx));
                    }
                    false
                });
                shell.update(cx, |shell, cx| {
                    if let Some(input) = &play {
                        shell.play_input(input, window, cx);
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
