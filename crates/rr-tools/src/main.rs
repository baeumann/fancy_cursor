//! Release helper: packages the built programs and checks release tags.  Used by CI and by hand:
//!
//! ```text
//! cargo build --release --workspace
//! cargo run --release -p rr-tools -- package
//! ```

mod archive;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use archive::Entry;
use sha2::{Digest, Sha256};

const NAME: &str = "RubberRingFollower";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Add-on folder (also its id) and program.
const ADDONS: [(&str, &str); 6] = [
    ("addon-orbit", "RubberRingAddonOrbit"),
    ("audio-visualizer", "RubberRingAudioVisualizer"),
    ("obs-companion", "RubberRingOBSCompanion"),
    ("scheduler", "RubberRingScheduler"),
    ("twitch-alerts", "RubberRingTwitchAddon"),
    ("twitch-chat", "RubberRingTwitchChat"),
];
/// Repository files that go into every archive: source path, name in the archive.
const DOCUMENTS: [(&str, &str); 3] = [
    ("README.md", "README.md"),
    ("CHANGELOG.md", "CHANGELOG.md"),
    ("crates/rr-render/assets/OFL.txt", "FONT-LICENSE.txt"),
];

fn start_here(os: &str) -> String {
    let (program, quit) = match os {
        "windows" => ("RubberRingFollower.exe", "Quit with Ctrl+Alt+F12."),
        _ => (
            "./RubberRingFollower",
            "Quit with Ctrl+C. The desktop overlay is Windows only; use the OBS page.",
        ),
    };
    let mut lines = vec![
        format!("{NAME} {VERSION}"),
        String::new(),
        "1. Unpack the whole folder (keep the addons folder next to the program).".into(),
        "   Quit an older version first if one is running.".into(),
        format!("2. Start {program}. The control panel opens in your browser (http://127.0.0.1:8765)."),
        "3. In the panel, press Start on the add-ons you want. Enter Twitch or OBS details in their".into(),
        "   settings and press Save.".into(),
        format!("4. {quit} The add-ons close with the program."),
        String::new(),
        "Start add-ons from the panel, not by double-clicking them.".into(),
    ];
    if os == "windows" {
        lines.push("Windows SmartScreen may warn because the programs are not code-signed (More info > Run anyway).".into());
    }
    lines.join(if os == "windows" { "\r\n" } else { "\n" }) + "\n"
}

/// `v4.1.0` and `v.4.1.0` both name version 4.1.0.
fn tag_version(tag: &str) -> Option<&str> {
    let tag = tag.strip_prefix("refs/tags/").unwrap_or(tag);
    let rest = tag.strip_prefix('v')?;
    Some(rest.strip_prefix('.').unwrap_or(rest))
}

fn check_tag(tag: &str) -> Result<(), String> {
    match tag_version(tag) {
        Some(version) if version == VERSION => Ok(()),
        _ => Err(format!(
            "Tag '{tag}' does not match the version in Cargo.toml ({VERSION}).\n\
             Either tag this commit v{VERSION} (v.{VERSION} works too), or change `version` under [workspace.package] \
             in Cargo.toml, run `cargo update --workspace`, commit, and tag that commit."
        )),
    }
}

fn host_platform() -> (&'static str, &'static str) {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "x64",
    };
    (os, arch)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))
}

/// Builds `<out>/RubberRingFollower-<os>-<arch>.{zip,tar.gz}` and its `.sha256` file.
fn package(
    root: &Path,
    programs: &Path,
    out: &Path,
    os: &str,
    arch: &str,
) -> Result<PathBuf, String> {
    let suffix = if os == "windows" { ".exe" } else { "" };
    let program = |name: &str| read(&programs.join(format!("{name}{suffix}")));
    let mut entries = vec![
        Entry::new(format!("{NAME}/{NAME}{suffix}"), program(NAME)?, true),
        Entry::new(
            format!("{NAME}/START-HERE.txt"),
            start_here(os).into_bytes(),
            false,
        ),
    ];
    for (id, name) in ADDONS {
        entries.push(Entry::new(
            format!("{NAME}/addons/{id}/{name}{suffix}"),
            program(name)?,
            true,
        ));
    }
    for (source, name) in DOCUMENTS {
        entries.push(Entry::new(
            format!("{NAME}/{name}"),
            read(&root.join(source))?,
            false,
        ));
    }
    let (extension, data) = if os == "linux" {
        ("tar.gz", archive::tar_gz(&entries))
    } else {
        ("zip", archive::zip(&entries))
    };
    let data = data.map_err(|e| e.0)?;
    std::fs::create_dir_all(out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    let file = format!("{NAME}-{os}-{arch}.{extension}");
    let path = out.join(&file);
    let digest: String = Sha256::digest(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(&path, data).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    std::fs::write(
        out.join(format!("{file}.sha256")),
        format!("{digest}  {file}\n"),
    )
    .map_err(|e| format!("Cannot write the checksum: {e}"))?;
    Ok(path)
}

fn run(args: &[String]) -> Result<String, String> {
    let option = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    match args.first().map(String::as_str) {
        Some("version") => Ok(VERSION.to_string()),
        Some("check-tag") => {
            let tag = args.get(1).ok_or("usage: rr-tools check-tag <tag>")?;
            check_tag(tag)?;
            Ok(format!("Tag {tag} matches version {VERSION}."))
        }
        Some("package") => {
            let (os, arch) = host_platform();
            let os = option("--os").unwrap_or_else(|| os.into());
            let arch = option("--arch").unwrap_or_else(|| arch.into());
            let programs = PathBuf::from(option("--programs").unwrap_or_else(|| "target/release".into()));
            let out = PathBuf::from(option("--out").unwrap_or_else(|| "dist".into()));
            let path = package(Path::new("."), &programs, &out, &os, &arch)?;
            Ok(format!("Packaged {}", path.display()))
        }
        _ => Err("usage: rr-tools <version | check-tag TAG | package [--programs DIR] [--out DIR] [--os OS] [--arch ARCH]>".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_tag_spellings_are_accepted() {
        assert!(check_tag(&format!("v{VERSION}")).is_ok());
        assert!(check_tag(&format!("v.{VERSION}")).is_ok());
        assert!(check_tag(&format!("refs/tags/v.{VERSION}")).is_ok());
        assert!(check_tag("v0.0.1").is_err());
        assert!(check_tag(VERSION).is_err());
    }

    #[test]
    fn the_archive_has_every_addon_in_its_folder() {
        let dir = std::env::temp_dir().join(format!("rr-package-{}", std::process::id()));
        let programs = dir.join("programs");
        std::fs::create_dir_all(&programs).unwrap();
        for name in ADDONS.iter().map(|(_, n)| *n).chain([NAME]) {
            std::fs::write(programs.join(format!("{name}.exe")), name).unwrap();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let path = package(&root, &programs, &dir.join("out"), "windows", "x64").unwrap();
        let data = std::fs::read(&path).unwrap();
        for wanted in [
            "RubberRingFollower/RubberRingFollower.exe",
            "RubberRingFollower/addons/twitch-alerts/RubberRingTwitchAddon.exe",
        ] {
            assert!(
                data.windows(wanted.len()).any(|w| w == wanted.as_bytes()),
                "{wanted}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
