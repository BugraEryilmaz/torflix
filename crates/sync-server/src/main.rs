//! `torflix-sync`: the watch-sync service and its operator commands.
//!
//! ```text
//! torflix-sync serve --data DIR [--listen 127.0.0.1:8650] [--max-spaces 50]
//! torflix-sync create-space --data DIR NAME   a space and its first invitation
//! torflix-sync invite --data DIR SPACE        another invitation, valid 24 hours
//! torflix-sync spaces --data DIR              spaces, devices, records and last use
//! torflix-sync delete-space --data DIR SPACE  delete a space nobody uses
//! torflix-sync backup --data DIR FILE         a consistent copy, while it runs
//! ```

use std::path::PathBuf;

use anyhow::{Result, anyhow};
use torflix_sync_server as server;

const USAGE: &str =
    "usage: torflix-sync serve|create-space|invite|spaces|delete-space|backup --data DIR [...]";

fn main() {
    if let Err(e) = run() {
        eprintln!("torflix-sync: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or_else(|| anyhow!(USAGE))?;
    let mut data = None;
    let mut listen = "127.0.0.1:8650".to_owned();
    let mut limits = server::Limits::default();
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data" => data = Some(PathBuf::from(args.next().ok_or_else(|| anyhow!(USAGE))?)),
            "--listen" => listen = args.next().ok_or_else(|| anyhow!(USAGE))?,
            "--max-spaces" => {
                let spaces = args.next().ok_or_else(|| anyhow!(USAGE))?;
                limits.spaces = spaces
                    .parse()
                    .map_err(|_| anyhow!("--max-spaces takes a number, not {spaces}"))?;
            }
            _ if arg.starts_with("--") => return Err(anyhow!("Unexpected option {arg}")),
            _ => rest.push(arg),
        }
    }
    let data = data.ok_or_else(|| anyhow!("--data is required"))?;
    std::fs::create_dir_all(&data)?;
    let mut conn = server::open(&data.join("sync.db"))?;
    match (command.as_str(), rest.as_slice()) {
        ("serve", []) => serve(conn, &listen, limits),
        ("create-space", [name]) => {
            let (space, invitation) = server::create_space(&mut conn, name)?;
            println!("space {space}");
            println!(
                "invitation {} (valid 24 hours, single use)",
                invitation.code
            );
            Ok(())
        }
        ("invite", [space]) => {
            let invitation = server::invite(&mut conn, space)?;
            println!(
                "invitation {} (valid 24 hours, single use)",
                invitation.code
            );
            Ok(())
        }
        ("spaces", []) => {
            for space in server::spaces(&conn)? {
                let seen = match space.last_seen_ms {
                    Some(at) => {
                        let days = (server::now_ms() - at).max(0) / 86_400_000;
                        format!("last used {days} days ago")
                    }
                    None => "never used".into(),
                };
                println!(
                    "{}  {}  {} devices  {} records  {seen}",
                    space.id, space.name, space.devices, space.records
                );
            }
            Ok(())
        }
        ("delete-space", [space]) => {
            server::remove_space(&conn, space)?;
            println!("deleted {space}");
            Ok(())
        }
        ("backup", [file]) => {
            server::backup(&conn, &PathBuf::from(file))?;
            println!("backed up to {file}");
            Ok(())
        }
        _ => Err(anyhow!(USAGE)),
    }
}

fn serve(conn: rusqlite::Connection, listen: &str, limits: server::Limits) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(listen).await?;
        eprintln!("torflix-sync listening on {listen}");
        let service = server::Service::new(conn, limits);
        server::serve(listener, service, shutdown()).await
    })
}

/// Ctrl-C, or SIGTERM from the service manager.
async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("a SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    eprintln!("torflix-sync stopping");
}
