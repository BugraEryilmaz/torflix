#[cfg(windows)]
mod dxgi;
mod ffi;
mod framing;
mod stream;

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ffi::{Mpv, Update};
pub use framing::{Action, Edge, Framing};
use stream::Input;
pub use stream::{ReadSeek, Source};

pub const VIDEO_TITLE: &str = "Torflix • Playback";

const KEYS: &[(&str, Action)] = &[
    ("SPACE", Action::Pause),
    ("LEFT", Action::Seek(-10)),
    ("RIGHT", Action::Seek(10)),
    ("f", Action::Fullscreen),
    ("ESC", Action::Windowed),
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
    ("UP", Action::Subtitle(5)),
    ("DOWN", Action::Subtitle(-5)),
    ("q", Action::Quit),
    ("CLOSE_WIN", Action::Quit),
];

pub fn shortcut(key: &str) -> Option<Action> {
    // GPUI spells out the key that mpv calls ESC.
    let key = if key == "escape" { "ESC" } else { key };
    KEYS.iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, a)| *a)
}

#[derive(Default, Clone)]
pub struct Snapshot {
    pub source: String,
    pub renderer: String,
    pub mapping: &'static str,
    pub display: String,
    pub timing: String,
    pub position: String,
    pub transfer: String,
    pub paused: bool,
    pub framing: Framing,
    pub notice: String,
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

fn sample(mpv: &Mpv, framing: Framing, notice: &str, transfer: String) -> Snapshot {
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
        transfer: if get("paused-for-cache") == "yes" {
            format!("{transfer}   ·   Buffering")
        } else {
            transfer
        },
        paused: get("pause") == "yes",
        framing,
        notice: notice.into(),
    }
}

fn control(mpv: &Mpv, framing: &mut Framing, action: Action) -> Result<(), String> {
    match action {
        Action::Pause => mpv.command(&["cycle", "pause"]),
        Action::Seek(s) => mpv.command(&["seek", &s.to_string(), "relative+exact"]),
        Action::Fullscreen => mpv.command(&["cycle", "fullscreen"]),
        Action::Windowed => mpv.command(&["set", "fullscreen", "no"]),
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
pub fn play(
    source: Source,
    actions: Receiver<Action>,
    mut emit: impl FnMut(Snapshot),
) -> Result<(), String> {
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
            ("input-vo-keyboard", "yes"),
            ("drag-and-drop", "no"),
            ("demuxer", "lavf"),
            ("demuxer-lavf-format", format),
            ("cache-on-disk", "no"),
            ("title", VIDEO_TITLE),
            ("autofit", "55%x55%"),
            ("geometry", "+90%+50%"),
            ("auto-window-resize", "no"),
            ("vo", "gpu-next"),
            #[cfg(windows)]
            ("target-colorspace-hint", "auto"),
            #[cfg(windows)]
            ("gpu-context", "d3d11"),
            #[cfg(windows)]
            ("hwdec", "d3d11va"),
            // macvk doesn't report a target transfer to gpu-next. Ask the
            // swapchain to follow each source so SDR stays SDR.
            #[cfg(target_os = "macos")]
            ("target-colorspace-hint", "yes"),
            #[cfg(target_os = "macos")]
            ("target-colorspace-hint-mode", "source"),
            #[cfg(target_os = "macos")]
            ("gpu-context", "macvk"),
            #[cfg(target_os = "macos")]
            ("hwdec", "videotoolbox"),
        ],
    )?;
    let bindings: String = KEYS
        .iter()
        .map(|(key, _)| format!("{key} script-message {key}\n"))
        .collect();
    mpv.command(&["define-section", "torflix", &bindings, "force"])?;
    mpv.command(&["enable-section", "torflix", "exclusive"])?;
    mpv.command(&["loadfile", stream::URI])?;

    let mut framing = Framing::default();
    let mut notice = String::new();
    let mut deadline = Instant::now();
    #[cfg(target_os = "macos")]
    let mut placed = false;
    loop {
        let action = match mpv.poll()? {
            Update::Close | Update::Finished => break,
            Update::Input(key) => shortcut(&key),
            // mpv 0.41 on macOS reapplies a positioned geometry on every
            // reconfigure, resizing the window whenever crop changes aspect.
            // Clear it once the VO has created the window so later
            // reconfigures follow auto-window-resize=no.
            #[cfg(target_os = "macos")]
            Update::VideoReconfig if !placed && mpv.get("vo-configured") == "yes" => {
                placed = true;
                notice = mpv
                    .command(&["set", "geometry", ""])
                    .err()
                    .unwrap_or_default();
                None
            }
            _ => match actions.try_recv() {
                Ok(action) => Some(action),
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => None,
            },
        };
        if let Some(action) = action {
            if action == Action::Quit {
                break;
            }
            notice = control(&mpv, &mut framing, action)
                .err()
                .unwrap_or_default();
            deadline = Instant::now();
        }
        if Instant::now() >= deadline {
            emit(sample(&mpv, framing, &notice, status()));
            deadline = Instant::now() + Duration::from_millis(500);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_target_does_not_establish_display_output() {
        assert_eq!(mapping("pq", "gamma2.2"), "HDR source → SDR tone mapping");
        assert_eq!(mapping("pq", "pq"), "HDR source → HDR target");
        assert_eq!(mapping("bt.1886", "pq"), "SDR source → HDR target");
        assert_eq!(mapping("bt.1886", "bt.1886"), "SDR source → SDR target");
        assert_eq!(mapping("pq", "—"), "Color mapping unknown");
    }
}
