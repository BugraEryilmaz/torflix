//! Downloading a package into the private staging folder.
//!
//! The download goes to `<name>.partial` and resumes from where it stopped.
//! It may not grow past the manifest's size. Once complete its SHA-256 must
//! match, or it is deleted. Only then is it renamed into place.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header;
use serde::{Deserialize, Serialize};

use crate::check::Available;
use crate::{Error, Result, file_sha256};

/// Room kept free beyond the package itself.
pub const MARGIN: u64 = 64 << 20;

/// A verified package waiting to be installed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Staged {
    pub version: String,
    pub notes: String,
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

/// Download `available` into `root/<version>/`. `free` is the space free on
/// that volume. `pace` is called after each chunk with the bytes so far: it
/// may sleep to yield to playback, and returns false to stop, keeping the
/// partial file for later.
pub fn stage(
    http: &Client,
    available: &Available,
    root: &Path,
    free: u64,
    pace: &mut dyn FnMut(u64) -> bool,
) -> Result<Staged> {
    let asset = &available.asset;
    let dir = root.join(&available.version);
    fs::create_dir_all(&dir)?;
    let done = dir.join(&asset.name);
    let staged = Staged {
        version: available.version.clone(),
        notes: available.notes.clone(),
        path: done.clone(),
        size: asset.size,
        sha256: asset.sha256.clone(),
    };
    if done.exists() {
        if verified(&staged)? {
            return Ok(staged);
        }
        fs::remove_file(&done)?;
    }
    let partial = dir.join(format!("{}.partial", asset.name));
    let mut have = fs::metadata(&partial).map_or(0, |m| m.len());
    if have > asset.size {
        fs::remove_file(&partial)?;
        have = 0;
    }
    let needed = asset.size - have + MARGIN;
    if free < needed {
        return Err(Error::NoSpace { needed, free });
    }
    if have < asset.size {
        let mut request = http
            .get(&available.url)
            .timeout(Duration::from_secs(6 * 3600));
        if have > 0 {
            request = request.header(header::RANGE, format!("bytes={have}-"));
        }
        let mut response = request
            .send()
            .map_err(|e| Error::Offline(e.without_url().to_string()))?;
        let status = response.status();
        if status == StatusCode::OK {
            have = 0;
        } else if status != StatusCode::PARTIAL_CONTENT || have == 0 {
            return Err(Error::Offline(format!("the download answered {status}")));
        }
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(have > 0)
            .truncate(have == 0)
            .open(&partial)?;
        let mut buffer = vec![0u8; 1 << 16];
        loop {
            let read = response
                .read(&mut buffer)
                .map_err(|e| Error::Offline(format!("the download stopped: {e}")))?;
            if read == 0 {
                break;
            }
            if have + read as u64 > asset.size {
                drop(file);
                let _ = fs::remove_file(&partial);
                return Err(Error::Damaged("it is larger than the manifest says".into()));
            }
            file.write_all(&buffer[..read])?;
            have += read as u64;
            if !pace(have) {
                file.flush()?;
                return Err(Error::Offline("the download was paused".into()));
            }
        }
        file.flush()?;
        file.sync_all()?;
    }
    if have < asset.size {
        return Err(Error::Offline(format!(
            "the download stopped after {have} of {} bytes",
            asset.size
        )));
    }
    let digest = file_sha256(&partial)?;
    if digest != asset.sha256 {
        let _ = fs::remove_file(&partial);
        return Err(Error::Damaged(
            "its SHA-256 does not match the manifest".into(),
        ));
    }
    fs::rename(&partial, &done)?;
    Ok(staged)
}

/// A staged package is still the one the manifest describes.
pub fn verified(staged: &Staged) -> Result<bool> {
    let Ok(meta) = fs::metadata(&staged.path) else {
        return Ok(false);
    };
    Ok(meta.len() == staged.size && file_sha256(&staged.path)? == staged.sha256)
}

/// Remove every staged version except `keep`.
pub fn clean(root: &Path, keep: Option<&str>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if entry.path().is_dir() && Some(name.to_string_lossy().as_ref()) != keep {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
