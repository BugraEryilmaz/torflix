mod ffi;
mod framing;
mod stream;

use std::fs::File;
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ffi::{Mpv, Update};
pub use framing::{Action, Edge, Framing};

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
    pub timing: String,
    pub position: String,
    pub paused: bool,
    pub framing: Framing,
    pub notice: String,
}

fn sample(mpv: &Mpv, framing: Framing, notice: &str) -> Snapshot {
    let get = |key| mpv.get(key);
    let number = |key, precision| {
        let value = get(key);
        value
            .parse::<f64>()
            .map(|v| format!("{v:.precision$}"))
            .unwrap_or(value)
    };
    Snapshot {
        source: format!(
            "{} × {}   {}   {} fps   {} / {}",
            get("width"),
            get("height"),
            get("video-format"),
            number("container-fps", 3),
            get("video-params/primaries"),
            get("video-params/gamma")
        ),
        renderer: format!(
            "{}   {}   {} / {}",
            get("hwdec-current"),
            get("current-vo"),
            get("video-target-params/primaries"),
            get("video-target-params/gamma")
        ),
        timing: format!(
            "A/V {} s    Drops {} VO  ·  {} decoder",
            get("avsync"),
            get("frame-drop-count"),
            get("decoder-frame-drop-count")
        ),
        position: format!("{} / {} s", number("time-pos", 1), number("duration", 1)),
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
    path: &Path,
    actions: Receiver<Action>,
    mut emit: impl FnMut(Snapshot),
) -> Result<(), String> {
    let format = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mkv") => "matroska",
        Some("mp4") => "mov",
        _ => return Err("Choose a local .mkv or .mp4 file".into()),
    };
    if !path.is_file() {
        return Err("Cannot find a regular media file".into());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mpv = Mpv::new(
        file,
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
            ("title", "Torflix • Playback"),
            ("autofit", "55%x55%"),
            ("geometry", "+90%+50%"),
            ("auto-window-resize", "no"),
            ("vo", "gpu-next"),
            ("target-colorspace-hint", "auto"),
            #[cfg(windows)]
            ("gpu-context", "d3d11"),
            #[cfg(windows)]
            ("hwdec", "d3d11va"),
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
    loop {
        let action = match mpv.poll()? {
            Update::Close | Update::Finished => break,
            Update::Input(key) => shortcut(&key),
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
            emit(sample(&mpv, framing, &notice));
            deadline = Instant::now() + Duration::from_millis(500);
        }
    }
    Ok(())
}
