//! Updates end to end against a fake GitHub: checking, staging, installing,
//! confirming and rolling back.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ed25519_dalek::SigningKey;
use semver::Version;
use torflix_update::install::{self, Action, PackageInfo, Plan};
use torflix_update::manifest::{self, APP, CHANNEL, MANIFEST, SCHEMA, SIGNATURE};
use torflix_update::state::{self, Startup, State};
use torflix_update::{
    Asset, Available, Checked, Error, Manifest, Source, TARGET, TrustedKey, check, stage,
};

#[derive(Clone, Default)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Close the connection after this many body bytes.
    cut: Option<usize>,
}

fn ok(body: Vec<u8>) -> Reply {
    Reply {
        status: 200,
        body,
        ..Reply::default()
    }
}

/// Each request's path and lowercase headers.
type Seen = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;

/// A tiny HTTP server answering from a table of paths.
#[derive(Clone)]
struct Fake {
    url: String,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    seen: Seen,
}

impl Fake {
    fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Fake {
            url: format!("http://{}", listener.local_addr().unwrap()),
            routes: Arc::default(),
            seen: Arc::default(),
        };
        let server = fake.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                std::thread::spawn(move || server.answer(stream));
            }
        });
        fake
    }

    fn route(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.into(), reply);
    }

    fn requests(&self, path: &str) -> Vec<HashMap<String, String>> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, h)| h.clone())
            .collect()
    }

    fn answer(&self, mut stream: TcpStream) {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap_or(0) == 0 {
                return;
            }
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let mut lines = head.lines();
        let path = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/")
            .to_owned();
        let headers: HashMap<String, String> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        self.seen
            .lock()
            .unwrap()
            .push((path.clone(), headers.clone()));
        let mut reply = self
            .routes
            .lock()
            .unwrap()
            .get(&path)
            .cloned()
            .unwrap_or(Reply {
                status: 404,
                ..Reply::default()
            });
        let etag = reply
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("etag"))
            .map(|(_, v)| v.clone());
        if etag.is_some() && headers.get("if-none-match") == etag.as_ref() {
            reply.status = 304;
            reply.body.clear();
        }
        let mut extra = String::new();
        if let Some(start) = headers
            .get("range")
            .and_then(|r| r.strip_prefix("bytes="))
            .and_then(|r| r.strip_suffix('-'))
            .and_then(|s| s.parse::<usize>().ok())
            && reply.status == 200
        {
            let total = reply.body.len();
            reply.body = reply.body[start.min(total)..].to_vec();
            reply.status = 206;
            extra = format!("Content-Range: bytes {start}-{}/{total}\r\n", total - 1);
        }
        let mut out = format!(
            "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n{extra}",
            reply.status,
            reply.body.len()
        );
        for (k, v) in &reply.headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str("\r\n");
        let _ = stream.write_all(out.as_bytes());
        let body = match reply.cut {
            Some(cut) => &reply.body[..cut],
            None => &reply.body[..],
        };
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }
}

fn signer() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn trusted() -> Vec<TrustedKey> {
    vec![TrustedKey {
        id: "test".into(),
        key: signer().verifying_key(),
    }]
}

fn app_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Torflix.app"
    } else {
        "Torflix"
    }
}

/// The executable relative to the application folder.
fn exe() -> PathBuf {
    if cfg!(target_os = "macos") {
        Path::new("Contents").join("MacOS").join("torflix-desktop")
    } else {
        PathBuf::from("torflix-desktop.exe")
    }
}

fn info(dir: &Path) -> PackageInfo {
    serde_json::from_slice(&std::fs::read(install::marker(dir)).unwrap()).unwrap()
}

/// An application folder for `version` at `parent/<app>`.
fn app(parent: &Path, version: &str) -> PathBuf {
    let dir = parent.join(app_name());
    let exe = dir.join(exe());
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, format!("torflix {version}")).unwrap();
    let marker = install::marker(&dir);
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    let info = PackageInfo {
        app: APP.into(),
        version: version.into(),
        os: TARGET.os.into(),
        arch: TARGET.arch.into(),
    };
    std::fs::write(marker, serde_json::to_vec(&info).unwrap()).unwrap();
    dir
}

fn package_name(version: &str) -> String {
    format!(
        "torflix-{version}-{}-{}.{}",
        TARGET.os, TARGET.arch, TARGET.package
    )
}

/// The package for `version`, as bytes.
fn package(version: &str) -> Vec<u8> {
    let scratch = tempfile::tempdir().unwrap();
    let dir = app(scratch.path(), version);
    let out = scratch.path().join(package_name(version));
    install::pack(&dir, &out).unwrap();
    std::fs::read(out).unwrap()
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    torflix_update::hex(&sha2::Sha256::digest(bytes))
}

struct Release {
    version: String,
    package: Vec<u8>,
    asset: Asset,
    prerelease: bool,
    /// Sign with this key instead.
    signer: SigningKey,
}

impl Release {
    fn new(version: &str) -> Release {
        let package = package(version);
        Release {
            version: version.into(),
            asset: Asset {
                os: TARGET.os.into(),
                arch: TARGET.arch.into(),
                package: TARGET.package.into(),
                min_os: "any".into(),
                name: package_name(version),
                size: package.len() as u64,
                sha256: sha256(&package),
            },
            package,
            prerelease: false,
            signer: signer(),
        }
    }

    /// Publish it as the latest release.
    fn publish(&self, fake: &Fake) {
        let manifest = Manifest {
            schema: SCHEMA,
            app: APP.into(),
            version: self.version.clone(),
            channel: CHANNEL.into(),
            commit: "abc".into(),
            key_id: "test".into(),
            assets: vec![self.asset.clone()],
        };
        let bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let signature = manifest::sign(&bytes, &self.signer);
        let tag = format!("v{}", self.version);
        let download = |name: &str| format!("{}/download/{tag}/{name}", fake.url);
        let release = serde_json::json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": self.prerelease,
            "body": "What changed",
            "assets": [
                {"name": MANIFEST, "size": bytes.len(), "browser_download_url": download(MANIFEST)},
                {"name": SIGNATURE, "size": signature.len(), "browser_download_url": download(SIGNATURE)},
                {"name": self.asset.name, "size": self.package.len(), "browser_download_url": download(&self.asset.name)},
            ],
        });
        fake.route(
            "/repos/owner/torflix/releases/latest",
            Reply {
                status: 200,
                headers: vec![("ETag".into(), format!("\"{tag}\""))],
                body: serde_json::to_vec(&release).unwrap(),
                cut: None,
            },
        );
        fake.route(&format!("/download/{tag}/{MANIFEST}"), ok(bytes));
        fake.route(
            &format!("/download/{tag}/{SIGNATURE}"),
            ok(signature.into_bytes()),
        );
        fake.route(
            &format!("/download/{tag}/{}", self.asset.name),
            ok(self.package.clone()),
        );
    }
}

fn source(fake: &Fake) -> Source {
    Source {
        api: fake.url.clone(),
        repo: "owner/torflix".into(),
    }
}

fn check_now(fake: &Fake, current: &str) -> torflix_update::Result<Checked> {
    check(
        &check::client().unwrap(),
        &source(fake),
        &Version::parse(current).unwrap(),
        &TARGET,
        &trusted(),
        None,
        &[],
    )
    .map(|(checked, _)| checked)
}

fn available(fake: &Fake) -> Available {
    match check_now(fake, "1.0.0").unwrap() {
        Checked::Available(available) => *available,
        other => panic!("expected an update, got {other:?}"),
    }
}

fn plan(staged: &torflix_update::Staged, install_dir: &Path, data: &Path) -> Plan {
    Plan {
        action: Action::Install {
            package: staged.path.clone(),
            size: staged.size,
            sha256: staged.sha256.clone(),
            version: staged.version.clone(),
        },
        wait_pid: None,
        install_dir: install_dir.to_path_buf(),
        exe: exe(),
        data_dir: data.to_path_buf(),
        relaunch: false,
        args: Vec::new(),
    }
}

#[test]
fn a_signed_release_installs_and_the_previous_version_goes_once_confirmed() {
    let fake = Fake::start();
    Release::new("1.1.0").publish(&fake);
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let current = app(&root.path().join("apps"), "1.0.0");
    assert_eq!(
        install::installation(&current.join(exe())).unwrap().dir,
        current
    );

    let found = available(&fake);
    assert_eq!(
        (found.version.as_str(), found.notes.as_str()),
        ("1.1.0", "What changed")
    );
    let staged = stage(
        &check::client().unwrap(),
        &found,
        &data.join("updates").join("staged"),
        u64::MAX,
        &mut |_| true,
    )
    .unwrap();
    install::run(&plan(&staged, &current, &data)).unwrap();

    assert_eq!(info(&current).version, "1.1.0");
    assert_eq!(
        std::fs::read_to_string(current.join(exe())).unwrap(),
        "torflix 1.1.0"
    );
    assert!(
        !staged.path.exists(),
        "the package is removed once installed"
    );
    let pending = State::load(&data.join("updates")).pending.unwrap();
    assert_eq!(info(&pending.previous).version, "1.0.0");

    // A start in the tray draws nothing, so it neither counts nor confirms.
    assert!(!state::on_trial(&data, "1.0.0"));
    for _ in 0..=state::MAX_TRIES {
        assert!(state::on_trial(&data, "1.1.0"));
    }
    assert_eq!(
        state::startup(&data, "1.1.0", &[]),
        Startup::Trial {
            version: "1.1.0".into()
        }
    );
    state::confirm(&data).unwrap();
    assert!(!pending.previous.exists());
    assert_eq!(state::startup(&data, "1.1.0", &[]), Startup::Normal);
}

#[test]
fn a_version_that_keeps_failing_to_start_is_rolled_back_with_its_database() {
    let fake = Fake::start();
    Release::new("1.1.0").publish(&fake);
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let current = app(&root.path().join("apps"), "1.0.0");
    // A backup from an earlier upgrade must not be restored.
    let ancient = data.join("torflix.db.v3.bak");
    std::fs::write(&ancient, "schema 3").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&ancient)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(86_400))
        .unwrap();

    let staged = stage(
        &check::client().unwrap(),
        &available(&fake),
        &data.join("updates").join("staged"),
        u64::MAX,
        &mut |_| true,
    )
    .unwrap();
    install::run(&plan(&staged, &current, &data)).unwrap();
    // The new version backs up schema 4, migrates, then fails to start.
    std::fs::write(data.join("torflix.db.v4.bak"), "schema 4").unwrap();
    std::fs::write(data.join("torflix.db"), "schema 5").unwrap();
    for _ in 0..state::MAX_TRIES {
        assert!(matches!(
            state::startup(&data, "1.1.0", &[]),
            Startup::Trial { .. }
        ));
    }
    let args = vec![
        "--data-dir".to_string(),
        data.to_string_lossy().into_owned(),
    ];
    let Startup::Recover(mut recovery) = state::startup(&data, "1.1.0", &args) else {
        panic!("expected a rollback");
    };
    assert!(
        recovery.relaunch && recovery.args == args,
        "the previous version starts as this one did"
    );
    recovery.wait_pid = None;
    recovery.relaunch = false;
    install::run(&recovery).unwrap();

    assert_eq!(info(&current).version, "1.0.0");
    assert_eq!(
        std::fs::read_to_string(data.join("torflix.db")).unwrap(),
        "schema 4"
    );
    let state = State::load(&data.join("updates"));
    assert_eq!(state.pending, None);
    assert_eq!(state.failed, vec!["1.1.0".to_string()]);
    // The failed version is not offered again.
    let (checked, _) = check(
        &check::client().unwrap(),
        &source(&fake),
        &Version::parse("1.0.0").unwrap(),
        &TARGET,
        &trusted(),
        None,
        &state.failed,
    )
    .unwrap();
    assert_eq!(checked, Checked::UpToDate);
}

#[test]
fn releases_that_are_unsigned_foreign_or_not_newer_are_not_offered() {
    let fake = Fake::start();
    let rejected = |fake: &Fake| matches!(check_now(fake, "1.0.0"), Err(Error::Rejected(_)));

    let mut forged = Release::new("1.1.0");
    forged.signer = SigningKey::from_bytes(&[8; 32]);
    forged.publish(&fake);
    assert!(rejected(&fake), "a signature by another key");

    let mut foreign = Release::new("1.1.0");
    foreign.asset.os = if TARGET.os == "windows" {
        "macos"
    } else {
        "windows"
    }
    .into();
    foreign.publish(&fake);
    assert!(rejected(&fake), "no package for this computer");

    let mut wrong_size = Release::new("1.1.0");
    wrong_size.asset.size += 1;
    wrong_size.publish(&fake);
    assert!(rejected(&fake), "the published file is not the manifest's");

    let release = Release::new("1.1.0");
    release.publish(&fake);
    assert!(
        matches!(
            check(
                &check::client().unwrap(),
                &source(&fake),
                &Version::parse("1.0.0").unwrap(),
                &TARGET,
                &[],
                None,
                &[],
            ),
            Err(Error::Rejected(_))
        ),
        "a build without keys trusts nothing"
    );
    assert_eq!(check_now(&fake, "1.1.0").unwrap(), Checked::UpToDate);
    assert_eq!(
        check_now(&fake, "2.0.0").unwrap(),
        Checked::UpToDate,
        "no downgrade"
    );

    let mut beta = Release::new("1.2.0");
    beta.prerelease = true;
    beta.publish(&fake);
    assert_eq!(check_now(&fake, "1.0.0").unwrap(), Checked::UpToDate);
}

#[test]
fn a_tampered_package_is_discarded_and_never_installed() {
    let fake = Fake::start();
    let release = Release::new("1.1.0");
    release.publish(&fake);
    let mut tampered = release.package.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    fake.route(
        &format!("/download/v1.1.0/{}", release.asset.name),
        ok(tampered),
    );
    let root = tempfile::tempdir().unwrap();
    let staging = root.path().join("staged");
    let found = available(&fake);
    let staged = stage(
        &check::client().unwrap(),
        &found,
        &staging,
        u64::MAX,
        &mut |_| true,
    );
    assert!(matches!(staged, Err(Error::Damaged(_))));
    let left: Vec<_> = std::fs::read_dir(staging.join("1.1.0")).unwrap().collect();
    assert!(left.is_empty(), "nothing damaged is kept");

    // A staged package changed before the helper runs is refused too.
    fake.route(
        &format!("/download/v1.1.0/{}", release.asset.name),
        ok(release.package.clone()),
    );
    let staged = stage(
        &check::client().unwrap(),
        &found,
        &staging,
        u64::MAX,
        &mut |_| true,
    )
    .unwrap();
    let mut bytes = std::fs::read(&staged.path).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(&staged.path, bytes).unwrap();
    let data = root.path().join("data");
    let current = app(&root.path().join("apps"), "1.0.0");
    assert!(matches!(
        install::run(&plan(&staged, &current, &data)),
        Err(Error::Damaged(_))
    ));
    assert_eq!(info(&current).version, "1.0.0");
    assert_eq!(State::load(&data.join("updates")).pending, None);
}

#[test]
fn an_interrupted_download_resumes_where_it_stopped() {
    let fake = Fake::start();
    let release = Release::new("1.1.0");
    release.publish(&fake);
    let path = format!("/download/v1.1.0/{}", release.asset.name);
    let half = release.package.len() / 2;
    fake.route(
        &path,
        Reply {
            cut: Some(half),
            ..ok(release.package.clone())
        },
    );
    let root = tempfile::tempdir().unwrap();
    let found = available(&fake);
    let http = check::client().unwrap();
    assert!(matches!(
        stage(&http, &found, root.path(), u64::MAX, &mut |_| true),
        Err(Error::Offline(_))
    ));
    fake.route(&path, ok(release.package.clone()));
    let staged = stage(&http, &found, root.path(), u64::MAX, &mut |_| true).unwrap();
    assert_eq!(std::fs::read(&staged.path).unwrap(), release.package);
    let requests = fake.requests(&path);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].get("range"), Some(&format!("bytes={half}-")));
}

#[test]
fn too_little_space_is_reported_before_downloading() {
    let fake = Fake::start();
    let release = Release::new("1.1.0");
    release.publish(&fake);
    let root = tempfile::tempdir().unwrap();
    let found = available(&fake);
    let staged = stage(
        &check::client().unwrap(),
        &found,
        root.path(),
        1 << 20,
        &mut |_| true,
    );
    assert!(matches!(
        staged,
        Err(Error::NoSpace {
            free: 1_048_576,
            ..
        })
    ));
    assert!(
        fake.requests(&format!("/download/v1.1.0/{}", release.asset.name))
            .is_empty()
    );
}

#[test]
fn rate_limits_and_unchanged_releases_wait() {
    let fake = Fake::start();
    let latest = "/repos/owner/torflix/releases/latest";
    fake.route(
        latest,
        Reply {
            status: 429,
            headers: vec![("Retry-After".into(), "30".into())],
            ..Reply::default()
        },
    );
    assert_eq!(check_now(&fake, "1.0.0"), Err(Error::RateLimited(30)));
    let reset = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    fake.route(
        latest,
        Reply {
            status: 403,
            headers: vec![
                ("X-RateLimit-Remaining".into(), "0".into()),
                ("X-RateLimit-Reset".into(), reset.to_string()),
            ],
            ..Reply::default()
        },
    );
    assert!(matches!(
        check_now(&fake, "1.0.0"),
        Err(Error::RateLimited(seconds)) if (590..=600).contains(&seconds)
    ));

    Release::new("1.1.0").publish(&fake);
    let http = check::client().unwrap();
    let current = Version::parse("1.0.0").unwrap();
    let (_, etag) = check(
        &http,
        &source(&fake),
        &current,
        &TARGET,
        &trusted(),
        None,
        &[],
    )
    .unwrap();
    let (checked, again) = check(
        &http,
        &source(&fake),
        &current,
        &TARGET,
        &trusted(),
        etag.as_deref(),
        &[],
    )
    .unwrap();
    assert_eq!(checked, Checked::Unchanged);
    assert_eq!(again, etag);
}

#[test]
fn packages_cannot_write_outside_their_folder_and_dev_builds_are_not_replaced() {
    let root = tempfile::tempdir().unwrap();
    let evil = root.path().join("evil.zip");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&evil).unwrap());
    writer
        .start_file(
            "Torflix/../../escaped.txt",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    writer.write_all(b"x").unwrap();
    writer.finish().unwrap();
    assert!(matches!(
        install::unpack(&evil, &root.path().join("out")),
        Err(Error::Rejected(_))
    ));
    assert!(!root.path().join("escaped.txt").exists());

    let dev = root
        .path()
        .join("target")
        .join("debug")
        .join("torflix-desktop.exe");
    std::fs::create_dir_all(dev.parent().unwrap()).unwrap();
    assert!(matches!(
        install::installation(&dev),
        Err(Error::Rejected(_))
    ));
}

#[test]
fn data_in_the_folders_the_helper_replaces_is_noticed() {
    let root = tempfile::tempdir().unwrap();
    let dir = app(root.path(), "1.0.0");
    let installation = install::installation(&dir.join(exe())).unwrap();
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    for inside in [
        dir.join("data"),
        root.path().join(format!("{name}.previous")).join("data"),
        root.path().join(format!("{name}.new")),
    ] {
        assert!(install::managed(&installation, &inside), "{inside:?}");
    }
    // Spelled another way, the same folder.
    let dotted = root.path().join("x").join("..").join(&name).join("data");
    std::fs::create_dir_all(&dotted).unwrap();
    assert!(install::managed(&installation, &dotted));
    assert!(!install::managed(&installation, &root.path().join("data")));
    assert!(!install::managed(
        &installation,
        &root.path().join(format!("{name}-data"))
    ));
}
