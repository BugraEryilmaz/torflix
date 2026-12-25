# CI builds and caches

Torflix supports Windows and macOS only. CI runs on pull requests (and by manual dispatch) on two self-hosted runners, one per platform:

| Runner | Machine | Labels | Folder |
| --- | --- | --- | --- |
| `DESKTOP-UO4FDLK` | Windows 11 desktop, RTX 4070 Ti | `self-hosted, Windows, X64` | `C:\torflix-runner` |
| `ic-parsa-lmc41` | M2 MacBook Air | `self-hosted, macOS, ARM64` | `~/torflix-runner` |
| `wsl` | Kali Linux in WSL 2 on the Windows desktop | `self-hosted, Linux, X64` | `~/torflix-runner` |

The Linux runner only builds the [watch sync server](sync-deploy.md) in the release workflow. Pull request CI stays on Windows and macOS.

They run as services under the owner's account, beside the Thiscord runners on the same machines: a Windows service `actions.runner.BugraEryilmaz-torflix.DESKTOP-UO4FDLK`, a launchd agent `actions.runner.BugraEryilmaz-torflix.ic-parsa-lmc41` and a systemd service `actions.runner.BugraEryilmaz-torflix.wsl`. The Linux runner works only while WSL is running on the desktop. Each runner service runs one job at a time.

Each platform job runs formatting (Windows only), Clippy with warnings denied, the workspace tests and a build, all `--locked`. macOS links Homebrew's upstream libmpv; Windows uses the libmpv development archive from [the playback probe](playback-probe.md), checked by SHA-256 and kept between jobs under `_work/torflix-tools`. Windows' built-in `tar` unpacks the `.7z`, so the runner needs no 7-Zip.

Windows keeps programs without a window on the efficiency cores of a processor that has them: on the desktop, 8 of its 24 logical processors, shared by CI, every agent's build and every test run, while the performance cores sleep. The console's own process waits there too, and each thread that starts in a program with a console waits for it. The desktop and torrent tests judge real torrent engines in seconds, so on Windows those two test programs ask for full speed as they start and, unless they print to a terminal, let go of their console ([`test_start.rs`](../crates/torrent/src/test_start.rs)). A test there that starts a console program must pass `CREATE_NO_WINDOW`, or a window opens over the owner's work.

The owner uses the desktop while all this runs, so it takes only what is free:

- `test_start.rs` also puts those two test programs at idle priority and keeps them off the first third of the processors (four of the desktop's eight performance cores). At normal priority, with every processor to use, the desktop suite made a program drawing 144 frames a second miss 37% of them and wake up to 30 ms late; now it misses 0.2% and wakes at most 9 ms late.
- Builds, lints and the other tests stay on the efficiency cores. A program in the foreground hardly notices them, but the owner's background programs run on those cores too and lost up to 62% of their work to a lint at the same priority. Beside a lint at idle priority they lose 2% at most. The Windows CI steps that run cargo and the build step of the release workflow therefore lower their shell to idle priority, which everything it starts inherits. Cargo has no setting for this, so start a local build that way yourself: `nice -n 19 cargo ...` in Git Bash, or `(Get-Process -Id $PID).PriorityClass = 'Idle'` first in PowerShell. Fewer jobs (`-j 8`) do not help: they still fill the eight efficiency cores.

The price is that these tests get too little processor when the computer is busy, and then miss their time limits. Beside programs that keep all 24 processors busy both suites fail. Run the job again then; do not raise the priority.

The repository is public, so fork pull requests from anyone outside the repository wait for approval before any workflow runs on these machines (repository setting: *Require approval for all external contributors*). Keep it that way while CI runs on personal machines.

## Development and worktrees

`.cargo/config.toml` sets `build.build-dir = "{cargo-cache-home}/torflix"`. Every clone and worktree on a machine therefore shares one intermediate directory: `%USERPROFILE%\.cargo\torflix` on Windows and `~/.cargo/torflix` on macOS. It holds compiled dependencies, build-script output and incremental state. Final executables stay in each checkout's `target`, so one worktree's build never replaces another's binary.

Cargo locks the shared directory while it builds, so concurrent builds in different worktrees wait for each other. If concurrent compilation is needed, set `CARGO_BUILD_BUILD_DIR` to one of a small fixed set of extra slots such as `~/.cargo/torflix-slot2` in that terminal. Reuse those slots instead of naming them after tasks or branches. Never point two checkouts at the same final `CARGO_TARGET_DIR`.

New worktrees inherit the setting from the repository. Branches created before it existed are covered on the Windows machine by `%USERPROFILE%\.t3\worktrees\torflix\.cargo\config.toml`, which holds the same `[build]` line; Cargo reads configuration from parent directories. Do not put it in a machine-wide `~/.cargo/config.toml`, which would affect unrelated projects.

An explicit `--target-dir` or `CARGO_TARGET_DIR` changes only the final output. Set `CARGO_BUILD_BUILD_DIR` too to isolate everything. `cargo clean` clears the shared directory for every checkout, so avoid routine clean builds.

## Persistent runner slots

The local [`cargo-cache`](../.github/actions/cargo-cache/action.yml) action detects `runner.environment == self-hosted` and points both `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR` at one persistent slot in the runner's `_work` folder, outside checkout cleanup: `_work/tc/<32-character hash>` on Windows (short, for MSVC and CMake paths) and `_work/torflix-cargo/<64-character hash>` on macOS. The hash covers repository, runner name, OS and architecture, not the PR, branch or job, so every PR reuses the same slot and Cargo handles invalidation. Each slot has a `torflix-cache.json` marker.

CI sets `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_DEV_DEBUG=0`: unchanged dependencies stay reusable without rustc's extra incremental state or debug info. Registry downloads and toolchains stay in the runner user's Cargo and rustup homes.

Set the repository variable `TORFLIX_DISABLE_LOCAL_CACHE=true` to fall back to `Swatinem/rust-cache` in the checkout's `target`, for example on an ephemeral runner.

Slots grow as toolchains and dependencies change. Check their size now and then, and after Rust upgrades. To reset one, stop that runner's service, delete the slot folder, and start the service again; the next job rebuilds from scratch.

## Setting up a runner again

Use the current [actions/runner](https://github.com/actions/runner/releases) release and verify its SHA-256 against the release notes. On Windows, avoid 2.339.0: its package ships a placeholder `System.ServiceProcess.ServiceController.dll` (40 KB instead of about 90 KB), so `--runasservice` fails with "ServiceController … is not applicable for other operating systems". 2.338.2 installs correctly.

- **Windows.** Extract the runner into `C:\torflix-runner`, then from an elevated PowerShell 7 run `pwsh -File C:\torflix-runner\install-service.ps1`. It gets a registration token with `gh`, registers the runner as `%COMPUTERNAME%` with labels `Windows,X64,windows-latest`, and installs the service under the current user, which asks for that account's Windows password. The service needs the user's rustup, Cargo and `gh` on its PATH, which is why it does not run as Network Service.
- **macOS.** Extract into `~/torflix-runner`, register with `./config.sh --unattended --url https://github.com/BugraEryilmaz/torflix --token <token> --name ic-parsa-lmc41 --labels macOS,ARM64,macos-latest --work _work`, copy `.path` and `.env` from the Thiscord runner so the service sees Homebrew and `~/.cargo/bin`, then `./svc.sh install && ./svc.sh start`. Homebrew `mpv` and `pwsh` must be installed.
- **Linux (WSL).** Install `musl-tools` and rustup. Extract into `~/torflix-runner`, register from a login shell (so `.path` includes `~/.cargo/bin`) with `./config.sh --unattended --url https://github.com/BugraEryilmaz/torflix --token <token> --name wsl --labels Linux,X64 --work _work`, then `sudo ./svc.sh install "$USER" && sudo ./svc.sh start`. WSL needs `systemd=true` in `/etc/wsl.conf`. The release job keeps its Cargo build directory in `_work/torflix-cargo/sync-server`.

Get the token with `gh api -X POST repos/BugraEryilmaz/torflix/actions/runners/registration-token --jq .token`; it expires after an hour.
