//! Installs a staged update, or restores the previous version, after
//! Torflix quits. Torflix copies this helper out of its own folder and
//! starts it with the path of a plan written beside it.
#![windows_subsystem = "windows"]

use std::path::PathBuf;
use std::process::ExitCode;

use torflix_update::install::{self, Plan};

fn main() -> ExitCode {
    let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return ExitCode::from(2);
    };
    let Some(plan) = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Plan>(&bytes).ok())
    else {
        return ExitCode::from(2);
    };
    let _ = std::fs::remove_file(&path);
    match install::run(&plan) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
