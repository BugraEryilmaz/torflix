//! A video as something to read, whoever plays it: libmpv on the desktop,
//! Apple's decoders on the phone.
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::time::Duration;

pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// One seekable media file. Reads may block until their bytes are verified.
pub struct Source {
    /// File name, which selects the demuxer.
    pub name: String,
    pub size: u64,
    pub reader: Box<dyn ReadSeek>,
    /// Wakes a blocked read. It must not block, may run on any thread and must
    /// stay in effect, so a read that starts afterwards fails too.
    pub interrupt: Box<dyn Fn() + Send + Sync>,
    /// The transfer, sampled with each snapshot. The argument says whether
    /// the player is short of data: it has not started, or it paused to
    /// buffer.
    pub status: Box<dyn Fn(bool) -> Progress + Send>,
}

/// A video on the web, which libmpv reads by itself: the addresses of two
/// HLS playlists, one of the picture and one of the sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Web {
    pub video: String,
    pub audio: String,
    /// The browser it is asked for as.
    pub agent: String,
    /// It is given up on once nothing has come for this long.
    pub patience: Duration,
}

/// What a session plays first.
pub enum Media {
    Source(Source),
    Web(Web),
}

impl From<Source> for Media {
    fn from(source: Source) -> Self {
        Self::Source(source)
    }
}

impl From<Web> for Media {
    fn from(web: Web) -> Self {
        Self::Web(web)
    }
}

/// How a stream's transfer goes, sampled with each snapshot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    /// Every figure, for the Details panel.
    pub detail: String,
    /// A few plain words for the viewer while it waits, such as
    /// "12 peers · 4.2 Mbit/s". Empty when there is nothing to wait for.
    pub summary: String,
}

impl From<&str> for Progress {
    fn from(detail: &str) -> Self {
        Self {
            detail: detail.into(),
            summary: String::new(),
        }
    }
}

impl Source {
    pub fn file(path: &Path) -> std::io::Result<Self> {
        let file = File::open(path)?;
        Ok(Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into(),
            size: file.metadata()?.len(),
            reader: Box::new(file),
            // Local reads finish without waiting on peers.
            interrupt: Box::new(|| {}),
            status: Box::new(|_| "Local file".into()),
        })
    }
}

/// What is said when addresses stop bringing anything.
pub const WEB_SILENT: &str = "nothing more arrived";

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
pub fn format_of(name: &str) -> Result<&'static str, String> {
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

/// Where a player is, as those who prepare what comes next need to know.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    /// Seconds played and total, once they are known.
    pub time: Option<f64>,
    pub duration: Option<f64>,
    /// How far what is read ahead reaches: up to here it plays at once.
    pub buffered: Option<f64>,
    /// It reads no further ahead for now: its buffer is full, or holds the
    /// rest of the file.
    pub buffer_full: bool,
    /// Playback waits for data: opening, after a seek, or buffering.
    pub starving: bool,
    /// The file's first frame is on the screen: it plays, or stands paused.
    pub presented: bool,
}
