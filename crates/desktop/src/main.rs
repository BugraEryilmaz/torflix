// Release builds open no console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use torflix_core::WorkId;
use torflix_store::{Db, Imported, Store};
use torflix_torrent::Cancel;

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("Torflix supports Windows and macOS only.");

mod background;
mod downloads;
mod history;
mod matching;
mod platform;
mod recommend;
mod seasons;
mod sources;
mod subtitles;
mod sync;
#[cfg(all(test, windows))]
#[path = "../../torrent/src/test_start.rs"]
mod test_start;
mod torrents;
mod trailers;
mod ui;
mod updates;

use platform::credentials::Credentials;
use platform::paths::Paths;
use platform::startup::Startup;
use platform::{instance, tray};
use ui::bench::Of;
use ui::home::{Services, Shell, Start};

const USAGE: &str = "Usage: torflix-desktop [<video file|file.torrent|magnet:...>]... \
                     [--profile NAME] [--data-dir DIR] [--play] [--peer ADDR]... [--cache DIR] \
                     [--cache-limit MIB] [--samples N] [--artwork-delay MS] [--no-tray] \
                     [--background] [--hidden] [--bench-scroll SECONDS \
                     [--bench-of shelf|home|activity|activity-tab|pages|idle]] [--version] \
                     [--trailer-program]";

/// Where torrents are cached and which peers they use.
#[derive(Clone)]
pub struct Config {
    /// Peers named on the command line. When given, torrents talk only to
    /// them, without trackers, the DHT or web seeds.
    peers: Vec<SocketAddr>,
    /// Defaults to the media folder in the platform cache directory.
    cache: Option<PathBuf>,
    /// MiB. Overrides the device setting for this run.
    limit: Option<u64>,
}

impl Config {
    /// The torrent piece cache.
    pub fn folder(&self) -> PathBuf {
        self.cache
            .clone()
            .unwrap_or_else(torflix_torrent::default_folder)
    }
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
    /// Open no window until the tray icon is clicked: how Windows starts
    /// Torflix at sign-in.
    hidden: bool,
    bench: Option<f64>,
    bench_of: Of,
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
        hidden: false,
        bench: None,
        bench_of: Of::default(),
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
            "--version" => {
                println!("Torflix {}", updates::VERSION);
                std::process::exit(0);
            }
            // Whether an installed copy finds the program its trailers need.
            "--trailer-program" => match trailers::version() {
                Ok(version) => {
                    println!("yt-dlp {version}");
                    std::process::exit(0);
                }
                Err(e) => fail(e, 1),
            },
            "--background" => parsed.background = true,
            #[cfg(windows)]
            "--hidden" => (parsed.background, parsed.hidden) = (true, true),
            "--bench-scroll" => {
                let seconds: f64 = value(args.next(), "--bench-scroll takes seconds")?;
                if !(seconds.is_finite() && seconds > 0.) {
                    return Err("--bench-scroll takes a positive number of seconds".into());
                }
                parsed.bench = Some(seconds)
            }
            "--bench-of" => {
                parsed.bench_of = value(
                    args.next(),
                    "--bench-of takes shelf, home, activity, activity-tab, pages or idle",
                )?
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

/// An existing video file the player opens, as an absolute path, and its
/// size.
pub fn local_media(path: &Path) -> Result<(PathBuf, u64), Unusable> {
    let path = std::path::absolute(path).map_err(|_| Unusable::Missing)?;
    if !torflix_player::plays(&path.to_string_lossy()) {
        return Err(Unusable::NotVideo);
    }
    let metadata = std::fs::metadata(&path).map_err(Unusable::of)?;
    if !metadata.is_file() {
        return Err(Unusable::Folder);
    }
    std::fs::File::open(&path).map_err(Unusable::of)?;
    Ok((path, metadata.len()))
}

/// Why a file cannot join the library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    NotVideo,
    Missing,
    Folder,
    Denied,
    Unreadable,
}

impl Unusable {
    fn of(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Self::Missing,
            std::io::ErrorKind::PermissionDenied => Self::Denied,
            _ => Self::Unreadable,
        }
    }

    /// Said of one file after its name: "it is not a video".
    pub fn said(self, several: bool) -> &'static str {
        match (self, several) {
            (Self::NotVideo, false) => "it is not a video",
            (Self::NotVideo, true) => "they are not videos",
            (Self::Missing, false) => "it is not there any more",
            (Self::Missing, true) => "they are not there any more",
            (Self::Folder, false) => "it is a folder",
            (Self::Folder, true) => "they are folders",
            (Self::Denied, false) => "Torflix may not read it",
            (Self::Denied, true) => "Torflix may not read them",
            (Self::Unreadable, false) => "it could not be read",
            (Self::Unreadable, true) => "they could not be read",
        }
    }
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotVideo => torflix_player::NOT_VIDEO,
            Self::Missing => "Cannot find that file",
            Self::Folder => "That is a folder. Choose the video inside it",
            Self::Denied => "Torflix may not read that file. Check who can open it",
            Self::Unreadable => "That file could not be read",
        })
    }
}

/// Resolve a torrent or magnet named on the command line and add its largest
/// video to the library. Exits if that fails.
fn import(
    input: &str,
    config: &Config,
    device: &torflix_core::DeviceSettings,
    store: &Store,
) -> WorkId {
    log::info!("Resolving a torrent from the command line");
    let metainfo = torrents::resolve(input, config, device, &Cancel::new())
        .unwrap_or_else(|e| fail(format!("Cannot import the torrent: {e}"), 2));
    let file = torflix_core::policy::torrent::default_video(&metainfo.files)
        .expect("resolve checks for a video");
    let title = torrents::suggested_title(&metainfo, file);
    let torrent = torrents::chosen(&metainfo, file).expect("the file exists");
    match store.run_blocking(move |r| r.add_torrent(&torrent, &title, true)) {
        Ok(Imported::Added(work) | Imported::Existing(work)) => work.id,
        Err(e) => fail(format!("{e:#}"), 1),
    }
}

fn fail(message: impl std::fmt::Display, code: i32) -> ! {
    log::error!("{message}");
    log::logger().flush();
    std::process::exit(code);
}

/// End this launch in favour of the one that holds the data folder, which
/// shows its window unless this one was to stay in the background.
fn already_running(args: &Args, paths: &Paths) -> ! {
    if !args.background
        && let Err(e) = instance::show_running(&paths.data)
    {
        fail(
            format!(
                "Torflix is already running but could not be asked to show its window ({e}). \
                 Open it from the taskbar, dock or tray."
            ),
            3,
        );
    }
    if !args.inputs.is_empty() {
        fail(
            "Torflix is already running, so what the command line named was not opened.",
            3,
        );
    }
    log::info!("Torflix is already running");
    log::logger().flush();
    std::process::exit(0);
}

/// A packaged Mac app carries its own Vulkan driver, MoltenVK. Point the
/// Vulkan loader at it alone, so a copy from Homebrew is not loaded too.
#[cfg(target_os = "macos")]
fn use_bundled_vulkan_driver() {
    if std::env::var_os("VK_DRIVER_FILES").is_some() {
        return;
    }
    let Some(contents) = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.to_path_buf()))
    else {
        return;
    };
    let icd = contents.join("Resources/vulkan/icd.d/MoltenVK_icd.json");
    if icd.is_file() {
        // SAFETY: called first in main, before any other thread starts.
        unsafe { std::env::set_var("VK_DRIVER_FILES", icd) };
    }
}

fn main() {
    let launched = Instant::now();
    #[cfg(target_os = "macos")]
    use_bundled_vulkan_driver();
    let args = args().unwrap_or_else(|error| {
        eprintln!("{error}\n{USAGE}");
        std::process::exit(2);
    });
    // Absolute, so the update helper finds it from its own folder.
    let data_root = (args.data.as_deref())
        .map(|root| std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf()));
    let paths = match &data_root {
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
    let mut instance = match instance::acquire(&paths.data) {
        Ok(instance) => instance,
        Err(instance::Error::AlreadyRunning) => already_running(&args, &paths),
        Err(e) => fail(e, 1),
    };
    // A new version counts its starts until it is confirmed below, and is
    // rolled back if it keeps failing.
    let relaunch = updates::relaunch_args(data_root.as_deref());
    let on_trial = updates::startup(&paths, &relaunch, args.hidden);
    let db = Db::open(&paths.database()).unwrap_or_else(|e| {
        log::error!("{e:#}");
        updates::recover_after_failure(&paths, &relaunch);
        fail(format!("{e:#}"), 1)
    });
    let store = Store::spawn(db);

    let mut config = args.config;
    config.cache.get_or_insert_with(|| paths.media_cache());
    let device = store
        .run_blocking(|r| r.device_settings())
        .unwrap_or_else(|e| fail(format!("{e:#}"), 1));

    // Files and torrents named on the command line join the library.
    let mut play: Option<WorkId> = None;
    for input in &args.inputs {
        let work = if is_torrent(input) {
            import(input, &config, &device, &store)
        } else {
            let (path, size) = match local_media(Path::new(input)) {
                Ok(found) => found,
                Err(e) => fail(format!("{e}: {}", platform::redact::Sensitive(input)), 2),
            };
            store
                .run_blocking(move |r| r.add_local_file(&path, size))
                .unwrap_or_else(|e| fail(format!("{e:#}"), 1))
                .id
        };
        play.get_or_insert(work);
    }
    // Home is read, and the credential store reached, while the graphics
    // start: none waits for the other.
    let start = Start::load(&store, args.profile.clone());
    std::thread::spawn(platform::credentials::reach);
    let play = play.filter(|_| args.play);
    // Following and preparation run while the app does, but not in timed
    // probe runs, which measure playback or drawing alone.
    let timed = play.is_some() || (args.bench.is_some() && args.bench_of != Of::Idle);
    let http = torflix_providers::Http::new(None)
        .unwrap_or_else(|e| fail(format!("Cannot start the HTTP client: {e:#}"), 1));
    let http = std::sync::Arc::new(http);
    let (send, commands) = async_channel::unbounded();
    let second_launch = send.clone();
    instance.on_show(move || second_launch.try_send(tray::Command::Show).is_ok());
    gpui_platform::application().run(move |cx: &mut App| {
        let start = start.wait().unwrap_or_else(|e| fail(format!("{e:#}"), 1));
        if args.play && start.active.is_none() {
            fail("--play needs a profile: add --profile NAME", 2);
        }
        let credentials = Credentials::os();
        let (background, live) = if !timed {
            let live =
                std::sync::Arc::new(background::Live::new(http.clone(), &credentials, &device));
            let background = background::Background::start(background::Setup {
                store: store.clone(),
                providers: live.clone(),
                notifier: std::sync::Arc::new(platform::notify::Os),
                http: http.clone(),
                config: config.clone(),
                device: device.clone(),
                profile: start.active.as_ref().map(|a| a.profile.id),
                battery: platform::power::on_battery,
                fullscreen: platform::fullscreen::running,
            });
            (Some(background), Some(live))
        } else {
            (None, None)
        };
        // Watch sync runs only for profiles the viewer linked, and not in timed
        // probe runs.
        let syncer = live.clone().map(|live| {
            let look_up = Box::new(move |kind, id| live.title(kind, id));
            sync::Syncer::start(store.clone(), look_up)
        });
        // Timed probe runs measure playback alone.
        let updater = if !timed {
            updates::Updater::start(&paths, device.updates, relaunch)
        } else {
            Err("Not checked in timed runs".into())
        };
        let data_dir = paths.data.clone();
        // Windows starts Torflix without options, so a run with a data folder
        // of its own has nothing to register.
        let startup = match data_root {
            Some(_) => None,
            None => Startup::installed(),
        };
        if let Some(startup) = &startup {
            startup.follow();
        }
        let services = Services {
            syncer,
            updater,
            startup,
            store,
            credentials,
            paths,
            config,
            http,
            samples: args.samples,
            artwork_delay: args.artwork_delay,
            background,
            live,
        };
        let (bench, background, hidden, want_tray) =
            (args.bench, args.background, args.hidden, args.tray);
        let of = args.bench_of;

        let has_background = services.background.is_some();
        ui::home::bind_keys(cx);
        // A scrolling measurement moves the shelves itself.
        let moves = bench.is_some() && !matches!(of, Of::Pages | Of::Idle);
        cx.set_reduce_motion(moves || platform::motion::reduced());
        // A timed --play run has nothing to return to, so it skips the tray.
        let tray = if want_tray && play.is_none() {
            let paused = has_background.then_some(device.background_paused);
            tray::install(send, paused)
                .inspect_err(|e| log::warn!("Tray unavailable, closing quits: {e}"))
                .ok()
                .map(std::rc::Rc::new)
        } else {
            None
        };
        let has_tray = tray.is_some();
        let shell_tray = tray.clone();
        let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(ui::home::MIN_WINDOW),
                focus: !background,
                // Without the tray nothing on screen could open it.
                show: !(hidden && has_tray),
                // GPUI draws above libmpv's child window on Windows (see
                // vendor/README.md), so the window stays transparent wherever
                // the player leaves the video uncovered.
                #[cfg(windows)]
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title("Torflix");
                // The first frame was presented by the time the second is
                // drawn.
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |_, _| {
                        log::info!("First frame after {} ms", launched.elapsed().as_millis());
                        // The database opened too: this version works.
                        if on_trial {
                            updates::confirm(&data_dir);
                        }
                    })
                });
                let shell = cx.new(|cx| {
                    let mut shell = Shell::new(services, start, window, cx);
                    shell.tray = shell_tray;
                    shell.listen_media(window, cx);
                    shell.follow_reduced_motion(window, cx);
                    shell
                });
                let weak = shell.downgrade();
                // Closing hides to the tray if the viewer wants that. Otherwise
                // it quits, hidden too, after libmpv has torn down its native
                // window and the last progress is saved.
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
                    if let Some(work) = play {
                        shell.play_work(work, window, cx);
                    }
                    if let Some(seconds) = bench {
                        // The first render requests the next frame.
                        shell.bench(of, seconds, window, cx);
                    }
                });
                shell
            },
        );
        cx.spawn(async move |cx| {
            let window = window.await?;
            // Keep the icon alive.
            let _tray = tray;
            while let Ok(command) = commands.recv().await {
                if matches!(command, tray::Command::Show) {
                    // Its window is gone for good.
                    if window.read_with(cx, |shell, _| shell.quitting)? {
                        continue;
                    }
                    tray::show(window.into(), cx)?;
                }
                window.update(cx, |shell, window, cx| match command {
                    tray::Command::Show => shell.restore_focus(window, cx),
                    tray::Command::TogglePause => {
                        let paused = !shell.device.background_paused;
                        shell.change_device(|d| d.background_paused = paused, window, cx);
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
