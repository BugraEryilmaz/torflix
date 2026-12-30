# Agent notes

## Platforms

- Torflix targets Windows and macOS, and an iPhone app is being built in `ios/` (see [docs/iphone.md](docs/iphone.md)). The iPhone app is sideloaded with a free Apple account: no paid entitlements and no app extensions. The repository is public, so keep Apple IDs, team IDs, device IDs, certificates and provisioning profiles out of it. Linux is dropped for now; do not add Linux code paths, dependencies, CI jobs or docs. `crates/desktop` refuses to compile elsewhere. The one exception is the `torflix-sync` server: the release workflow builds it for x86_64 Linux on a self-hosted Linux runner, and `tools/sync-server` installs it on a Linux server. Keep that to the server.
- Rust is pinned in `rust-toolchain.toml`; commit `Cargo.lock` and build with `--locked` in CI.

## Builds and CI

- `.cargo/config.toml` shares intermediate build output across every checkout in `~/.cargo/torflix`. Reuse it; do not create per-task or per-branch target or build directories, and avoid `cargo clean`. For parallel builds use a fixed extra slot as described in [docs/ci.md](docs/ci.md).
- CI runs on the owner's own machines as self-hosted runners: the Windows desktop and the MacBook Air. Keep both platform jobs in `.github/workflows/ci.yml` passing when changing build requirements. See [docs/ci.md](docs/ci.md).
- On the Windows desktop start every cargo build, lint and test at idle priority (`nice -n 19 cargo ...` in Git Bash), so that it yields to the owner's programs. CI does so by itself.

## Testing without getting in the way

The owner uses these machines while agents work.

- Run tests in the background without taking control of the computer whenever possible: headless tests (GPUI's test platform), command-line tools and logs. Do not steal focus, bring windows to the foreground, send keystrokes or mouse input, or change display, audio or system settings.
- If a test needs to take control of the computer, or needs the owner not to touch it while it runs, ask first and wait for a yes. This includes live display checks, screen recordings and anything that opens a window over their work.

## The Mac

- The owner's M2 MacBook Air (the macOS reference system, and the macOS CI runner) is usually reachable through T3 Connect as the linked environment "sysadmin's MacBook Air". Use it when a change needs testing on macOS. If T3 has no torflix project there yet, clone one through T3 rather than reusing someone else's scratch checkout.
- It usually sits with the screen closed and brightness at 0. That can make HDR read wrong, for example no EDR headroom. Ignore HDR oddities there unless the test is about HDR; in that case ask the owner to turn the brightness up before measuring.
- The testing rules above apply on the Mac too.
