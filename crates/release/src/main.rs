//! Release tooling for the release workflow and for maintainers.
//!
//! ```text
//! torflix-release keygen --id ID --secret-out FILE
//! torflix-release icons [--svg assets/torflix.svg] [--out assets]
//! torflix-release bundle --version V --bin DIR --mpv DIR --yt-dlp DIR --icon FILE --out DIR
//! torflix-release manifest --version V --commit SHA --key-id ID --dir DIR
//! torflix-release verify --version V --dir DIR --keys ID:HEX[,...]
//! ```
//!
//! `manifest` signs with the hex secret in `TORFLIX_UPDATE_SIGNING_KEY`.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use semver::Version;
use torflix_update::install::{self, PackageInfo};
use torflix_update::manifest::{self, APP, CHANNEL, MANIFEST, SCHEMA, SIGNATURE};
use torflix_update::{Asset, Manifest, TARGET, file_sha256, hex};

type Result<T> = std::result::Result<T, String>;

fn main() {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let mut options = BTreeMap::new();
    while let Some(name) = args.next() {
        let Some(name) = name.strip_prefix("--") else {
            fail(format!("unexpected argument {name}"));
        };
        let value = args
            .next()
            .unwrap_or_else(|| fail(format!("--{name} takes a value")));
        options.insert(name.to_owned(), value);
    }
    let option = |name: &str| -> String {
        options
            .get(name)
            .cloned()
            .unwrap_or_else(|| fail(format!("{command} needs --{name}")))
    };
    let result = match command.as_str() {
        "keygen" => keygen(&option("id"), Path::new(&option("secret-out"))),
        "icons" => icons(
            Path::new(
                options
                    .get("svg")
                    .map_or("assets/torflix.svg", |s| s.as_str()),
            ),
            Path::new(options.get("out").map_or("assets", |s| s.as_str())),
        ),
        "bundle" => bundle(
            &version(&option("version")),
            Path::new(&option("bin")),
            Path::new(&option("mpv")),
            Path::new(&option("yt-dlp")),
            Path::new(&option("icon")),
            Path::new(&option("out")),
        )
        .map(|package| println!("{}", package.display())),
        "manifest" => write_manifest(
            &version(&option("version")),
            &option("commit"),
            &option("key-id"),
            Path::new(&option("dir")),
        ),
        "verify" => verify(
            &version(&option("version")),
            Path::new(&option("dir")),
            &option("keys"),
        ),
        _ => fail("usage: torflix-release keygen|icons|bundle|manifest|verify [--option value]..."),
    };
    if let Err(e) = result {
        fail(e);
    }
}

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("torflix-release: {message}");
    std::process::exit(1);
}

fn version(text: &str) -> Version {
    let version = Version::parse(text.trim_start_matches('v'))
        .unwrap_or_else(|e| fail(format!("{text} is not a version: {e}")));
    if !version.pre.is_empty() || !version.build.is_empty() {
        fail(format!("{version} is not a stable version"));
    }
    version
}

/// A new signing key. The secret goes to a file, never to the output.
fn keygen(id: &str, secret_out: &Path) -> Result<()> {
    if secret_out.exists() {
        return Err(format!("{} exists", secret_out.display()));
    }
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| e.to_string())?;
    let key = ed25519_dalek::SigningKey::from_bytes(&seed);
    fs::write(secret_out, hex(&seed)).map_err(|e| e.to_string())?;
    println!("{id}:{}", hex(key.verifying_key().as_bytes()));
    Ok(())
}

/// Straight RGBA of the SVG at `size` pixels.
fn render(tree: &resvg::usvg::Tree, size: u32) -> Vec<u8> {
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size).expect("a size above zero");
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

/// `torflix.ico` for Windows and `torflix.icns` for macOS from the SVG.
fn icons(svg: &Path, out: &Path) -> Result<()> {
    let data = fs::read(svg).map_err(|e| format!("{}: {e}", svg.display()))?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default())
        .map_err(|e| e.to_string())?;
    let mut ico = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let image = ico::IconImage::from_rgba_data(size, size, render(&tree, size));
        ico.add_entry(ico::IconDirEntry::encode(&image).map_err(|e| e.to_string())?);
    }
    let file = fs::File::create(out.join("torflix.ico")).map_err(|e| e.to_string())?;
    ico.write(file).map_err(|e| e.to_string())?;
    let mut icns = icns::IconFamily::new();
    for size in [16, 32, 64, 128, 256, 512, 1024] {
        let image =
            icns::Image::from_data(icns::PixelFormat::RGBA, size, size, render(&tree, size))
                .map_err(|e| e.to_string())?;
        icns.add_icon(&image).map_err(|e| e.to_string())?;
    }
    let file = fs::File::create(out.join("torflix.icns")).map_err(|e| e.to_string())?;
    icns.write(file).map_err(|e| e.to_string())?;
    Ok(())
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("cannot copy {}: {e}", from.display()))
}

/// Copy the folder `from`, and all it holds, to `to`.
fn copy_folder(from: &Path, to: &Path) -> Result<()> {
    let entries = fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        if path.is_dir() {
            copy_folder(&path, &target)?;
        } else {
            copy(&path, &target)?;
        }
    }
    Ok(())
}

fn run(command: &mut Command) -> Result<String> {
    let output = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{command:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Torflix's licence, shipped in every package.
const LICENCE: &str = include_str!("../../../LICENSE");

fn package_name(version: &Version) -> String {
    format!(
        "torflix-{version}-{}-{}.{}",
        TARGET.os, TARGET.arch, TARGET.package
    )
}

/// Assemble the application folder for this platform from the built
/// binaries, libmpv and yt-dlp, then pack it. Returns the package's path.
fn bundle(
    version: &Version,
    bin: &Path,
    mpv: &Path,
    yt_dlp: &Path,
    icon: &Path,
    out: &Path,
) -> Result<PathBuf> {
    let app = out.join(if cfg!(target_os = "macos") {
        "Torflix.app"
    } else {
        "Torflix"
    });
    if app.exists() {
        fs::remove_dir_all(&app).map_err(|e| e.to_string())?;
    }
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let desktop = format!("torflix-desktop{exe}");
    let binaries = if cfg!(target_os = "macos") {
        app.join("Contents").join("MacOS")
    } else {
        app.clone()
    };
    copy(&bin.join(&desktop), &binaries.join(&desktop))?;
    copy(&bin.join(install::HELPER), &install::helper(&app))?;
    let info = PackageInfo {
        app: APP.into(),
        version: version.to_string(),
        os: TARGET.os.into(),
        arch: TARGET.arch.into(),
    };
    let marker = install::marker(&app);
    fs::create_dir_all(marker.parent().expect("a folder")).map_err(|e| e.to_string())?;
    fs::write(
        &marker,
        serde_json::to_vec_pretty(&info).expect("serializes"),
    )
    .map_err(|e| e.to_string())?;
    let licence = if cfg!(target_os = "macos") {
        app.join("Contents").join("Resources").join("LICENSE.txt")
    } else {
        app.join("LICENSE.txt")
    };
    fs::create_dir_all(licence.parent().expect("a folder")).map_err(|e| e.to_string())?;
    fs::write(&licence, LICENCE).map_err(|e| e.to_string())?;
    // Beside the licence, with the licences of all it holds inside it.
    let fetcher = licence.parent().expect("a folder").join("yt-dlp");
    copy_folder(yt_dlp, &fetcher)?;
    if cfg!(target_os = "macos") {
        let contents = app.join("Contents");
        copy(icon, &contents.join("Resources").join("torflix.icns"))?;
        fs::write(contents.join("Info.plist"), info_plist(version)).map_err(|e| e.to_string())?;
        bundle_dylibs(
            &binaries.join(&desktop),
            &[MOLTENVK],
            mpv,
            &contents.join("Frameworks"),
        )?;
        let icd = contents.join("Resources").join("vulkan").join("icd.d");
        fs::create_dir_all(&icd).map_err(|e| e.to_string())?;
        fs::write(icd.join("MoltenVK_icd.json"), moltenvk_icd()).map_err(|e| e.to_string())?;
        for binary in [binaries.join(&desktop), install::helper(&app)] {
            run(Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(binary))?;
        }
        run(Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&app))?;
    } else {
        copy(&mpv.join("libmpv-2.dll"), &app.join("libmpv-2.dll"))?;
    }
    let package = out.join(package_name(version));
    install::pack(&app, &package).map_err(|e| e.to_string())?;
    Ok(package)
}

fn info_plist(version: &Version) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Torflix</string>
    <key>CFBundleDisplayName</key><string>Torflix</string>
    <key>CFBundleIdentifier</key><string>io.github.bugraeryilmaz.torflix</string>
    <key>CFBundleExecutable</key><string>torflix-desktop</string>
    <key>CFBundleIconFile</key><string>torflix</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>{version}</string>
    <key>CFBundleVersion</key><string>{version}</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.entertainment</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    )
}

/// The libraries a Mach-O file loads, as written in it.
fn linked(file: &Path) -> Result<Vec<String>> {
    let listing = run(Command::new("otool").arg("-L").arg(file))?;
    Ok(listing
        .lines()
        .skip(1)
        .filter_map(|line| line.trim().split(" (compatibility").next())
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The Vulkan driver libmpv's `macvk` context uses. The Vulkan loader opens
/// it at run time through an ICD manifest, so nothing links it.
const MOLTENVK: &str = "libMoltenVK.dylib";

/// The ICD manifest for the bundled MoltenVK. The Vulkan loader looks in the
/// app's `Contents/Resources/vulkan/icd.d` first; the path is relative to
/// this file.
fn moltenvk_icd() -> String {
    format!(
        r#"{{
    "file_format_version": "1.0.0",
    "ICD": {{
        "library_path": "../../../Frameworks/{MOLTENVK}",
        "api_version": "1.4.0",
        "is_portability_driver": true
    }}
}}
"#
    )
}

/// Copy `source` into `frameworks` as `library`, writable and named for
/// its new place. Returns the copy and the folder the original was in.
fn adopt(source: &Path, library: &str, frameworks: &Path) -> Result<(PathBuf, Option<PathBuf>)> {
    let target = frameworks.join(library);
    let real = fs::canonicalize(source).map_err(|e| format!("{}: {e}", source.display()))?;
    copy(&real, &target)?;
    let mut permissions = fs::metadata(&target)
        .map_err(|e| e.to_string())?
        .permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&target, permissions).map_err(|e| e.to_string())?;
    run(Command::new("install_name_tool")
        .arg("-id")
        .arg(format!("@executable_path/../Frameworks/{library}"))
        .arg(&target))?;
    Ok((target, real.parent().map(Path::to_path_buf)))
}

/// Copy every non-system library `exe` loads, directly or not, and the
/// libraries in `opened` that are only opened at run time, into
/// `frameworks`, and point each reference at the copy.
fn bundle_dylibs(exe: &Path, opened: &[&str], mpv: &Path, frameworks: &Path) -> Result<()> {
    fs::create_dir_all(frameworks).map_err(|e| e.to_string())?;
    let search = [
        mpv.to_path_buf(),
        PathBuf::from("/opt/homebrew/lib"),
        PathBuf::from("/usr/local/lib"),
    ];
    // (file in the bundle, the folder its original came from)
    let mut queue = VecDeque::from([(exe.to_path_buf(), exe.parent().map(Path::to_path_buf))]);
    let mut copied = BTreeMap::<String, ()>::new();
    for &library in opened {
        let source = search
            .iter()
            .map(|dir| dir.join(library))
            .find(|candidate| candidate.exists())
            .ok_or_else(|| format!("cannot find {library}"))?;
        copied.insert(library.to_owned(), ());
        queue.push_back(adopt(&source, library, frameworks)?);
    }
    while let Some((file, origin)) = queue.pop_front() {
        let is_library = file.extension().is_some_and(|e| e == "dylib");
        let name = |path: &str| {
            Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let mut changes = Vec::new();
        for path in linked(&file)? {
            if path.starts_with("/usr/lib/") || path.starts_with("/System/") {
                continue;
            }
            let library = name(&path);
            if is_library && library == name(&file.to_string_lossy()) {
                // Its own install name.
                continue;
            }
            // Relative names, and absolute ones moved since linking, are
            // looked up beside the loader and in the library folders.
            let source = if !path.starts_with('@') && Path::new(&path).exists() {
                PathBuf::from(&path)
            } else {
                origin
                    .iter()
                    .chain(search.iter())
                    .map(|dir| dir.join(&library))
                    .find(|candidate| candidate.exists())
                    .ok_or_else(|| format!("cannot find {path}, which {} loads", file.display()))?
            };
            if copied.insert(library.clone(), ()).is_none() {
                queue.push_back(adopt(&source, &library, frameworks)?);
            }
            changes.push((path, format!("@executable_path/../Frameworks/{library}")));
        }
        if !changes.is_empty() {
            let mut command = Command::new("install_name_tool");
            for (from, to) in &changes {
                command.arg("-change").arg(from).arg(to);
            }
            run(command.arg(&file))?;
        }
        if is_library {
            run(Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&file))?;
        }
    }
    Ok(())
}

/// The packages for `version` in `dir`, by name.
fn packages(version: &Version, dir: &Path) -> Result<Vec<Asset>> {
    let prefix = format!("torflix-{version}-");
    let mut assets = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let (target, package) = if let Some(t) = rest.strip_suffix(".zip") {
            (t, "zip")
        } else if let Some(t) = rest.strip_suffix(".tar.gz") {
            (t, "tar.gz")
        } else {
            continue;
        };
        let Some((os, arch)) = target.split_once('-') else {
            continue;
        };
        let min_os = match os {
            "windows" => "Windows 10",
            "macos" => "macOS 13",
            _ => return Err(format!("{name} is for an unsupported system")),
        };
        let path = entry.path();
        assets.push(Asset {
            os: os.into(),
            arch: arch.into(),
            package: package.into(),
            min_os: min_os.into(),
            size: fs::metadata(&path).map_err(|e| e.to_string())?.len(),
            sha256: file_sha256(&path).map_err(|e| e.to_string())?,
            name,
        });
    }
    assets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(assets)
}

/// Write and sign the manifest of the packages in `dir`.
fn write_manifest(version: &Version, commit: &str, key_id: &str, dir: &Path) -> Result<()> {
    let secret = std::env::var("TORFLIX_UPDATE_SIGNING_KEY")
        .map_err(|_| "TORFLIX_UPDATE_SIGNING_KEY is not set".to_owned())?;
    let key = manifest::signing_key(&secret)?;
    let assets = packages(version, dir)?;
    for (os, arch) in [("windows", "x86_64"), ("macos", "aarch64")] {
        if !assets.iter().any(|a| a.os == os && a.arch == arch) {
            return Err(format!("no package for {os} {arch} in {}", dir.display()));
        }
    }
    let manifest = Manifest {
        schema: SCHEMA,
        app: APP.into(),
        version: version.to_string(),
        channel: CHANNEL.into(),
        commit: commit.into(),
        key_id: key_id.into(),
        assets,
    };
    let bytes = serde_json::to_vec_pretty(&manifest).expect("serializes");
    fs::write(dir.join(MANIFEST), &bytes).map_err(|e| e.to_string())?;
    fs::write(dir.join(SIGNATURE), manifest::sign(&bytes, &key)).map_err(|e| e.to_string())?;
    Ok(())
}

/// Check a release folder as the app would: the signature, the version and
/// every package's size and digest.
fn verify(version: &Version, dir: &Path, keys: &str) -> Result<()> {
    let keys = manifest::parse_keys(keys)?;
    let bytes = fs::read(dir.join(MANIFEST)).map_err(|e| e.to_string())?;
    let signature = fs::read_to_string(dir.join(SIGNATURE)).map_err(|e| e.to_string())?;
    let manifest = manifest::verify(&bytes, &signature, &keys).map_err(|e| e.to_string())?;
    if manifest.version != version.to_string() {
        return Err(format!("the manifest is for {}", manifest.version));
    }
    for asset in &manifest.assets {
        let path = dir.join(&asset.name);
        let size = fs::metadata(&path)
            .map_err(|e| format!("{}: {e}", asset.name))?
            .len();
        if size != asset.size || file_sha256(&path).map_err(|e| e.to_string())? != asset.sha256 {
            return Err(format!("{} does not match the manifest", asset.name));
        }
        println!("{} ok", asset.name);
    }
    Ok(())
}
