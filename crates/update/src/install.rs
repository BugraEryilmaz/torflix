//! Replacing the application after it quits, and putting the previous one
//! back if the new one fails to start.
//!
//! The application folder is `Torflix` on Windows, holding the executable,
//! libmpv and this helper, and `Torflix.app` on macOS. Each package carries
//! a `torflix-package.json` naming its version and target, which also marks
//! a copy installed from a package: a development build is never replaced.
//!
//! The helper runs from a copy outside that folder. It waits for Torflix
//! to exit, checks the package's digest again, unpacks it beside the
//! folder, then renames the folder to `.previous` and the new one into its
//! place. Any failure before the swap leaves the installed version alone.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::state::{Pending, State};
use crate::{Error, Result, TARGET, file_sha256, now_ms};

pub const MARKER: &str = "torflix-package.json";
pub const HELPER: &str = if cfg!(windows) {
    "torflix-update-helper.exe"
} else {
    "torflix-update-helper"
};

/// What a package says about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInfo {
    pub app: String,
    pub version: String,
    pub os: String,
    pub arch: String,
}

/// Where the marker sits inside an application folder.
pub fn marker(dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        dir.join("Contents").join("Resources").join(MARKER)
    } else {
        dir.join(MARKER)
    }
}

/// Where the helper sits inside an application folder.
pub fn helper(dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        dir.join("Contents").join("MacOS").join(HELPER)
    } else {
        dir.join(HELPER)
    }
}

/// Whether `path` is in the application folder or one of the folders the
/// helper replaces or deletes beside it, compared as the file system
/// resolves them.
pub fn managed(installation: &Installation, path: &Path) -> bool {
    let path = resolve(path);
    let dir = resolve(&installation.dir);
    ["", ".new", ".previous", ".failed"]
        .iter()
        .any(|suffix| path.starts_with(sibling(&dir, suffix)))
}

/// `path` as the file system names it, through its deepest existing folder.
fn resolve(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut missing = Vec::new();
    let mut existing = path.as_path();
    loop {
        if let Ok(mut resolved) = fs::canonicalize(existing) {
            resolved.extend(missing.iter().rev());
            return resolved;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return path,
        }
    }
}

/// The running copy of Torflix, installed from a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    pub dir: PathBuf,
    /// The executable, relative to `dir`.
    pub exe: PathBuf,
    pub info: PackageInfo,
}

/// The installation `exe` belongs to, if Torflix can replace it.
pub fn installation(exe: &Path) -> Result<Installation> {
    let not_packaged =
        || Error::Rejected("this copy of Torflix was not installed from a release package".into());
    let parent = exe.parent().ok_or_else(not_packaged)?;
    let dir = if cfg!(target_os = "macos") {
        let bundle = parent
            .parent()
            .and_then(Path::parent)
            .ok_or_else(not_packaged)?;
        if bundle.extension().is_none_or(|e| e != "app") {
            return Err(not_packaged());
        }
        bundle.to_path_buf()
    } else {
        parent.to_path_buf()
    };
    let info: PackageInfo = fs::read(marker(&dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(not_packaged)?;
    // The swap renames the folder, so its parent must be writable.
    let outside = dir.parent().ok_or_else(not_packaged)?;
    let probe = outside.join(format!(".torflix-write-check-{}", std::process::id()));
    fs::write(&probe, b"")
        .and_then(|()| fs::remove_file(&probe))
        .map_err(|e| {
            Error::Rejected(format!(
                "Torflix cannot replace itself in {} ({e}); install the update by hand",
                outside.display()
            ))
        })?;
    Ok(Installation {
        exe: exe
            .strip_prefix(&dir)
            .map_err(|_| not_packaged())?
            .to_path_buf(),
        dir,
        info,
    })
}

/// What the helper does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Install {
        package: PathBuf,
        size: u64,
        sha256: String,
        version: String,
    },
    /// Put the previous version back after `version` failed to start.
    Restore { version: String },
}

/// The helper's instructions, written as JSON beside its copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub action: Action,
    /// Torflix's process, to wait for.
    pub wait_pid: Option<u32>,
    pub install_dir: PathBuf,
    /// The executable relative to `install_dir`.
    pub exe: PathBuf,
    pub data_dir: PathBuf,
    /// Start Torflix again afterwards.
    pub relaunch: bool,
    /// Arguments for that start, such as the data folder it was using.
    #[serde(default)]
    pub args: Vec<String>,
}

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    dir.with_file_name(name)
}

/// Rename, retrying while antivirus or the indexer briefly holds a file.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for _ in 0..50 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(last.expect("an attempt"))
}

fn remove(dir: &Path) {
    if dir.exists() {
        let _ = fs::remove_dir_all(dir);
    }
}

/// The path inside the package's top folder, or None for the folder
/// itself. Absolute paths and `..` are refused.
fn inner(path: &Path) -> Result<Option<PathBuf>> {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Normal(_)) => {}
        _ => {
            return Err(Error::Rejected(format!(
                "unsafe path {} in the package",
                path.display()
            )));
        }
    }
    let mut rest = PathBuf::new();
    for part in parts {
        match part {
            Component::Normal(p) => rest.push(p),
            Component::CurDir => {}
            _ => {
                return Err(Error::Rejected(format!(
                    "unsafe path {} in the package",
                    path.display()
                )));
            }
        }
    }
    Ok((!rest.as_os_str().is_empty()).then_some(rest))
}

/// Unpack a package's top folder into `into`.
pub fn unpack(package: &Path, into: &Path) -> Result<()> {
    fs::create_dir_all(into)?;
    let name = package.to_string_lossy();
    let damaged = |e: &dyn std::fmt::Display| Error::Damaged(e.to_string());
    if name.ends_with(".zip") {
        let mut archive =
            zip::ZipArchive::new(fs::File::open(package)?).map_err(|e| damaged(&e))?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| damaged(&e))?;
            let path = entry.enclosed_name().ok_or_else(|| {
                Error::Rejected(format!("unsafe path {} in the package", entry.name()))
            })?;
            let Some(rest) = inner(&path)? else {
                continue;
            };
            let out = into.join(rest);
            if entry.is_dir() {
                fs::create_dir_all(&out)?;
            } else {
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut file = fs::File::create(&out)?;
                std::io::copy(&mut entry, &mut file)?;
            }
        }
    } else if name.ends_with(".tar.gz") {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(package)?));
        archive.set_preserve_permissions(true);
        for entry in archive.entries().map_err(|e| damaged(&e))? {
            let mut entry = entry.map_err(|e| damaged(&e))?;
            let kind = entry.header().entry_type();
            if !(kind.is_file() || kind.is_dir()) {
                return Err(Error::Rejected("the package holds links or devices".into()));
            }
            let path = entry.path().map_err(|e| damaged(&e))?.into_owned();
            let Some(rest) = inner(&path)? else {
                continue;
            };
            let out = into.join(rest);
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            entry.unpack(&out).map_err(|e| damaged(&e))?;
        }
    } else {
        return Err(Error::Rejected(format!(
            "{name} is not a known package type"
        )));
    }
    Ok(())
}

/// Write the folder `dir` into a package at `out` as its top folder: a zip
/// on Windows, a gzipped tar on macOS, by `out`'s extension.
pub fn pack(dir: &Path, out: &Path) -> Result<()> {
    let top = dir
        .file_name()
        .ok_or_else(|| Error::Io(format!("{} has no name", dir.display())))?
        .to_string_lossy()
        .into_owned();
    let name = out.to_string_lossy();
    if name.ends_with(".zip") {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(fs::File::create(out)?);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            let mut entries: Vec<_> = fs::read_dir(&current)?.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let relative = path.strip_prefix(dir).expect("inside the folder");
                let inner = format!("{top}/{}", relative.to_string_lossy().replace('\\', "/"));
                if entry.file_type()?.is_dir() {
                    writer
                        .add_directory(inner, options)
                        .map_err(|e| Error::Io(e.to_string()))?;
                    stack.push(path);
                } else {
                    writer
                        .start_file(inner, options)
                        .map_err(|e| Error::Io(e.to_string()))?;
                    writer.write_all(&fs::read(&path)?)?;
                }
            }
        }
        writer.finish().map_err(|e| Error::Io(e.to_string()))?;
    } else if name.ends_with(".tar.gz") {
        let gz = flate2::write::GzEncoder::new(fs::File::create(out)?, flate2::Compression::best());
        let mut builder = tar::Builder::new(gz);
        builder.follow_symlinks(false);
        builder.append_dir_all(&top, dir)?;
        builder.into_inner()?.finish()?;
    } else {
        return Err(Error::Io(format!("{name} is not a known package type")));
    }
    Ok(())
}

/// Wait up to two minutes for process `pid` to exit.
pub fn wait_for_exit(pid: u32) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: the handle is only used here and closed below.
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
            return Ok(());
        };
        // SAFETY: `handle` is a valid process handle.
        let waited = unsafe { WaitForSingleObject(handle, 120_000) };
        // SAFETY: closed once.
        let _ = unsafe { CloseHandle(handle) };
        if waited != WAIT_OBJECT_0 {
            return Err(Error::Io("Torflix did not quit".into()));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        for _ in 0..1200 {
            // SAFETY: signal 0 only checks that the process exists.
            if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(Error::Io("Torflix did not quit".into()))
    }
}

/// Start a program that outlives the caller.
pub fn spawn_detached(command: &mut Command) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Copy the helper out of the application folder, write the plan beside it
/// and start it. Torflix should exit soon after.
pub fn launch(helper_source: &Path, plan: &Plan) -> Result<()> {
    let dir = plan.data_dir.join("updates").join("helper");
    fs::create_dir_all(&dir)?;
    let helper = dir.join(HELPER);
    fs::copy(helper_source, &helper)?;
    let plan_path = dir.join("plan.json");
    fs::write(
        &plan_path,
        serde_json::to_vec_pretty(plan).expect("a plan serializes"),
    )?;
    // The helper works from its own folder: on Windows a process's current
    // folder cannot be renamed, and Torflix's may be the application folder.
    spawn_detached(Command::new(&helper).arg(&plan_path).current_dir(&dir))?;
    Ok(())
}

fn log_line(data_dir: &Path, line: &str) {
    use std::io::Write;
    let logs = data_dir.join("logs");
    let _ = fs::create_dir_all(&logs);
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("update.log"))
    {
        let _ = writeln!(file, "{} {line}", now_ms());
    }
}

/// Carry out a plan: the helper's whole job.
pub fn run(plan: &Plan) -> Result<()> {
    log_line(
        &plan.data_dir,
        &format!("helper started: {:?}", plan.action),
    );
    if let Some(pid) = plan.wait_pid {
        wait_for_exit(pid)?;
    }
    let result = match &plan.action {
        Action::Install {
            package,
            size,
            sha256,
            version,
        } => install(plan, package, *size, sha256, version),
        Action::Restore { version } => restore(plan, version),
    };
    match &result {
        Ok(()) => log_line(&plan.data_dir, "done"),
        Err(e) => log_line(&plan.data_dir, &format!("failed: {e}")),
    }
    // A failed restore would start the failing version, which would ask
    // for the restore again.
    let restoring = matches!(plan.action, Action::Restore { .. });
    if plan.relaunch && (result.is_ok() || !restoring) {
        let mut command = if cfg!(target_os = "macos") {
            let mut open = Command::new("open");
            open.arg(&plan.install_dir);
            if !plan.args.is_empty() {
                open.arg("--args").args(&plan.args);
            }
            open
        } else {
            let mut exe = Command::new(plan.install_dir.join(&plan.exe));
            exe.args(&plan.args).current_dir(&plan.install_dir);
            exe
        };
        if let Err(e) = spawn_detached(&mut command) {
            log_line(&plan.data_dir, &format!("cannot start Torflix again: {e}"));
        }
    }
    result
}

fn install(plan: &Plan, package: &Path, size: u64, sha256: &str, version: &str) -> Result<()> {
    let updates = plan.data_dir.join("updates");
    if fs::metadata(package).map(|m| m.len()).ok() != Some(size) || file_sha256(package)? != sha256
    {
        let _ = fs::remove_file(package);
        return Err(Error::Damaged("the staged package changed".into()));
    }
    let new = sibling(&plan.install_dir, ".new");
    remove(&new);
    let unpacked = unpack(package, &new).and_then(|()| {
        let info: PackageInfo = fs::read(marker(&new))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| Error::Rejected("the package has no marker".into()))?;
        if info.app != crate::manifest::APP || info.version != version || info.os != TARGET.os {
            return Err(Error::Rejected(format!(
                "the package is {} {} for {}",
                info.app, info.version, info.os
            )));
        }
        if !new.join(&plan.exe).is_file() {
            return Err(Error::Rejected(
                "the package has no Torflix executable".into(),
            ));
        }
        Ok(())
    });
    if let Err(e) = unpacked {
        remove(&new);
        return Err(e);
    }
    let previous = sibling(&plan.install_dir, ".previous");
    remove(&previous);
    if let Err(e) = rename(&plan.install_dir, &previous) {
        remove(&new);
        return Err(e.into());
    }
    if let Err(e) = rename(&new, &plan.install_dir) {
        let _ = rename(&previous, &plan.install_dir);
        remove(&new);
        return Err(e.into());
    }
    let mut state = State::load(&updates);
    state.pending = Some(Pending {
        version: version.to_owned(),
        installed_ms: now_ms(),
        install: plan.install_dir.clone(),
        previous: previous.clone(),
        exe: plan.exe.clone(),
        attempts: 0,
    });
    state.staged = None;
    // Without the record, nothing would roll back a version that fails.
    if let Err(e) = state.save(&updates) {
        match rename(&plan.install_dir, &new).and_then(|()| rename(&previous, &plan.install_dir)) {
            Ok(()) => remove(&new),
            Err(undo) => log_line(
                &plan.data_dir,
                &format!("cannot undo the install, both versions are kept: {undo}"),
            ),
        }
        return Err(e);
    }
    let _ = fs::remove_file(package);
    Ok(())
}

/// The database backups the failed version's migrations took: copies of
/// `torflix.db` made after `since`. The oldest is the previous version's.
fn backups_since(data_dir: &Path, since: i64) -> Option<PathBuf> {
    let mut found: Vec<(usize, PathBuf)> = fs::read_dir(data_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let version: usize = name
                .strip_prefix("torflix.db.v")?
                .strip_suffix(".bak")?
                .parse()
                .ok()?;
            let modified = entry.metadata().ok()?.modified().ok()?;
            let modified = modified
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as i64;
            (modified >= since).then(|| (version, entry.path()))
        })
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, path)| path)
}

fn restore(plan: &Plan, version: &str) -> Result<()> {
    let updates = plan.data_dir.join("updates");
    let mut state = State::load(&updates);
    let Some(pending) = state.pending.clone().filter(|p| p.version == version) else {
        return Err(Error::Io("there is no previous version to restore".into()));
    };
    if !pending.previous.is_dir() {
        return Err(Error::Io("the previous version is gone".into()));
    }
    // Never offer this version again, even if the rollback stops halfway.
    if !state.failed.iter().any(|v| v == version) {
        state.failed.push(version.to_owned());
    }
    state.save(&updates)?;
    // Copy the database backup first, so a failed copy changes nothing.
    let db = plan.data_dir.join("torflix.db");
    let restoring = plan.data_dir.join("torflix.db.restoring");
    let backup = backups_since(&plan.data_dir, pending.installed_ms);
    if let Some(backup) = &backup
        && let Err(e) = fs::copy(backup, &restoring)
    {
        let _ = fs::remove_file(&restoring);
        return Err(e.into());
    }
    let failed = sibling(&plan.install_dir, ".failed");
    remove(&failed);
    rename(&plan.install_dir, &failed)?;
    if let Err(e) = rename(&pending.previous, &plan.install_dir) {
        let _ = rename(&failed, &plan.install_dir);
        let _ = fs::remove_file(&restoring);
        return Err(e.into());
    }
    if let Some(backup) = backup {
        // The migrated database's journal goes aside with it, and both come
        // back with the failed version if the backup cannot take its place.
        let sides = ["-wal", "-shm"].map(|suffix| {
            let mut side = db.clone().into_os_string();
            side.push(suffix);
            let mut aside = side.clone();
            aside.push(".failed");
            (PathBuf::from(side), PathBuf::from(aside))
        });
        let mut moved = Vec::new();
        let mut result = Ok(());
        for (side, aside) in &sides {
            let _ = fs::remove_file(aside);
            match fs::rename(side, aside) {
                Ok(()) => moved.push((side, aside)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        if let Err(e) = result.and_then(|()| fs::rename(&restoring, &db)) {
            for (side, aside) in moved {
                let _ = fs::rename(aside, side);
            }
            let _ = fs::remove_file(&restoring);
            if rename(&plan.install_dir, &pending.previous).is_ok() {
                let _ = rename(&failed, &plan.install_dir);
            }
            return Err(e.into());
        }
        for (_, aside) in &sides {
            let _ = fs::remove_file(aside);
        }
        log_line(&plan.data_dir, &format!("restored {}", backup.display()));
    }
    state.pending = None;
    state.save(&updates)?;
    remove(&failed);
    Ok(())
}
