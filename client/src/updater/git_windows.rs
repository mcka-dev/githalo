use super::{JsonParser, JsonValue, fetch_release_json};
use crate::{git_env::GitProbeResult, tr};
use std::{fmt, path::Path, process::Stdio};

const API: &str = "https://api.github.com/repos/git-for-windows/git/releases/latest";
pub const RELEASES: &str = "https://github.com/git-for-windows/git/releases";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Version([u32; 4]);

impl Version {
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
    parse_release(&fetch_release_json(API, env!("CARGO_PKG_VERSION"))?)
}

fn parse_release(body: &str) -> Result<Version, String> {
    let root = JsonParser::new(body).parse_value(0)?;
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

// Bundled and portable Git can contain the updater too. An installer would
// update a different copy, so only offer it for a standalone installation.
pub(crate) fn install_root(exe: &Path) -> Option<&Path> {
    if !exe.is_absolute() || !exe.file_name()?.to_str()?.eq_ignore_ascii_case("git.exe") {
        return None;
    }
    let root = exe
        .parent()?
        .ancestors()
        .take(3)
        .find(|dir| dir.join("git-bash.exe").is_file() && dir.join("unins000.exe").is_file())?;
    let supported = ["ucrt64", "mingw64", "clangarm64", "mingw32"]
        .iter()
        .any(|prefix| {
            let script = root.join(prefix).join("bin/git-update-git-for-windows");
            script.is_file() && !script.with_extension("config").exists()
        });
    supported.then_some(root)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Started,
    Declined,
    NoUpdate,
    Manual,
    Failed,
}

pub fn launch(info: &GitProbeResult, latest: Version) -> Outcome {
    let Ok(exe) = info.executable.canonicalize() else {
        return Outcome::Failed;
    };
    let Some(root) = install_root(&exe) else {
        return Outcome::Manual;
    };
    let Some(path) = exe.to_str() else {
        return Outcome::Manual;
    };
    let Ok(current) = crate::git_env::probe_git_executable(path) else {
        return Outcome::Failed;
    };
    if current.version_line != info.version_line
        || !Version::installed(&current).is_some_and(|v| v < latest)
    {
        return Outcome::NoUpdate;
    }
    // Let Git select the matching architecture and request interactive consent.
    let mut command = crate::platform::background_command(&exe);
    let root = crate::platform::display_path(root);
    crate::git_env::apply_git_path(&mut command, Some(&root.join("cmd")));
    let status = command
        .current_dir(root)
        .env_remove("GIT_EXEC_PATH")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["update-git-for-windows", "--gui"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status.ok().and_then(|s| s.code()) {
        Some(2) => Outcome::Started,
        Some(1) => Outcome::Declined,
        Some(0) => Outcome::NoUpdate,
        _ => Outcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(parse_release(body).unwrap(), ver("2.50.0.windows.2"));
        assert!(parse_release(&body.replace("false", "true")).is_err());
    }
}
