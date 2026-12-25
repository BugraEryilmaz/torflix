//! Trailers, from YouTube. TMDB names a title's videos there, but YouTube's
//! pages do not say where a video's files are: yt-dlp, which ships beside
//! Torflix, finds that out, and libmpv plays them in the window like any
//! film. Nothing is asked of YouTube until the viewer presses Trailer.
//!
//! YouTube changes, and a yt-dlp that is months old stops working. Each
//! release carries the newest one (`tools/yt-dlp`); Torflix never replaces it
//! by itself. Whatever goes wrong ends in a message with a way to the
//! viewer's browser.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use torflix_core::catalog::Video;
use torflix_player::Web;
use torflix_torrent::Cancel;

/// Finding a trailer usually takes two to three seconds.
const PATIENCE: Duration = Duration::from_secs(30);
/// Playback that brings nothing for this long is given up on.
const SILENCE: Duration = Duration::from_secs(20);

/// H.264, which every computer Torflix runs on decodes in hardware and which
/// is never HDR, at up to 1080p: enough for a trailer and quick to start. As
/// HLS, in pieces: YouTube refuses all but the start of the whole files it
/// names in about every fourth answer.
const FORMAT: &str = "bv[vcodec^=avc1][height<=1080][protocol=m3u8_native]\
                      +ba[protocol=m3u8_native]";

const MISSING: &str = "yt-dlp is not beside Torflix";
const LATE: &str = "yt-dlp found nothing in time";
const STOPPED: &str = "stopped";

/// yt-dlp, where the packages put it: beside the program on Windows, among
/// the bundle's resources on macOS.
fn program() -> Result<Command, String> {
    let program = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            let folder = exe.parent()?;
            Some(if cfg!(target_os = "macos") {
                folder.parent()?.join("Resources/yt-dlp/yt-dlp_macos")
            } else {
                folder.join("yt-dlp").join("yt-dlp.exe")
            })
        })
        .filter(|program: &PathBuf| program.is_file())
        .ok_or(MISSING)?;
    Ok(Command::new(program))
}

/// Where the files of YouTube's video `key` are.
pub fn find(key: &str, cancel: &Cancel) -> Result<Web, String> {
    let mut command = program()?;
    command.args([
        // Not the viewer's own yt-dlp settings, plugins or cache.
        "--ignore-config",
        "--no-plugin-dirs",
        "--no-cache-dir",
        // It finds these formats without running YouTube's scripts.
        "--no-js-runtimes",
        "--no-playlist",
        "--no-warnings",
        "--socket-timeout",
        "10",
        // Its usual three keep a viewer without a connection waiting.
        "--extractor-retries",
        "1",
        "--format",
        FORMAT,
        "--dump-single-json",
        "--",
        &Video::page(key),
    ]);
    found(&run(command, PATIENCE, cancel)?)
}

/// The version of the yt-dlp that ships with this copy, which the packages'
/// smoke tests ask for.
pub fn version() -> Result<String, String> {
    let mut command = program()?;
    command.args(["--ignore-config", "--version"]);
    let said = run(command, PATIENCE, &Cancel::new())?;
    Ok(String::from_utf8_lossy(&said).trim().to_owned())
}

/// What `command` prints. It ends with `cancel`, and after `patience`.
fn run(mut command: Command, patience: Duration, cancel: &Cancel) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("yt-dlp did not start: {e}"))?;
    // Read as it is written: a full pipe would hold the program up.
    fn read(mut from: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = from.read_to_end(&mut bytes);
            let _ = send.send(bytes);
        });
        receive
    }
    let out = read(child.stdout.take().expect("piped"));
    let err = read(child.stderr.take().expect("piped"));
    let deadline = Instant::now() + patience;
    let status = loop {
        let gave_up = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if cancel.is_cancelled() => STOPPED.to_owned(),
            Ok(None) if Instant::now() >= deadline => LATE.to_owned(),
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(e) => format!("yt-dlp: {e}"),
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(gave_up);
    };
    let all = |from: mpsc::Receiver<Vec<u8>>| {
        from.recv_timeout(Duration::from_secs(5))
            .unwrap_or_default()
    };
    if status.success() {
        return Ok(all(out));
    }
    let said = String::from_utf8_lossy(&all(err)).into_owned();
    // The last line is why; those before it are warnings and progress.
    let why = said.lines().map(str::trim).rfind(|line| !line.is_empty());
    Err(match why {
        Some(why) => why.to_owned(),
        None => format!("yt-dlp ended with {status}"),
    })
}

#[derive(Deserialize)]
struct Found {
    /// The picture, then the sound.
    requested_formats: [Format; 2],
}

#[derive(Deserialize)]
struct Format {
    url: String,
    #[serde(default)]
    http_headers: Headers,
}

#[derive(Default, Deserialize)]
struct Headers {
    #[serde(rename = "User-Agent", default)]
    agent: String,
}

fn found(json: &[u8]) -> Result<Web, String> {
    let found: Found =
        serde_json::from_slice(json).map_err(|e| format!("yt-dlp's answer is unreadable: {e}"))?;
    let [video, audio] = found.requested_formats;
    // libmpv opens files and devices by address too.
    if ![&video, &audio]
        .iter()
        .all(|f| f.url.starts_with("https://"))
    {
        return Err("yt-dlp named something that is not on the web".into());
    }
    Ok(Web {
        video: video.url,
        audio: audio.url,
        agent: video.http_headers.agent,
        patience: SILENCE,
    })
}

/// Why a trailer did not play, in the viewer's words, from what [`find`] or
/// the player said.
pub fn why(error: &str) -> &'static str {
    let said = error.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if error == MISSING {
        "the part of Torflix that reads YouTube is missing. Installing Torflix again brings it back"
    } else if error == LATE || error == torflix_player::WEB_SILENT || any(&["timed out"]) {
        "YouTube took too long to send it"
    } else if any(&[
        "getaddrinfo",
        "failed to resolve",
        "unable to connect",
        "failed to establish a new connection",
        "network is unreachable",
        "connection refused",
        "connection reset",
    ]) {
        "YouTube could not be reached"
    } else if any(&["sign in to confirm"]) {
        "YouTube asks for a sign-in first"
    } else if any(&[
        "video unavailable",
        "video is unavailable",
        "private video",
        "has been removed",
        "not available in your country",
        "not made this video available",
    ]) {
        "YouTube does not offer the video here any more"
    } else {
        "YouTube may have changed since this version of Torflix. An update can bring trailers back"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for yt-dlp that says `line` on standard error and fails.
    fn failing(line: &str) -> Command {
        let mut command = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        if cfg!(windows) {
            command.args(["/c", &format!("echo {line} 1>&2 & exit 1")]);
        } else {
            command.args(["-c", &format!("echo '{line}' >&2; exit 1")]);
        }
        command
    }

    /// One that never answers.
    fn silent() -> Command {
        let mut command = Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        if cfg!(windows) {
            command.args(["-n", "60", "127.0.0.1"]);
        } else {
            command.arg("60");
        }
        command
    }

    #[test]
    fn a_fetcher_that_fails_says_why() {
        let error = run(
            failing("ERROR: [youtube] Way9Dexny3w: Video unavailable"),
            Duration::from_secs(20),
            &Cancel::new(),
        )
        .unwrap_err();
        assert!(error.contains("Video unavailable"), "{error}");
        assert_eq!(
            why(&error),
            "YouTube does not offer the video here any more"
        );
        // What yt-dlp 2026.12.12 says without a connection, and of a video
        // that is gone.
        let offline = "ERROR: [youtube] x: Unable to download API page: NewConnectionError(\"\
                       Failed to establish a new connection: [WinError 10061]\")";
        assert_eq!(why(offline), "YouTube could not be reached");
        assert!(why("ERROR: [youtube] x: This video is unavailable").contains("not offer"));
        // Of its age, or that the viewer is no robot.
        let sign_in = "ERROR: [youtube] x: Sign in to confirm your age.";
        assert!(why(sign_in).contains("sign-in"));
        // What a stale one says: nothing Torflix knows.
        assert!(why("ERROR: Requested format is not available").contains("update"));
        // The player could not open what was found.
        assert!(why("loading failed").contains("update"));
    }

    #[test]
    fn a_fetcher_that_is_missing_says_so() {
        // The tests run without one beside them.
        let error = find("Way9Dexny3w", &Cancel::new()).unwrap_err();
        assert_eq!(error, MISSING);
        assert!(why(&error).contains("missing"));
    }

    #[test]
    fn a_silent_fetcher_is_given_up_on_and_stops_with_the_viewer() {
        let began = Instant::now();
        let late = run(silent(), Duration::from_millis(200), &Cancel::new());
        assert_eq!(late.unwrap_err(), LATE);
        assert_eq!(why(LATE), "YouTube took too long to send it");
        let cancel = Cancel::new();
        cancel.cancel();
        let stopped = run(silent(), Duration::from_secs(50), &cancel);
        assert_eq!(stopped.unwrap_err(), STOPPED);
        assert!(began.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn its_answer_names_the_picture_and_the_sound() {
        let web = found(
            br#"{"id": "x", "title": "T", "requested_formats": [
                {"format_id": "270", "url": "https://a.example/v", "http_headers": {"User-Agent": "UA", "Accept": "*/*"}},
                {"format_id": "234", "url": "https://a.example/a", "http_headers": {"User-Agent": "UA"}}]}"#,
        )
        .unwrap();
        assert_eq!(
            (web.video.as_str(), web.audio.as_str(), web.agent.as_str()),
            ("https://a.example/v", "https://a.example/a", "UA")
        );
        assert!(found(br#"{"id": "x", "url": "https://a.example/b"}"#).is_err());
        let local = br#"{"requested_formats": [
            {"url": "file:///etc/passwd"}, {"url": "https://a.example/a"}]}"#;
        assert!(found(local).is_err());
        assert!(found(b"<html>").is_err());
    }
}
