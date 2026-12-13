#[cfg(windows)]
mod dxgi;
mod ffi;
mod framing;
mod stream;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ffi::{Mpv, Update};
pub use framing::{Action, Edge, Framing};
use stream::Input;
pub use stream::{ReadSeek, Source};
pub use torflix_core::policy::tracks::{Track, TrackKind};
pub use torflix_core::policy::watch::End;

/// How a session starts, from the profile's and device's settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Seconds into the file.
    pub start: f64,
    /// Percent.
    pub volume: u8,
    pub fill: bool,
    /// Percent of the picture height.
    pub subtitle_lift: u8,
    /// Preferred spoken language tags, best first. Empty keeps the default.
    pub audio_languages: Vec<String>,
    pub hardware_decoding: bool,
    /// Subtitle files loaded beside the video. A `name.lang.ext` file name
    /// gives the track its language.
    pub subtitle_files: Vec<PathBuf>,
    /// Read ahead into memory, for sources whose reads can wait on the
    /// network. It smooths short stalls and keeps the next pieces requested.
    pub read_ahead: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            start: 0.,
            volume: 100,
            fill: false,
            subtitle_lift: 0,
            audio_languages: Vec::new(),
            hardware_decoding: true,
            subtitle_files: Vec::new(),
            read_ahead: false,
        }
    }
}

/// Playback keys, in GPUI's key names. The video surface takes no input,
/// so these reach the player only through the host window.
const KEYS: &[(&str, Action)] = &[
    ("space", Action::Pause),
    ("left", Action::Seek(-10)),
    ("right", Action::Seek(10)),
    ("f", Action::Fullscreen),
    ("escape", Action::Windowed),
    ("1", Action::Fit),
    ("2", Action::Fill),
    ("b", Action::Bars),
    ("r", Action::Reset),
    ("=", Action::Zoom(1)),
    ("-", Action::Zoom(-1)),
    ("a", Action::Pan(-1, 0)),
    ("d", Action::Pan(1, 0)),
    ("w", Action::Pan(0, -1)),
    ("s", Action::Pan(0, 1)),
    ("up", Action::Subtitle(5)),
    ("down", Action::Subtitle(-5)),
    ("q", Action::Quit),
];

pub fn shortcut(key: &str) -> Option<Action> {
    KEYS.iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, a)| *a)
}

#[derive(Default, Clone)]
pub struct Snapshot {
    /// Seconds since the session began, when the player took this sample.
    pub clock: f64,
    pub source: String,
    pub renderer: String,
    pub mapping: &'static str,
    pub display: String,
    pub timing: String,
    pub position: String,
    /// Seconds played and total, once the demuxer knows them.
    pub time: Option<f64>,
    pub duration: Option<f64>,
    pub transfer: String,
    pub paused: bool,
    pub framing: Framing,
    pub notice: String,
    /// Audio and subtitle tracks, once the file is open.
    pub tracks: Vec<Track>,
}

fn mapping(source: &str, target: &str) -> &'static str {
    let hdr = |trc: &str| matches!(trc, "pq" | "hlg");
    let sdr = |trc: &str| matches!(trc, "srgb" | "bt.1886" | "gamma2.2" | "gamma2.4");
    match (source, target) {
        (s, t) if hdr(s) && hdr(t) => "HDR source → HDR target",
        (s, t) if hdr(s) && sdr(t) => "HDR source → SDR tone mapping",
        (s, t) if sdr(s) && hdr(t) => "SDR source → HDR target",
        (s, t) if sdr(s) && sdr(t) => "SDR source → SDR target",
        _ => "Color mapping unknown",
    }
}

fn tracks(mpv: &Mpv) -> Vec<Track> {
    let count = mpv.get("track-list/count").parse::<usize>().unwrap_or(0);
    (0..count)
        .filter_map(|i| {
            let get = |field: &str| mpv.get(&format!("track-list/{i}/{field}"));
            let text = |field: &str| Some(get(field)).filter(|v| v != "—" && !v.is_empty());
            let kind = match get("type").as_str() {
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Subtitle,
                _ => return None,
            };
            Some(Track {
                id: get("id").parse().ok()?,
                kind,
                // libmpv leaves files added through sub-files untagged.
                language: text("lang").or_else(|| file_language(&text("external-filename")?)),
                title: text("title"),
                forced: get("forced") == "yes",
                default: get("default") == "yes",
                selected: get("selected") == "yes",
            })
        })
        .collect()
}

/// The `lang` of a `name.lang.ext` subtitle file.
fn file_language(path: &str) -> Option<String> {
    let stem = Path::new(path).file_stem()?;
    let lang = Path::new(stem).extension()?.to_str()?;
    ((2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| lang.to_ascii_lowercase())
}

fn sample(
    mpv: &Mpv,
    clock: f64,
    framing: Framing,
    notice: &str,
    transfer: String,
    starving: bool,
) -> Snapshot {
    let get = |key| mpv.get(key);
    let number = |key, precision| {
        let value = get(key);
        value
            .parse::<f64>()
            .map(|v| format!("{v:.precision$}"))
            .unwrap_or(value)
    };
    let source = get("video-params/gamma");
    let target = get("video-target-params/gamma");
    Snapshot {
        clock,
        source: format!(
            "{} × {}   {}   {} fps   {} / {}",
            get("width"),
            get("height"),
            get("video-format"),
            number("container-fps", 3),
            get("video-params/primaries"),
            source
        ),
        renderer: format!(
            "{}   {}   {} / {}",
            get("hwdec-current"),
            get("current-vo"),
            get("video-target-params/primaries"),
            target
        ),
        mapping: mapping(&source, &target),
        #[cfg(windows)]
        display: dxgi::display(&get("display-names"))
            .unwrap_or_else(|| "DXGI output unknown".into()),
        #[cfg(not(windows))]
        display: String::new(), // AppKit must be sampled on the main thread.
        timing: format!(
            "A/V {} s    Drops {} VO  ·  {} decoder  ·  {}",
            get("avsync"),
            get("frame-drop-count"),
            get("decoder-frame-drop-count"),
            get("current-ao")
        ),
        position: format!("{} / {} s", number("time-pos", 1), number("duration", 1)),
        time: get("time-pos").parse().ok(),
        duration: get("duration").parse().ok(),
        transfer: {
            let mut line = transfer;
            if let Ok(ahead) = get("demuxer-cache-duration").parse::<f64>() {
                line += &format!("   ·   {ahead:.1} s buffered");
            }
            if starving {
                line += "   ·   Buffering";
            }
            line
        },
        paused: get("pause") == "yes",
        framing,
        notice: notice.into(),
        tracks: tracks(mpv),
    }
}

fn control(mpv: &Mpv, framing: &mut Framing, action: Action) -> Result<(), String> {
    match action {
        Action::Pause => mpv.command(&["cycle", "pause"]),
        Action::Seek(s) => mpv.command(&["seek", &s.to_string(), "relative+exact"]),
        Action::Audio(id) => mpv.command(&["set", "aid", &id.to_string()]),
        Action::Subtitles(0) => mpv.command(&["set", "sid", "no"]),
        Action::Subtitles(id) => mpv.command(&["set", "sid", &id.to_string()]),
        // The host window owns fullscreen. The video follows its element.
        Action::Fullscreen | Action::Windowed => Ok(()),
        Action::Quit => unreachable!(),
        _ => {
            let dimension = |key| mpv.get(key).parse::<u32>().map_err(|_| "Waiting for video");
            let (width, height) = (dimension("width")?, dimension("height")?);
            let mut next = *framing;
            next.adjust(action, width, height)?;
            let [x, y] = next.pan;
            for (name, value) in [
                ("video-crop", next.crop(width, height)),
                ("panscan", (next.fill as u8).to_string()),
                ("video-zoom", (next.zoom as f32 / 10.).to_string()),
                ("video-pan-x", (x as f32 / 20.).to_string()),
                ("video-pan-y", (y as f32 / 20.).to_string()),
                ("sub-pos", (100 - next.subtitle_lift).to_string()),
            ] {
                mpv.command(&["set", name, &value])
                    .map_err(|e| format!("{name} {e}"))?;
            }
            *framing = next;
            let status = format!(
                "{}   {:.2}×   •   Crop {}   •   Subtitle lift {}%",
                if next.fill { "Fill" } else { "Fit" },
                next.scale(),
                if next.edges == [0; 4] {
                    "off".into()
                } else {
                    next.crop(width, height)
                },
                next.subtitle_lift,
            );
            mpv.command(&["show-text", &status, "800"])
        }
    }
}

/// Run on a worker while GPUI services the native event loop on the main thread.
/// libmpv presents into `host`, a native view inside the app window: an HWND
/// on Windows, an `NSView` on macOS. Playback begins `start` seconds in.
///
/// # Safety
///
/// `host` must be a live HWND or `NSView` pointer that stays valid until this
/// returns. libmpv uses it as such, and the patched macOS build dereferences it.
pub unsafe fn play(
    source: Source,
    options: &Options,
    host: i64,
    actions: Receiver<Action>,
    mut emit: impl FnMut(Snapshot),
) -> Result<End, String> {
    let format = match Path::new(&source.name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mkv") => "matroska",
        Some("mp4") => "mov",
        _ => return Err("Choose an .mkv or .mp4 file".into()),
    };
    let status = source.status;
    let host = host.to_string();
    // Diagnostics only: the swapchain mode and colorspace mpv chose.
    let log = std::env::var("TORFLIX_MPV_LOG").unwrap_or_default();
    let volume = options.volume.min(100).to_string();
    let sub_pos = (100 - options.subtitle_lift.min(90)).to_string();
    let alang = options.audio_languages.join(",");
    let cache = if options.read_ahead { "yes" } else { "auto" };
    let hwdec = |native| {
        if options.hardware_decoding {
            native
        } else {
            "no"
        }
    };
    let mpv = Mpv::new(
        Input {
            size: source.size,
            reader: source.reader,
            interrupt: source.interrupt,
        },
        &[
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("osc", "no"),
            ("access-references", "no"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
            ("input-default-bindings", "no"),
            // The app window keeps keyboard focus and handles the mouse.
            ("input-vo-keyboard", "no"),
            ("input-cursor", "no"),
            ("cursor-autohide", "no"),
            ("drag-and-drop", "no"),
            ("demuxer", "lavf"),
            ("demuxer-lavf-format", format),
            ("cache-on-disk", "no"),
            ("cache", cache),
            // Bounded RAM for the read-ahead cache. The torrent engine keeps
            // its own window of verified pieces on disk.
            ("demuxer-max-bytes", "64MiB"),
            ("demuxer-max-back-bytes", "16MiB"),
            ("volume", &volume),
            ("panscan", if options.fill { "1" } else { "0" }),
            ("sub-pos", &sub_pos),
            ("alang", &alang),
            ("sid", "no"),
            ("wid", &host),
            ("log-file", &log),
            ("vo", "gpu-next"),
            #[cfg(windows)]
            ("target-colorspace-hint", "auto"),
            #[cfg(windows)]
            ("gpu-context", "d3d11"),
            #[cfg(windows)]
            ("hwdec", hwdec("d3d11va")),
            // macvk doesn't report a target transfer to gpu-next. Ask the
            // swapchain to follow each source so SDR stays SDR.
            #[cfg(target_os = "macos")]
            ("target-colorspace-hint", "yes"),
            #[cfg(target_os = "macos")]
            ("target-colorspace-hint-mode", "source"),
            #[cfg(target_os = "macos")]
            ("gpu-context", "macvk"),
            // An unpatched libmpv opens its own window, which must not take
            // focus from the app.
            #[cfg(target_os = "macos")]
            ("focus-on", "never"),
            #[cfg(target_os = "macos")]
            ("hwdec", hwdec("videotoolbox")),
        ],
    )?;
    mpv.command(&["set", "start", &format!("{:.3}", options.start.max(0.))])?;
    for file in &options.subtitle_files {
        mpv.command(&[
            "change-list",
            "sub-files",
            "append",
            &file.to_string_lossy(),
        ])?;
    }
    mpv.command(&["loadfile", stream::URI])?;

    let began = Instant::now();
    let mut framing = Framing {
        fill: options.fill,
        subtitle_lift: options.subtitle_lift.min(90) as i32,
        ..Framing::default()
    };
    let mut notice = String::new();
    let mut deadline = Instant::now();
    let mut last = Snapshot::default();
    loop {
        let action = match mpv.poll()? {
            Update::Close => return Ok(End::Stopped),
            Update::Finished => {
                // The last sample can be half a second short of the end.
                if let Some(end) = last.duration {
                    last.time = Some(end);
                    last.clock = began.elapsed().as_secs_f64();
                    emit(last);
                }
                return Ok(End::Natural);
            }
            _ => match actions.try_recv() {
                Ok(action) => Some(action),
                Err(TryRecvError::Disconnected) => return Ok(End::Stopped),
                Err(TryRecvError::Empty) => None,
            },
        };
        if let Some(action) = action {
            if action == Action::Quit {
                return Ok(End::Stopped);
            }
            notice = control(&mpv, &mut framing, action)
                .err()
                .unwrap_or_default();
            deadline = Instant::now();
        }
        if Instant::now() >= deadline {
            // Opening, seeking or buffering: playback waits for data.
            let starving = mpv.get("paused-for-cache") == "yes"
                || (mpv.get("core-idle") == "yes" && mpv.get("pause") != "yes")
                || mpv.get("time-pos").parse::<f64>().is_err();
            let transfer = status(starving);
            last = sample(
                &mpv,
                began.elapsed().as_secs_f64(),
                framing,
                &notice,
                transfer,
                starving,
            );
            emit(last.clone());
            deadline = Instant::now() + Duration::from_millis(500);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_file_names_give_the_language() {
        assert_eq!(
            file_language(r"C:\cache\.torflix-sidecars\2-Film 1968.en.srt").as_deref(),
            Some("en")
        );
        assert_eq!(file_language("/c/3-Film.fre.ass").as_deref(), Some("fre"));
        assert_eq!(file_language("/c/4-Film.srt"), None);
        assert_eq!(file_language("/c/5-Film.forced.srt"), None);
    }

    #[test]
    fn renderer_target_does_not_establish_display_output() {
        assert_eq!(mapping("pq", "gamma2.2"), "HDR source → SDR tone mapping");
        assert_eq!(mapping("pq", "pq"), "HDR source → HDR target");
        assert_eq!(mapping("bt.1886", "pq"), "SDR source → HDR target");
        assert_eq!(mapping("bt.1886", "bt.1886"), "SDR source → SDR target");
        assert_eq!(mapping("pq", "—"), "Color mapping unknown");
    }
}
