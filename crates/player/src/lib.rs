mod bars;
#[cfg(all(test, windows))]
mod colours;
#[cfg(windows)]
mod dxgi;
mod ffi;
mod framing;
mod pictures;
mod shaders;
mod stream;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

pub use bars::{Bars, find_bars};
use ffi::{END_EOF, Mpv, Update};
pub use framing::{Action, Edge, Framing, SHAPES, shape_name};
pub use pictures::{NoPicture, Picture, Pictures};
use shaders::Shaders;
use stream::{Input, ReadFailure};
pub use stream::{Media, Progress, ReadSeek, Source, Web};
use torflix_core::policy::switch::{self, Compat, Handoff};
pub use torflix_core::policy::tracks::{Track, TrackKind};
pub use torflix_core::policy::watch::End;

/// Why a file in Dolby Vision only is not shown: its frames came without the
/// metadata that its colours need, or with metadata that cannot be read.
pub const COLOURS_LOST: &str = "The release is in Dolby Vision only, and the data that its \
                                colours need is missing or damaged";

/// What is said when addresses stop bringing anything.
pub const WEB_SILENT: &str = "nothing more arrived";

/// How a session starts, from the profile's and device's settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Seconds into the file.
    pub start: f64,
    /// Percent.
    pub volume: u8,
    pub muted: bool,
    pub fill: bool,
    /// Percent of the picture height.
    pub subtitle_lift: u8,
    /// Subtitle size, percent of libmpv's default.
    pub subtitle_size: u8,
    /// Preferred spoken language tags, best first. Empty keeps the default.
    pub audio_languages: Vec<String>,
    pub hardware_decoding: bool,
    /// Subtitle files loaded beside the video. A `name.lang.ext` file name
    /// gives the track its language.
    pub subtitle_files: Vec<PathBuf>,
    /// Read ahead into memory, for sources whose reads can wait on the
    /// network. It smooths short stalls and keeps the next pieces requested.
    pub read_ahead: bool,
    /// A folder to keep compiled shaders in, so that the next film opens
    /// sooner.
    pub shaders: Option<PathBuf>,
    /// No video or audio output, for tests. The host surface is ignored.
    pub headless: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            start: 0.,
            volume: 100,
            muted: false,
            fill: false,
            subtitle_lift: 0,
            subtitle_size: 100,
            audio_languages: Vec::new(),
            hardware_decoding: true,
            subtitle_files: Vec::new(),
            read_ahead: false,
            shaders: None,
            headless: false,
        }
    }
}

/// A request to continue the same work from another encode.
pub struct Switch {
    pub source: Source,
    /// Reopens the source playing now, for rollback. The old stream is
    /// closed by the time it runs.
    pub rollback: Box<dyn FnOnce() -> Result<Source, String> + Send>,
    /// Resume at the confirmed position. False starts the new file from the
    /// beginning (a confirmed different cut).
    pub same_time: bool,
    /// Skip the runtime check: the viewer confirmed a different cut.
    pub allow_different_cut: bool,
    pub label: String,
    /// Give up and roll back after this long without the new file's first
    /// frame.
    pub timeout: Duration,
}

/// A subtitle file to show beside the video, from a download, a provider or
/// the viewer's own disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddSubtitle {
    pub path: PathBuf,
    /// The track's name in menus.
    pub title: Option<String>,
    /// A language tag such as `en`.
    pub language: Option<String>,
    /// Show it at once. Otherwise it is only listed.
    pub select: bool,
}

impl AddSubtitle {
    /// A subtitle file listed under its own name, as the files handed over
    /// at the start are. Its language comes from a `name.lang.ext` name.
    pub fn listed(path: PathBuf) -> Self {
        Self {
            title: path.file_name().map(|n| n.to_string_lossy().into_owned()),
            language: file_language(&path.to_string_lossy()),
            path,
            select: false,
        }
    }
}

/// What the host can ask of a running session besides controls.
pub enum Request {
    Switch(Switch),
    AddSubtitle(AddSubtitle),
}

impl From<Switch> for Request {
    fn from(switch: Switch) -> Self {
        Self::Switch(switch)
    }
}

impl From<AddSubtitle> for Request {
    fn from(add: AddSubtitle) -> Self {
        Self::AddSubtitle(add)
    }
}

/// Where the latest switch stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SwitchStatus {
    #[default]
    Idle,
    Switching {
        label: String,
    },
    /// The new file plays. `from` is the confirmed time before the switch
    /// and `to` the first confirmed time of the new file.
    Switched {
        label: String,
        from: f64,
        to: f64,
        seconds: f64,
    },
    /// The new file failed or was another cut. The original plays again at
    /// the saved position.
    RolledBack {
        label: String,
        reason: String,
    },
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
    ("up", Action::Volume(5)),
    ("down", Action::Volume(-5)),
    ("m", Action::Mute),
    ("z", Action::SubtitleDelay(-100)),
    ("x", Action::SubtitleDelay(100)),
    ("q", Action::Quit),
];

/// A playback time as the viewer reads it: `m:ss` under an hour,
/// `h:mm:ss` from an hour.
pub fn clock(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0. {
        seconds.floor() as u64
    } else {
        0
    };
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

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
    /// How far what is read ahead reaches: up to here it plays at once.
    pub buffered: Option<f64>,
    /// It reads no further ahead for now: its buffer is full, or holds the
    /// rest of the file.
    pub buffer_full: bool,
    pub transfer: String,
    /// What the viewer waits on, in plain words: see [`Progress::summary`].
    pub summary: String,
    /// Playback waits for data: opening, after a seek, or buffering.
    pub starving: bool,
    pub paused: bool,
    pub framing: Framing,
    pub notice: String,
    /// Audio and subtitle tracks, once the file is open.
    pub tracks: Vec<Track>,
    pub switch: SwitchStatus,
    /// 0 for the first file, one more for each file loaded since. A change
    /// means the position belongs to another load.
    pub generation: u64,
    /// Video size in pixels, once known.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The shape of the picture as it is cut now, width to height.
    pub shape: Option<f64>,
    /// The subtitle delay in milliseconds. Positive shows them later.
    pub subtitle_delay_ms: i64,
    /// The file is loaded and its subtitle files were tried.
    pub loaded: bool,
    /// The file's first frame is on the screen (or its first sound out, for
    /// a file without a picture): it plays, or stands paused there.
    pub presented: bool,
    /// How loud it plays, in percent, once the player says.
    pub volume: Option<u8>,
    pub muted: bool,
    /// Where the file's own chapters say the end credits start, in seconds.
    pub credits: Option<f64>,
    /// Where they say the intro starts and ends.
    pub intro: Option<(f64, f64)>,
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

/// Whether only Dolby Vision's metadata gives this track's picture its
/// colours: it has no ordinary HDR or SDR version to fall back on.
fn dolby_vision_only(mpv: &Mpv, track: &str) -> bool {
    mpv.get(&format!("{track}/dolby-vision-profile")) == "5"
}

/// Whether such a picture has that metadata, for the frame decoded last,
/// which is a little ahead of the one shown. None before the first. FFmpeg
/// goes on with the last metadata for a frame that has none of its own.
fn has_its_colours(mpv: &Mpv) -> Option<bool> {
    let matrix = mpv.get("video-dec-params/colormatrix");
    (matrix != "—").then(|| matrix == "dolbyvision")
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
                hearing_impaired: get("hearing-impaired") == "yes",
                visual_impaired: get("visual-impaired") == "yes",
                external: get("external") == "yes",
            })
        })
        .collect()
}

/// The `lang` of a `name.lang.ext` subtitle file.
pub fn file_language(path: &str) -> Option<String> {
    let stem = Path::new(path).file_stem()?;
    let lang = Path::new(stem).extension()?.to_str()?;
    ((2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| lang.to_ascii_lowercase())
}

/// How often the player is looked at while it plays.
const SAMPLE: Duration = Duration::from_millis(500);
/// How often while a picture that is up is not moving yet.
const SOON: Duration = Duration::from_millis(20);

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
    let chapters = chapters(mpv);
    Snapshot {
        clock,
        source: format!(
            "{} × {}   {}   {} fps   {} / {}{}",
            get("width"),
            get("height"),
            get("video-format"),
            number("container-fps", 3),
            get("video-params/primaries"),
            source,
            match has_its_colours(mpv) {
                Some(true) => "   Dolby Vision",
                _ => "",
            }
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
        position: match (get("time-pos").parse(), get("duration").parse()) {
            (Ok(time), Ok(duration)) => {
                format!("{} / {}", self::clock(time), self::clock(duration))
            }
            (Ok(time), Err(_)) => self::clock(time),
            _ => String::new(),
        },
        time: get("time-pos").parse().ok(),
        duration: get("duration").parse().ok(),
        buffered: get("demuxer-cache-time").parse().ok(),
        buffer_full: get("demuxer-cache-idle") == "yes",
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
        summary: String::new(),
        starving,
        paused: get("pause") == "yes",
        framing,
        notice: notice.into(),
        tracks: tracks(mpv),
        switch: SwitchStatus::Idle,
        generation: 0,
        width: get("width").parse().ok(),
        height: get("height").parse().ok(),
        shape: dims(mpv).and_then(|size| framing.shape(size, pixel(mpv))),
        subtitle_delay_ms: get("sub-delay")
            .parse::<f64>()
            .map(|d| (d * 1000.).round() as i64)
            .unwrap_or(0),
        loaded: false,
        presented: false,
        volume: get("volume")
            .parse::<f64>()
            .ok()
            .map(|v| v.round().clamp(0., 100.) as u8),
        muted: get("mute") == "yes",
        credits: credits_chapter(&chapters),
        intro: intro_chapter(&chapters),
    }
}

/// The file's chapters: where each starts and what it is called.
fn chapters(mpv: &Mpv) -> Vec<(f64, String)> {
    let count = mpv.get("chapter-list/count").parse::<usize>().unwrap_or(0);
    (0..count)
        .filter_map(|i| {
            let get = |field: &str| mpv.get(&format!("chapter-list/{i}/{field}"));
            Some((get("time").parse().ok()?, get("title")))
        })
        .collect()
}

/// Where the end credits start, if a chapter is named for them. Opening
/// credits come first, so only a chapter with others before it counts, and
/// the last such one.
fn credits_chapter(chapters: &[(f64, String)]) -> Option<f64> {
    chapters
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, (_, title))| {
            let title = title.to_lowercase();
            // "the" goes too, so "After the credits" reads like "After credits".
            let words: Vec<&str> = title
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty() && *w != "the")
                .collect();
            let named = words.iter().enumerate().any(|(i, w)| {
                // Ending2: one of an anime's endings.
                let w = w.trim_matches(|c: char| c.is_ascii_digit());
                let before = i.checked_sub(1).map_or("", |i| words[i]);
                let after = words.get(i + 1).copied().unwrap_or_default();
                matches!(w, "credits" | "endcredits" | "ending" | "outro")
                    // A never-ending story, or a scene around the credits.
                    && !matches!(before, "never" | "pre" | "before" | "mid" | "post" | "after")
                    && !matches!(after, "scene" | "scenes")
            });
            named && !title.contains("opening")
        })
        .map(|(_, (at, _))| *at)
        .next_back()
}

/// The chapter named for the intro, up to where the next one starts. "Intro"
/// may also be the whole first act, or what comes before the titles: whether
/// one is of an intro's length is for the caller to judge, so the last of
/// several is not looked for.
fn intro_chapter(chapters: &[(f64, String)]) -> Option<(f64, f64)> {
    chapters.windows(2).find_map(|pair| {
        let title = pair[0].1.to_lowercase();
        let words: Vec<&str> = title
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        // An opening scene is the story.
        let story = ["scene", "act", "part"].iter().any(|w| words.contains(w));
        let named = words.iter().any(|w| {
            matches!(*w, "intro" | "opening" | "op")
                // OP1, OP2: an anime's openings.
                || w.strip_prefix("op")
                    .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        }) || ["title sequence", "main title", "theme song"]
            .iter()
            .any(|name| title.contains(name));
        (named && !story).then_some((pair[0].0, pair[1].0))
    })
}

/// Set how loud it plays, from 0 to 100 percent. Changing it turns the
/// sound back on.
fn set_volume(mpv: &Mpv, percent: f64) -> Result<(), String> {
    let percent = format!("{:.0}", percent.clamp(0., 100.));
    mpv.command(&["set", "volume", &percent])?;
    mpv.command(&["set", "mute", "no"])
}

/// Show black in place of the picture, or the picture again. What is drawn
/// over it stays.
fn cover(mpv: &Mpv, on: bool) -> Result<(), String> {
    mpv.command(&["set", "contrast", if on { "-100" } else { "0" }])
}

/// Apply crop, fill, zoom, pan and subtitle position for a frame of
/// `width` × `height`.
fn apply_framing(mpv: &Mpv, framing: &Framing, width: u32, height: u32) -> Result<(), String> {
    let [x, y] = framing.pan;
    for (name, value) in [
        ("video-crop", framing.crop(width, height)),
        ("panscan", (framing.fill as u8).to_string()),
        ("video-zoom", (framing.zoom as f32 / 10.).to_string()),
        ("video-pan-x", (x as f32 / 20.).to_string()),
        ("video-pan-y", (y as f32 / 20.).to_string()),
        ("sub-pos", framing.subtitle_position().to_string()),
    ] {
        mpv.command(&["set", name, &value])
            .map_err(|e| format!("{name} {e}"))?;
    }
    Ok(())
}

/// Raise the subtitles as asked, or clear of the host's controls. Neither
/// needs a picture.
fn place_subtitles(mpv: &Mpv, framing: &mut Framing, action: Action) -> Result<(), String> {
    match action {
        Action::SubtitleLift(percent) => framing.subtitle_lift = percent.min(90).into(),
        Action::Covered(percent) => framing.covered = percent.min(90).into(),
        _ => {}
    }
    mpv.command(&["set", "sub-pos", &framing.subtitle_position().to_string()])?;
    if let Action::SubtitleLift(percent) = action {
        let said = format!("Subtitles raised {percent}%");
        mpv.command(&["show-text", &said, "800"])?;
    }
    Ok(())
}

fn control(mpv: &Mpv, framing: &mut Framing, action: Action) -> Result<(), String> {
    match action {
        Action::Pause => mpv.command(&["cycle", "pause"]),
        Action::Paused(on) => mpv.command(&["set", "pause", if on { "yes" } else { "no" }]),
        Action::Seek(s) => mpv.command(&["seek", &s.to_string(), "relative+exact"]),
        Action::SeekTo(ms) => mpv.command(&[
            "seek",
            &format!("{:.3}", ms as f64 / 1000.),
            "absolute+exact",
        ]),
        Action::Audio(id) => mpv.command(&["set", "aid", &id.to_string()]),
        Action::Subtitles(0) => mpv.command(&["set", "sid", "no"]),
        Action::Subtitles(id) => mpv.command(&["set", "sid", &id.to_string()]),
        Action::SubtitleDelay(ms) => {
            mpv.command(&["add", "sub-delay", &format!("{:.3}", ms as f64 / 1000.)])?;
            let now = mpv.get("sub-delay").parse::<f64>().unwrap_or(0.);
            mpv.command(&[
                "show-text",
                &format!("Subtitle delay {:+.0} ms", now * 1000.),
                "800",
            ])
        }
        Action::SubtitleDelayTo(ms) => {
            mpv.command(&["set", "sub-delay", &format!("{:.3}", ms as f64 / 1000.)])
        }
        Action::SubtitleSize(percent) => mpv.command(&["set", "sub-scale", &sub_scale(percent)]),
        Action::Volume(step) => {
            let now = mpv.get("volume").parse::<f64>().unwrap_or(100.);
            set_volume(mpv, now + f64::from(step))
        }
        Action::VolumeTo(percent) => set_volume(mpv, f64::from(percent)),
        Action::Mute => mpv.command(&["cycle", "mute"]),
        // The host window owns fullscreen. The video follows its element.
        // It looks for black bars too, and answers with a cut, and it
        // knows where the subtitles stood before.
        Action::Fullscreen | Action::Windowed | Action::Bars | Action::Subtitle(_) => Ok(()),
        Action::SubtitleLift(_) | Action::Covered(_) | Action::Quit => unreachable!(),
        _ => {
            let dimension = |key| mpv.get(key).parse::<u32>().map_err(|_| "Waiting for video");
            let (width, height) = (dimension("width")?, dimension("height")?);
            let action = match action {
                Action::Shape(w, h) => {
                    let shape = f64::from(w) / f64::from(h);
                    let edges = framing::cut_to(shape, (width, height), pixel(mpv));
                    Action::Cut(edges, (width, height))
                }
                action => action,
            };
            let mut next = *framing;
            next.adjust(action, width, height)?;
            apply_framing(mpv, &next, width, height)?;
            *framing = next;
            let status = format!(
                "{}   {:.2}×   •   {}",
                if next.fill { "Fill" } else { "Fit" },
                next.scale(),
                match next.shape((width, height), pixel(mpv)) {
                    Some(shape) if next.edges != [0; 4] => format!("Cut to {}", shape_name(shape)),
                    _ => "Not cut".into(),
                },
            );
            mpv.command(&["show-text", &status, "800"])
        }
    }
}

/// Video files Torflix plays, by extension, and the demuxer each opens
/// with: the format is named rather than probed, since a stream that is
/// still arriving cannot be probed reliably.
pub const VIDEO_FORMATS: &[(&str, &str)] = &[
    ("mkv", "matroska"),
    ("webm", "matroska"),
    ("mp4", "mov"),
    ("m4v", "mov"),
    ("mov", "mov"),
    ("avi", "avi"),
    ("mpg", "mpeg"),
    ("mpeg", "mpeg"),
    ("ts", "mpegts"),
    ("m2ts", "mpegts"),
    ("ogv", "ogg"),
    ("wmv", "asf"),
];

/// What is said when a file is not one of [`VIDEO_FORMATS`].
pub const NOT_VIDEO: &str =
    "Choose a video file: .mkv, .mp4, .webm, .mov, .avi, .m4v, .mpg, .ts, .ogv or .wmv";

/// The demuxer for a file name.
fn format_of(name: &str) -> Result<&'static str, String> {
    let extension = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    VIDEO_FORMATS
        .iter()
        .find(|(e, _)| Some(*e) == extension.as_deref())
        .map(|(_, format)| *format)
        .ok_or_else(|| NOT_VIDEO.into())
}

/// A file name Torflix can play, by its extension.
pub fn plays(name: &str) -> bool {
    format_of(name).is_ok()
}

/// Add a subtitle file. The video's forced demuxer format would apply to
/// the subtitle file too, so it is lifted while the file opens.
fn add_subtitle(mpv: &Mpv, add: &AddSubtitle) -> Result<(), String> {
    let video_format = mpv.get("demuxer-lavf-format");
    let video_format = if video_format == "—" {
        ""
    } else {
        video_format.as_str()
    };
    let path = add.path.to_string_lossy().into_owned();
    let flag = if add.select { "select" } else { "auto" };
    let title = add.title.clone().unwrap_or_default();
    let language = add.language.clone().unwrap_or_default();
    mpv.command(&["set", "demuxer-lavf-format", ""])?;
    let added = mpv.command(&["sub-add", &path, flag, &title, &language]);
    mpv.command(&["set", "demuxer-lavf-format", video_format])?;
    added
}

type Status = Box<dyn Fn(bool) -> Progress + Send>;
type Rollback = Box<dyn FnOnce() -> Result<Source, String> + Send>;

/// Open `source` as the next load, paused at `start` seconds. Returns its
/// transfer status sampler, and where a failed read of it is told.
/// mpv's `sub-scale` for a subtitle size in percent.
fn sub_scale(percent: u8) -> String {
    format!("{:.2}", f64::from(percent.clamp(50, 250)) / 100.)
}

fn load(mpv: &Mpv, source: Source, start: f64, n: u64) -> Result<(Status, ReadFailure), String> {
    let format = format_of(&source.name)?;
    let failed = ReadFailure::default();
    mpv.set_input(Input {
        size: source.size,
        reader: source.reader,
        interrupt: source.interrupt,
        failed: failed.clone(),
    });
    mpv.command(&["set", "demuxer-lavf-format", format])?;
    mpv.command(&["set", "pause", "yes"])?;
    mpv.command(&["set", "start", &format!("{:.3}", start.max(0.))])?;
    mpv.command(&["loadfile", &stream::uri(n)])?;
    Ok((source.status, failed))
}

/// A switch in progress: the new file is loading, or the original is
/// loading again after the new one failed.
struct Pending {
    label: String,
    handoff: Handoff,
    began: Instant,
    deadline: Instant,
    timeout: Duration,
    same_time: bool,
    allow_different_cut: bool,
    old_duration: Option<f64>,
    old_dims: Option<(u32, u32)>,
    /// Taken when the rollback starts.
    rollback: Option<Rollback>,
    /// Set while the original loads again, with the reason.
    rolling_back: Option<String>,
    /// The loading entry reported FILE_LOADED.
    loaded: bool,
}

fn dims(mpv: &Mpv) -> Option<(u32, u32)> {
    Some((
        mpv.get("width").parse().ok()?,
        mpv.get("height").parse().ok()?,
    ))
}

/// How wide the video's pixels are for their height.
fn pixel(mpv: &Mpv) -> f64 {
    mpv.get("video-params/par")
        .parse()
        .ok()
        .filter(|par| *par > 0.)
        .unwrap_or(1.)
}

/// How libmpv decodes and shows the picture.
fn video_output(hardware_decoding: bool) -> Vec<(&'static str, &'static str)> {
    let hwdec = |native| if hardware_decoding { native } else { "no" };
    vec![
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
    ]
}

/// Run on a worker while GPUI services the native event loop on the main thread.
/// libmpv presents into `host`, a native view inside the app window: an HWND
/// on Windows, an `NSView` on macOS. Playback begins `start` seconds in.
///
/// A [`Switch`] received on `switches` moves playback to another encode of
/// the same work: the new file loads paused at the confirmed position, its
/// tracks, speed and framing follow the viewer's choices, and it resumes
/// only once its first frame is ready. A failed, late or mismatched file
/// rolls back to the original at the saved position. Neither the retired
/// file's end nor a jump during the switch counts as watching to the end.
///
/// # Safety
///
/// `host` must be a live HWND or `NSView` pointer that stays valid until this
/// returns. libmpv uses it as such, and the patched macOS build dereferences it.
/// With `options.headless` it is not used.
pub unsafe fn play(
    media: impl Into<Media>,
    options: &Options,
    host: i64,
    actions: Receiver<Action>,
    requests: Receiver<impl Into<Request>>,
    mut emit: impl FnMut(Snapshot),
) -> Result<End, String> {
    let (input, web, mut status) = match media.into() {
        Media::Source(source) => {
            let input = Input {
                size: source.size,
                reader: source.reader,
                interrupt: source.interrupt,
                failed: ReadFailure::default(),
            };
            (Some((source.name, input)), None, source.status)
        }
        Media::Web(web) => {
            let status: Status = Box::new(|_| Progress::default());
            (None, Some(web), status)
        }
    };
    let format = match &input {
        Some((name, _)) => format_of(name)?,
        None => "hls",
    };
    let host = host.to_string();
    // Diagnostics only: the swapchain mode and colorspace mpv chose.
    let log = std::env::var("TORFLIX_MPV_LOG").unwrap_or_default();
    let volume = options.volume.min(100).to_string();
    let sub_pos = (100 - options.subtitle_lift.min(90)).to_string();
    let sub_scale = sub_scale(options.subtitle_size);
    let alang = options.audio_languages.join(",");
    let cache = if options.read_ahead { "yes" } else { "auto" };
    let mut settings: Vec<(&str, &str)> = vec![
        ("config", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
        ("osc", "no"),
        // A file names nothing else to open. A web video's playlists do.
        (
            "access-references",
            if web.is_some() { "yes" } else { "no" },
        ),
        ("sub-auto", "no"),
        ("audio-file-auto", "no"),
        ("input-default-bindings", "no"),
        // The app window keeps keyboard focus and handles the mouse.
        ("input-vo-keyboard", "no"),
        ("input-cursor", "no"),
        ("cursor-autohide", "no"),
        ("drag-and-drop", "no"),
        // Stay open between files, so a failed switch can load the
        // original again.
        ("idle", "yes"),
        // Exact start positions, so a switch resumes where it left off.
        ("hr-seek", "yes"),
        ("demuxer", "lavf"),
        ("demuxer-lavf-format", format),
        ("cache-on-disk", "no"),
        ("cache", cache),
        // Bounded RAM for the read-ahead cache. The torrent engine keeps
        // its own window of verified pieces on disk.
        ("demuxer-max-bytes", "64MiB"),
        ("demuxer-max-back-bytes", "16MiB"),
        ("volume", &volume),
        ("mute", if options.muted { "yes" } else { "no" }),
        ("panscan", if options.fill { "1" } else { "0" }),
        ("sub-pos", &sub_pos),
        ("sub-scale", &sub_scale),
        ("alang", &alang),
        ("sid", "no"),
        ("log-file", &log),
    ];
    if options.headless {
        settings.extend([("vo", "null"), ("ao", "null")]);
    } else {
        settings.push(("wid", &host));
        settings.extend(video_output(options.hardware_decoding));
    }
    // Tidied once the player below is gone.
    let shaders = Shaders::keep(options.shaders.as_deref().filter(|_| !options.headless));
    if let Some((_, folder)) = &shaders {
        settings.push(("gpu-shader-cache-dir", folder));
    }
    if let Some(web) = &web {
        settings.extend([
            // libmpv does not check whom it talks to unless told so.
            ("tls-verify", "yes"),
            ("network-timeout", "15"),
            ("user-agent", web.agent.as_str()),
        ]);
        // The authorities come with macOS; a bundled OpenSSL knows none.
        #[cfg(target_os = "macos")]
        settings.push(("tls-ca-file", "/etc/ssl/cert.pem"));
    }
    let input = input.map(|(_, input)| input);
    // The playing file's: libmpv ends a file whose read failed as if it
    // played to the end.
    let mut failed = input.as_ref().map(|i| i.failed.clone()).unwrap_or_default();
    let mpv = Mpv::new(input, &settings)?;
    mpv.hold_files()?;
    mpv.command(&["set", "start", &format!("{:.3}", options.start.max(0.))])?;
    // Added once each file is open: libmpv drops them with every load.
    let mut externals: Vec<AddSubtitle> = options
        .subtitle_files
        .iter()
        .map(|path| AddSubtitle::listed(path.clone()))
        .collect();
    let address = web.as_ref().map_or(stream::URI, |web| web.video.as_str());
    mpv.command(&["loadfile", address])?;

    let began = Instant::now();
    let mut framing = Framing {
        fill: options.fill,
        subtitle_lift: options.subtitle_lift.min(90) as i32,
        ..Framing::default()
    };
    let mut notice = String::new();
    let mut deadline = Instant::now();
    // A picture came up, after opening or a seek: until this is over it is
    // looked at often, so what waits for it hears within a frame or two.
    let mut fresh: Option<Instant> = None;
    // Until then such a look asks only whether the picture is there: what
    // else there is to tell takes longer to find out.
    let mut whole = Instant::now();
    let mut last = Snapshot::default();
    // Playlist entries: the one playing, and replaced ones whose end must
    // be ignored.
    let mut current: Option<i64> = None;
    let mut retired: Vec<i64> = Vec::new();
    let mut loaded = false;
    // The file is in Dolby Vision only. Its picture is black from before a
    // frame of it is decoded until one with its metadata is out.
    let mut dolby_vision = false;
    let mut covered = false;
    // The player says so once a file's first frame is out.
    let mut presented = false;
    let mut loads: u64 = 0;
    let mut generation: u64 = 0;
    let mut switch_status = SwitchStatus::Idle;
    let mut pending: Option<Pending> = None;
    // Why a switch failed, to act on outside the event match.
    let mut failure: Option<String> = None;
    // The loading entry showed its first frame.
    let mut restarted = false;
    // The frame size the crop was made for.
    let mut cropped: Option<(u32, u32)> = None;
    // The web video that waits for its sound.
    let mut held: Option<u64> = None;
    // When addresses last brought something, or were not asked to.
    let mut heard = began;
    // The last place known in the file, and its length: at its very end the
    // player says neither.
    let mut reached: Option<(f64, f64)> = None;
    loop {
        match mpv.poll() {
            Update::Close => return Ok(End::Stopped),
            Update::Start(entry) => {
                current = Some(entry);
                loaded = false;
                presented = false;
                dolby_vision = false;
            }
            Update::Held(id) => {
                let count = mpv.get("track-list/count").parse().unwrap_or(0);
                if (0..count).any(|n| dolby_vision_only(&mpv, &format!("track-list/{n}"))) {
                    covered = true;
                    cover(&mpv, true)?;
                }
                match &web {
                    // Not waited for here: its address can stay silent.
                    Some(web) => {
                        mpv.command_later(&["audio-add", &web.audio, "select"])?;
                        held = Some(id);
                    }
                    None => mpv.go_on(id)?,
                }
            }
            Update::Reply(added) => {
                added.map_err(|e| format!("The sound could not be opened: {e}"))?;
                if let Some(id) = held.take() {
                    mpv.go_on(id)?;
                }
            }
            Update::Loaded => {
                loaded = true;
                dolby_vision = dolby_vision_only(&mpv, "current-tracks/video");
                for add in &externals {
                    if let Err(e) = add_subtitle(&mpv, add) {
                        notice = format!("Cannot load a subtitle file: {e}");
                    }
                }
                if let Some(p) = &mut pending {
                    p.loaded = true;
                }
            }
            Update::Restart => {
                presented |= loaded;
                deadline = Instant::now();
                (fresh, whole) = (Some(deadline + SAMPLE), deadline);
                if pending.as_ref().is_some_and(|p| p.loaded) {
                    restarted = true;
                }
            }
            Update::End { entry, .. } if retired.contains(&entry) => {
                retired.retain(|&e| e != entry);
            }
            Update::End {
                reason,
                error,
                entry,
            } if current.is_none_or(|c| c == entry) => {
                if pending.is_some() {
                    failure = Some(match error {
                        Some(e) => format!("The new file could not be played: {e}"),
                        None => "The new file ended before it played".into(),
                    });
                    current = None;
                } else if let Some(e) = error {
                    return Err(e);
                } else if reason == END_EOF
                    && let Some(why) = failed.lock().unwrap_or_else(|e| e.into_inner()).take()
                {
                    // Its data stopped, wherever it had played to.
                    return Err(format!("The file stopped arriving: {why}"));
                } else if reason == END_EOF
                    && web.is_some()
                    && reached.is_none_or(|(at, end)| at + 5. < end)
                {
                    // A lost connection ends it like the end of the file.
                    return Err(WEB_SILENT.into());
                } else if reason == END_EOF {
                    // The last sample can be half a second short of the end.
                    if let Some(end) = last.duration {
                        last.time = Some(end);
                        last.clock = began.elapsed().as_secs_f64();
                        emit(last);
                    }
                    return Ok(End::Natural);
                } else {
                    // Stopped or quit by the player itself.
                    return Ok(End::Stopped);
                }
            }
            _ => {}
        }

        // At any time: the data can be lost half way.
        if dolby_vision && has_its_colours(&mpv) == Some(false) {
            // Nothing more of this file counts.
            (loaded, presented, dolby_vision) = (false, false, false);
            covered = true;
            let _ = cover(&mpv, true);
            if pending.is_none() {
                return Err(COLOURS_LOST.into());
            }
            failure.get_or_insert_with(|| COLOURS_LOST.into());
        }
        // Not before the file's own frame is out: until then libmpv shows
        // the last one of the file before it, which may be in wrong colours.
        if covered && presented {
            covered = false;
            cover(&mpv, false)?;
        }

        match actions.try_recv() {
            Ok(Action::Quit) | Err(TryRecvError::Disconnected) => return Ok(End::Stopped),
            // The controls come and go during a switch as well, and that is
            // no answer to what was said last.
            Ok(action @ (Action::Covered(_) | Action::SubtitleLift(_))) => {
                if let Err(e) = place_subtitles(&mpv, &mut framing, action) {
                    notice = e;
                }
                deadline = Instant::now();
            }
            // Other controls wait until the switch is over.
            Ok(_) if pending.is_some() => {}
            Ok(action) => {
                notice = control(&mpv, &mut framing, action)
                    .err()
                    .unwrap_or_default();
                deadline = Instant::now();
            }
            Err(TryRecvError::Empty) => {}
        }

        let request = match requests.try_recv().map(Into::into) {
            Ok(Request::AddSubtitle(add)) => {
                externals.push(AddSubtitle {
                    select: false,
                    ..add.clone()
                });
                notice = add_subtitle(&mpv, &add)
                    .err()
                    .map(|e| format!("Cannot load the subtitles: {e}"))
                    .unwrap_or_default();
                deadline = Instant::now();
                None
            }
            Ok(Request::Switch(switch)) => Some(switch),
            Err(_) => None,
        };
        if let Some(request) = request {
            let time = mpv.get("time-pos").parse::<f64>().ok().or(last.time);
            let refuse = if pending.is_some() {
                Some("Another switch is still in progress".to_owned())
            } else if !loaded || time.is_none() {
                Some("Wait for playback to start before switching".to_owned())
            } else {
                format_of(&request.source.name).err()
            };
            if let Some(reason) = refuse {
                switch_status = SwitchStatus::RolledBack {
                    label: request.label,
                    reason,
                };
            } else {
                let time = time.expect("checked above");
                let paused = mpv.get("pause") == "yes";
                let speed = mpv.get("speed").parse().unwrap_or(1.);
                let handoff = Handoff::new(time, paused, speed, &tracks(&mpv));
                let start = if request.same_time { time } else { 0. };
                retired.extend(current.take());
                loads += 1;
                let now = Instant::now();
                let p = Pending {
                    label: request.label.clone(),
                    handoff,
                    began: now,
                    deadline: now + request.timeout,
                    timeout: request.timeout,
                    same_time: request.same_time,
                    allow_different_cut: request.allow_different_cut,
                    old_duration: mpv.get("duration").parse().ok().or(last.duration),
                    old_dims: dims(&mpv),
                    rollback: Some(request.rollback),
                    rolling_back: None,
                    loaded: false,
                };
                restarted = false;
                match load(&mpv, request.source, start, loads) {
                    Ok(next) => (status, failed) = next,
                    Err(e) => failure = Some(e),
                }
                if failure.is_none() {
                    switch_status = SwitchStatus::Switching {
                        label: request.label,
                    };
                }
                pending = Some(p);
            }
            deadline = Instant::now();
        }

        if failure.is_none()
            && let Some(p) = &pending
            && Instant::now() >= p.deadline
        {
            failure = Some(format!("No picture after {:.0} s", p.timeout.as_secs_f64()));
        }

        // The loading file showed its first frame: check it and hand over.
        if failure.is_none() && restarted {
            restarted = false;
            let p = pending.as_ref().expect("restart only counts while pending");
            let confirmed = mpv.get("time-pos").parse::<f64>().ok();
            let duration = mpv.get("duration").parse::<f64>().ok();
            let check = if p.rolling_back.is_some() {
                None
            } else if p.same_time && !p.allow_different_cut {
                match switch::durations(p.old_duration, duration) {
                    Compat::Compatible => None,
                    Compat::Uncertain(why) | Compat::Incompatible(why) => Some(why),
                }
            } else {
                None
            };
            let check = check.or_else(|| match confirmed {
                None => Some("The new file reported no position".into()),
                Some(t) if p.same_time && !switch::resumed_in_time(p.handoff.time, t) => Some(
                    format!("It resumed at {t:.1} s instead of {:.1} s", p.handoff.time),
                ),
                _ => None,
            });
            match check {
                Some(why) => failure = Some(why),
                None => {
                    let p = pending.take().expect("checked above");
                    let (audio, subtitle) = p.handoff.reselect(&tracks(&mpv));
                    if let Some(id) = audio {
                        let _ = mpv.command(&["set", "aid", &id.to_string()]);
                    }
                    let sid = if subtitle == 0 {
                        "no".to_owned()
                    } else {
                        subtitle.to_string()
                    };
                    let _ = mpv.command(&["set", "sid", &sid]);
                    let _ = mpv.command(&["set", "speed", &p.handoff.speed.to_string()]);
                    let new_dims = dims(&mpv);
                    let survives = match (p.old_dims, new_dims) {
                        (Some(old), Some(new)) => switch::crop_survives(old, new),
                        _ => false,
                    };
                    if !survives {
                        framing.edges = [0; 4];
                    }
                    if let Some((w, h)) = new_dims
                        && let Err(e) = apply_framing(&mpv, &framing, w, h)
                    {
                        notice = e;
                    }
                    if !p.handoff.paused {
                        let _ = mpv.command(&["set", "pause", "no"]);
                    }
                    generation += 1;
                    switch_status = match p.rolling_back {
                        Some(reason) => SwitchStatus::RolledBack {
                            label: p.label,
                            reason,
                        },
                        None => SwitchStatus::Switched {
                            label: p.label,
                            from: p.handoff.time,
                            to: confirmed.unwrap_or(p.handoff.time),
                            seconds: p.began.elapsed().as_secs_f64(),
                        },
                    };
                    deadline = Instant::now();
                }
            }
        }

        // The new file failed: load the original again at the saved time.
        if let Some(reason) = failure.take() {
            let Some(p) = pending.as_mut() else {
                continue;
            };
            if p.rolling_back.is_some() {
                return Err(format!(
                    "The switch failed and the original source could not be reopened: {reason}"
                ));
            }
            let rollback = p.rollback.take().expect("a switch keeps its rollback");
            let original = rollback().map_err(|e| {
                format!("The switch failed and the original source could not be reopened: {e}")
            })?;
            retired.extend(current.take());
            loads += 1;
            restarted = false;
            p.rolling_back = Some(reason);
            p.loaded = false;
            p.deadline = Instant::now() + p.timeout;
            (status, failed) = load(&mpv, original, p.handoff.time, loads).map_err(|e| {
                format!("The switch failed and the original source could not be reopened: {e}")
            })?;
            deadline = Instant::now();
        }

        if Instant::now() >= deadline {
            // Opening, seeking or buffering: playback waits for data.
            let starving = mpv.get("paused-for-cache") == "yes"
                || (mpv.get("core-idle") == "yes" && mpv.get("pause") != "yes")
                || mpv.get("time-pos").parse::<f64>().is_err();
            let now = Instant::now();
            fresh = fresh.filter(|until| starving && now < *until);
            if fresh.is_some() && now < whole {
                deadline = now + SOON;
                continue;
            }
            if pending.is_none()
                && let Some((width, height)) = dims(&mpv)
                && framing.follow_size(&mut cropped, (width, height))
            {
                notice = match apply_framing(&mpv, &framing, width, height) {
                    Ok(()) => format!(
                        "The picture changed to {width} × {height}, so the crop was removed"
                    ),
                    Err(e) => e,
                };
            }
            let progress = status(starving);
            last = sample(
                &mpv,
                began.elapsed().as_secs_f64(),
                framing,
                &notice,
                progress.detail,
                starving,
            );
            last.summary = progress.summary;
            reached = last.time.zip(last.duration).or(reached);
            if !starving || (last.paused && presented) {
                heard = Instant::now();
            } else if web
                .as_ref()
                .is_some_and(|web| heard.elapsed() >= web.patience)
            {
                return Err(WEB_SILENT.into());
            }
            last.generation = generation;
            last.loaded = loaded;
            last.presented = presented;
            last.switch = switch_status.clone();
            if let Some(p) = &pending {
                // Positions during a switch belong to no settled file.
                last.time = None;
                last.duration = p.old_duration;
                last.notice = match &p.rolling_back {
                    Some(_) => format!(
                        "Returning to the original source after “{}” failed",
                        p.label
                    ),
                    None => format!("Switching to {}", p.label),
                };
            }
            emit(last.clone());
            whole = Instant::now() + SAMPLE;
            deadline = match fresh {
                Some(_) => Instant::now() + SOON,
                None => whole,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_video_files_open_with_their_demuxer() {
        for (name, format) in [
            ("Film.MKV", "matroska"),
            ("clip.webm", "matroska"),
            ("Recording.mov", "mov"),
            ("old.avi", "avi"),
            ("broadcast.ts", "mpegts"),
            ("show.m4v", "mov"),
        ] {
            assert_eq!(format_of(name), Ok(format), "{name}");
        }
        assert!(!plays("notes.txt"));
        assert!(!plays("Film"));
    }

    /// Chapters named for the end credits mark them; the opening's do not.
    #[test]
    fn end_credits_are_read_from_the_files_chapters() {
        let chapters = |names: &[&str]| {
            names
                .iter()
                .enumerate()
                .map(|(i, name)| (i as f64 * 600., (*name).to_owned()))
                .collect::<Vec<_>>()
        };
        let at = |names: &[&str]| credits_chapter(&chapters(names));
        assert_eq!(at(&["Intro", "Part A", "End Credits"]), Some(1200.));
        assert_eq!(at(&["Opening Credits", "Part A", "Part B"]), None);
        assert_eq!(
            at(&["Part A", "Opening credits", "Part B", "Credits"]),
            Some(1800.)
        );
        assert_eq!(
            at(&["Avant", "OP", "Part B", "Ending", "Preview"]),
            Some(1800.)
        );
        assert_eq!(at(&["Credits"]), None, "the whole file");
        for name in [
            "Outro",
            "ED - Ending",
            "Ending2",
            "EndCredits",
            "The Ending",
        ] {
            assert_eq!(at(&["Part A", name]), Some(600.), "{name}");
        }
        // Names that only contain one, or that say "ending" of the story.
        for name in [
            "Pretending",
            "Descending",
            "Never-ending",
            "The Never Ending Story",
            "Ending Scene",
        ] {
            assert_eq!(at(&["Part A", name]), None, "{name}");
        }
        // A scene after the credits is not where they start.
        for name in [
            "Post-credits scene",
            "Mid-Credits Scene",
            "Postcredits",
            "After the Credits",
            "Credits Scene",
        ] {
            assert_eq!(at(&["Part A", "Ending", name]), Some(600.), "{name}");
        }
        assert_eq!(
            at(&["Part A", "Credits and Post-Credits Scene"]),
            Some(600.)
        );
        assert_eq!(at(&[]), None);
    }

    /// The intro is the chapter named for it, up to the next one.
    #[test]
    fn the_intro_is_read_from_the_files_chapters() {
        let at = |names: &[&str]| {
            intro_chapter(
                &names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| (i as f64 * 90., (*name).to_owned()))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(at(&["Prologue", "Intro", "Part A"]), Some((90., 180.)));
        assert_eq!(at(&["Avant", "OP", "Part A", "ED"]), Some((90., 180.)));
        assert_eq!(at(&["OP2", "Part A"]), Some((0., 90.)));
        assert_eq!(
            at(&["Cold open", "Opening Credits", "Act 1"]),
            Some((90., 180.))
        );
        assert_eq!(
            at(&["Chapter 1", "Main Titles", "Chapter 3"]),
            Some((90., 180.))
        );
        assert_eq!(at(&["Opening scene", "Part A"]), None);
        assert_eq!(at(&["Option", "Operation", "Introspection"]), None);
        assert_eq!(at(&["Part A", "Intro"]), None, "nothing says where it ends");
        assert_eq!(at(&[]), None);
    }

    #[test]
    fn clock_shows_hours_and_minutes_only_when_needed() {
        assert_eq!(clock(0.), "0:00");
        assert_eq!(clock(7.9), "0:07");
        assert_eq!(clock(75.), "1:15");
        assert_eq!(clock(600.), "10:00");
        assert_eq!(clock(3600.), "1:00:00");
        assert_eq!(clock(3725.), "1:02:05");
        assert_eq!(clock(-3.), "0:00");
        assert_eq!(clock(f64::NAN), "0:00");
    }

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
