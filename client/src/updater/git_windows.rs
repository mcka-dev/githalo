use super::{
    JsonParser, JsonValue, compute_file_sha256, download_file_with_progress, fetch_release_json,
};
use crate::{git_env::GitProbeResult, tr};
use std::{
    fmt,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

mod setup;

const API: &str = "https://api.github.com/repos/git-for-windows/git/releases";
pub const RELEASES: &str = "https://github.com/git-for-windows/git/releases";
pub const DOWNLOAD_PAGE: &str = "https://git-scm.com/install/windows";
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Version([u32; 4]);

impl Version {
    // The compatibility floor is independent of the Windows packaging revision.
    pub const MINIMUM: Self = Self([2, 43, 0, 0]);

    pub fn base_version(self) -> String {
        let [major, minor, patch, _] = self.0;
        format!("{major}.{minor}.{patch}")
    }

    pub fn installed(info: &GitProbeResult) -> Option<Self> {
        Self::parse(info.version_line.strip_prefix("git version ")?)
    }

    fn parse(value: &str) -> Option<Self> {
        let (base, build) = value.split_once(".windows.")?;
        let mut parts = base.split('.');
        let number = |part: &str| {
            if part.bytes().all(|b| b.is_ascii_digit()) {
                part.parse::<u32>().ok()
            } else {
                None
            }
        };
        let version = Self([
            number(parts.next()?)?,
            number(parts.next()?)?,
            number(parts.next()?)?,
            number(build)?,
        ]);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch, build] = self.0;
        write!(f, "{major}.{minor}.{patch}.windows.{build}")
    }
}

pub fn latest() -> Result<Version, String> {
    let body = fetch_release_json(
        &format!("{API}/latest"),
        env!("CARGO_PKG_VERSION"),
        |_, _| {},
    )?;
    stable_version(&JsonParser::new(&body).parse_value(0)?)
}

fn stable_version(root: &JsonValue) -> Result<Version, String> {
    let invalid = tr!(UPDATER_UPDATE_SERVICE_RETURNED_INVALID_RESPONSE);
    for key in ["draft", "prerelease"] {
        if root.get(key).and_then(JsonValue::as_bool) != Some(false) {
            return Err(invalid.into());
        }
    }
    root.get("tag_name")
        .and_then(JsonValue::as_str)
        .and_then(|tag| tag.strip_prefix('v'))
        .and_then(Version::parse)
        .ok_or_else(|| invalid.to_owned())
}

pub(crate) fn install_root(exe: &Path) -> Option<&Path> {
    install_root_with(exe, crate::git_env::is_registered_git_root)
}

fn install_root_with(exe: &Path, registered: impl FnOnce(&Path) -> bool) -> Option<&Path> {
    const PREFIXES: [&str; 4] = ["ucrt64", "mingw64", "clangarm64", "mingw32"];
    if !exe.is_absolute() || !exe.file_name()?.to_str()?.eq_ignore_ascii_case("git.exe") {
        return None;
    }
    let bin = exe.parent()?;
    let name = bin.file_name()?.to_str()?;
    if !name.eq_ignore_ascii_case("cmd") && !name.eq_ignore_ascii_case("bin") {
        return None;
    }
    let mut root = bin.parent()?;
    if name.eq_ignore_ascii_case("bin")
        && root.file_name()?.to_str().is_some_and(|dir| {
            PREFIXES
                .iter()
                .any(|prefix| dir.eq_ignore_ascii_case(prefix))
        })
    {
        root = root.parent()?;
    }
    // GitHalo runs the official Setup directly. Older installations need not
    // ship Git's own update script. Never target a portable or managed copy.
    let standalone = root.join("git-bash.exe").is_file() && root.join("unins000.exe").is_file();
    if !(standalone || root.join("cmd").join("git.exe").is_file() && registered(root)) {
        return None;
    }
    for prefix in PREFIXES {
        let config = root
            .join(prefix)
            .join("bin")
            .join("git-update-git-for-windows.config");
        if config.try_exists().unwrap_or(true) {
            return None;
        }
    }
    Some(root)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Installed,
    Cancelled,
    NoUpdate,
    Manual,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    FetchingRelease(usize, usize),
    Connecting(usize, usize),
    Downloading(u8),
    VerifyingPackage,
    Installing,
}

pub fn install(
    info: &GitProbeResult,
    latest: Version,
    on_progress: impl FnMut(Progress),
) -> Outcome {
    install_update(info, latest, on_progress).unwrap_or_else(Outcome::Failed)
}

fn install_update(
    info: &GitProbeResult,
    latest: Version,
    mut on_progress: impl FnMut(Progress),
) -> Result<Outcome, String> {
    let Ok(exe) = info.executable.canonicalize() else {
        return Err(tr!(GFW_FAILED).into());
    };
    let Some(root) = install_root(&exe) else {
        return Ok(Outcome::Manual);
    };
    let Some(path) = exe.to_str() else {
        return Ok(Outcome::Manual);
    };
    if !can_update(path, info, latest)? {
        return Ok(Outcome::NoUpdate);
    }
    let arch = installer_arch(&exe).ok_or(tr!(GFW_NO_INSTALLER))?;
    let body = fetch_release_json(
        &format!("{API}/tags/v{latest}"),
        env!("CARGO_PKG_VERSION"),
        |attempt, total| {
            on_progress(Progress::FetchingRelease(attempt, total));
        },
    )?;
    let release = JsonParser::new(&body).parse_value(0)?;
    let asset = installer_asset(&release, latest, arch)?;
    let temp = tempfile::Builder::new()
        .prefix("githalo-git-setup-")
        .tempdir()
        .map_err(|e| crate::tr_format!(UpdaterFailedCreateUpdateCacheDirectory, e))?;
    let installer = temp.path().join(&asset.name);
    download_file_with_progress(
        &asset.url,
        &installer,
        Some(asset.size),
        &Arc::new(AtomicBool::new(false)),
        &mut |progress| {
            if let super::DownloadStage::Connecting { attempt, total } = progress.stage {
                on_progress(Progress::Connecting(attempt, total));
            } else if let Some(percent) = progress.percent {
                on_progress(Progress::Downloading(percent));
            }
        },
    )?;
    // Keep write and delete sharing disabled through verification and Setup.
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&installer)
        .map_err(|e| crate::tr_format!(UpdaterFailedReadUpdatePackage, e))?;
    on_progress(Progress::VerifyingPackage);
    verify_package(&installer, &lock, &asset)?;
    // Another installer may have updated or replaced Git during the download.
    if !can_update(path, info, latest)? || installer_arch(&exe) != Some(arch) {
        return Ok(Outcome::NoUpdate);
    }
    on_progress(Progress::Installing);
    Ok(setup::run(&installer, root))
}

fn can_update(path: &str, info: &GitProbeResult, latest: Version) -> Result<bool, String> {
    let current = crate::git_env::probe_git_executable(path)?;
    Ok(current.supports_windows_update
        && current.version_line == info.version_line
        && Version::installed(&current).is_some_and(|v| v < latest))
}

fn installer_arch(exe: &Path) -> Option<&'static str> {
    installer_arch_from_pe(File::open(exe).ok()?)
}

fn installer_arch_from_pe(mut exe: impl Read + Seek) -> Option<&'static str> {
    let mut header = [0; 64];
    exe.read_exact(&mut header).ok()?;
    if !header.starts_with(b"MZ") {
        return None;
    }
    let offset = u32::from_le_bytes(header[60..64].try_into().ok()?);
    exe.seek(SeekFrom::Start(u64::from(offset))).ok()?;
    let mut pe = [0; 6];
    exe.read_exact(&mut pe).ok()?;
    match &pe {
        b"PE\0\0\x64\x86" => Some("64-bit"),
        b"PE\0\0\x64\xaa" => Some("arm64"),
        b"PE\0\0\x4c\x01" => Some("32-bit"),
        _ => None,
    }
}

struct InstallerAsset {
    name: String,
    url: String,
    size: u64,
    sha256: String,
}

fn installer_asset(
    release: &JsonValue,
    version: Version,
    arch: &str,
) -> Result<InstallerAsset, String> {
    if stable_version(release)? != version {
        return Err(tr!(UPDATER_UPDATE_SERVICE_RETURNED_INVALID_RESPONSE).into());
    }
    let [major, minor, patch, build] = version.0;
    let base = format!("{major}.{minor}.{patch}");
    let suffix = if build == 1 {
        String::new()
    } else {
        format!(".{build}")
    };
    let name = format!("Git-{base}{suffix}-{arch}.exe");
    let url = format!("{RELEASES}/download/v{version}/{name}");
    let asset = release
        .get("assets")
        .and_then(JsonValue::as_array)
        .and_then(|assets| {
            assets.iter().find(|asset| {
                asset.get("name").and_then(JsonValue::as_str) == Some(name.as_str())
                    && asset
                        .get("browser_download_url")
                        .and_then(JsonValue::as_str)
                        == Some(url.as_str())
            })
        })
        .ok_or(tr!(GFW_NO_INSTALLER))?;
    let size = asset
        .get("size")
        .and_then(JsonValue::as_u64)
        .filter(|&size| (1..=MAX_INSTALLER_BYTES).contains(&size))
        .ok_or(tr!(UPDATER_UPDATE_SERVICE_RETURNED_INVALID_RESPONSE))?;
    let sha256 = asset
        .get("digest")
        .and_then(JsonValue::as_str)
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(tr!(UPDATER_WINDOWS_UPDATE_PACKAGE_MISSING_ITS_SHA_256))?;
    Ok(InstallerAsset {
        name,
        url,
        size,
        sha256: sha256.to_owned(),
    })
}

fn verify_package(path: &Path, file: &File, asset: &InstallerAsset) -> Result<(), String> {
    if !file.metadata().is_ok_and(|m| m.len() == asset.size)
        || !compute_file_sha256(path)?.eq_ignore_ascii_case(&asset.sha256)
    {
        return Err(tr!(UPDATER_SHA_256_CHECKSUM_DID_NOT_MATCH_PACKAGE).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_architecture_of_the_configured_git_executable() {
        let mut bytes = [0; 70];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 64;
        bytes[64..68].copy_from_slice(b"PE\0\0");
        for (machine, arch) in [
            (0x8664u16, Some("64-bit")),
            (0xaa64, Some("arm64")),
            (0x014c, Some("32-bit")),
            (0x0000, None),
        ] {
            bytes[68..].copy_from_slice(&machine.to_le_bytes());
            assert_eq!(installer_arch_from_pe(std::io::Cursor::new(bytes)), arch);
        }
    }

    #[test]
    fn selects_only_the_verified_official_asset_for_the_confirmed_version() {
        let version = Version::parse("2.56.1.windows.2").unwrap();
        let name = "Git-2.56.1.2-arm64.exe";
        let url = format!("{RELEASES}/download/v{version}/{name}");
        let digest = "a".repeat(64);
        let body = format!(
            r#"{{"draft":false,"prerelease":false,"tag_name":"v{version}","assets":[
                {{"name":"{name}","browser_download_url":"{url}","size":100,"digest":"sha256:{digest}"}}
            ]}}"#
        );
        let parse = |body: &str, version, arch| {
            installer_asset(
                &JsonParser::new(body).parse_value(0).unwrap(),
                version,
                arch,
            )
        };
        assert_eq!(parse(&body, version, "arm64").unwrap().url, url);
        assert!(parse(&body, version, "64-bit").is_err());
        assert!(parse(&body, Version::parse("2.56.1.windows.1").unwrap(), "arm64").is_err());
        assert!(parse(&body.replace("github.com", "example.com"), version, "arm64").is_err());
        assert!(parse(&body.replace(&digest, "invalid"), version, "arm64").is_err());
    }

    #[test]
    fn rejects_installer_with_unexpected_size_or_content() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("package.exe");
        std::fs::write(&path, b"example").unwrap();
        let file = File::open(&path).unwrap();
        let mut asset = InstallerAsset {
            name: "package.exe".into(),
            url: String::new(),
            size: 7,
            sha256: compute_file_sha256(&path).unwrap(),
        };
        assert!(verify_package(&path, &file, &asset).is_ok());
        asset.size += 1;
        assert!(verify_package(&path, &file, &asset).is_err());
        asset.size -= 1;
        asset.sha256 = "0".repeat(64);
        assert!(verify_package(&path, &file, &asset).is_err());
    }

    #[test]
    fn standalone_git_without_its_own_update_script_can_use_setup() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cmd = root.join("cmd/git.exe");
        let bin = root.join("mingw64/bin/git.exe");
        for exe in [&cmd, &bin] {
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(exe, []).unwrap();
        }
        std::fs::write(root.join("git-bash.exe"), []).unwrap();
        for exe in [&cmd, &bin] {
            assert_eq!(install_root_with(exe, |_| false), None);
            assert_eq!(install_root_with(exe, |path| path == root), Some(root));
        }
        std::fs::write(root.join("unins000.exe"), []).unwrap();
        assert_eq!(install_root_with(&cmd, |_| false), Some(root));
        assert_eq!(install_root_with(&bin, |_| false), Some(root));
        let nested = root.join("portable/cmd/git.exe");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, []).unwrap();
        assert_eq!(install_root_with(&nested, |path| path == root), None);
        std::fs::write(bin.with_file_name("git-update-git-for-windows.config"), []).unwrap();
        assert_eq!(install_root_with(&cmd, |_| true), None);
    }

    #[test]
    fn bundled_copy_with_an_update_script_does_not_offer_installation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let exe = root.join("cmd/git.exe");
        let script = root.join("ucrt64/bin/git-update-git-for-windows");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        for file in [&exe, &script, &root.join("git-bash.exe")] {
            std::fs::write(file, b"").unwrap();
        }
        assert_eq!(install_root(&exe), None);
        std::fs::write(root.join("unins000.exe"), b"").unwrap();
        assert_eq!(install_root(&exe), Some(root));
        std::fs::write(script.with_extension("config"), b"").unwrap();
        assert_eq!(install_root(&exe), None);
    }

    #[test]
    fn compares_windows_builds_numerically_and_rejects_nonstable_tags() {
        let ver = |s| Version::parse(s).unwrap();
        assert!(ver("2.50.0.windows.10") > ver("2.50.0.windows.2"));
        assert!(ver("2.51.0.windows.1") > ver("2.50.1.windows.9"));
        for value in [
            "2.50.0",
            "2.50.0.rc1.windows.1",
            "2.50.0.windows.1.extra",
            "2.50.windows.1",
        ] {
            assert!(Version::parse(value).is_none());
        }
        let body = r#"{"draft":false,"prerelease":false,"tag_name":"v2.50.0.windows.2"}"#;
        let parse = |body: &str| stable_version(&JsonParser::new(body).parse_value(0).unwrap());
        assert_eq!(parse(body).unwrap(), ver("2.50.0.windows.2"));
        assert!(parse(&body.replace("false", "true")).is_err());
    }
}
