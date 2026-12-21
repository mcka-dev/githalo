//! Parent-side operations on first-level submodules.
use crate::{branch_ops::BranchSnapshot, git, tr};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
};

mod fetch;
pub(crate) use fetch::{FetchMode, FetchPlan};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Initialize,
    Synchronize,
    Reset,
    Add,
    Deactivate,
    Deinit,
    Unregister,
}

impl Operation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Initialize => tr!(SUBMODULE_INITIALIZE),
            Self::Synchronize => tr!(SUBMODULE_SYNC),
            Self::Reset => tr!(SUBMODULE_RESET),
            Self::Add => tr!(SUBMODULE_ADD),
            Self::Deactivate => tr!(SUBMODULE_DEACTIVATE),
            Self::Deinit => tr!(SUBMODULE_DEINIT),
            Self::Unregister => tr!(SUBMODULE_UNREGISTER),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Module {
    name: String,
    pub path: String,
    pub url: String,
    pub local_url: Option<String>,
    pub oid: String,
    pub populated: bool,
    pub inactive: bool,
    // Preserve change detection without putting credentials into Debug or UI text.
    config_id: u64,
    local_section: bool,
}

impl Module {
    pub fn state_label(&self) -> &'static str {
        if self.inactive {
            tr!(SUBMODULE_INACTIVE)
        } else if self.populated {
            tr!(SUBMODULE_POPULATED)
        } else if self.local_url.is_some() {
            tr!(SUBMODULE_INITIALIZED)
        } else {
            tr!(SUBMODULE_UNINITIALIZED)
        }
    }

    pub fn allows(&self, op: Operation) -> bool {
        match op {
            Operation::Initialize => !self.populated || self.inactive || self.local_url.is_none(),
            Operation::Synchronize => self.local_url.is_some() && !self.inactive,
            Operation::Reset => self.populated && !self.inactive && self.local_url.is_some(),
            Operation::Deactivate => !self.populated && !self.inactive,
            Operation::Deinit => self.populated || self.local_url.is_some(),
            Operation::Unregister => true,
            Operation::Add => false,
        }
    }
}

#[derive(Clone)]
pub struct Request {
    pub operation: Operation,
    pub paths: Vec<String>,
    pub update: bool,
    pub url: String,
    pub path: String,
    pub branch: String,
    pub stored_url: String,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Submodule")
            .field("operation", &self.operation)
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Entry {
    path: Option<String>,
    url: Option<String>,
    inactive: bool,
}

fn config(root: &Path, local: bool) -> Result<BTreeMap<String, Entry>, String> {
    let mut cmd = git::read_command(root);
    cmd.args(["config", "--null", "--no-includes"]);
    if local {
        cmd.arg("--local");
    } else {
        cmd.args(["--file", ".gitmodules"]);
    }
    let out = git::run(cmd.args(["--get-regexp", r"^submodule\..*\..*$"]))?;
    let mut entries = BTreeMap::<String, Entry>::new();
    if out.status.code() == Some(1) && out.stdout.is_empty() {
        return Ok(entries);
    }
    if !out.status.success() {
        return Err(git::failure(tr!(SUBMODULE_INVALID), &out));
    }
    let data = std::str::from_utf8(&out.stdout).map_err(|_| tr!(SUBMODULE_INVALID))?;
    for pair in data.split_terminator('\0') {
        let (key, value) = pair.split_once('\n').unwrap_or((pair, ""));
        let (name, field) = key
            .strip_prefix("submodule.")
            .and_then(|s| s.rsplit_once('.'))
            .ok_or(tr!(SUBMODULE_INVALID))?;
        let entry = entries.entry(name.into()).or_default();
        match field {
            "path" if !local => {
                if entry.path.replace(value.into()).is_some() {
                    return Err(tr!(SUBMODULE_INVALID).into());
                }
            }
            "url" => entry.url = Some(value.into()),
            "active" if local => {
                entry.inactive = matches!(
                    value.to_ascii_lowercase().as_str(),
                    "0" | "false" | "no" | "off"
                )
            }
            _ => {}
        }
    }
    Ok(entries)
}

fn check_path(root: &Path, path: &str) -> Result<bool, String> {
    let mut child = root.to_path_buf();
    let mut populated = false;
    for part in path.split('/') {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part.eq_ignore_ascii_case(".git")
            || part.contains(['\\', ':'])
            || part.chars().any(char::is_control)
            || populated
        {
            return Err(tr!(SUBMODULE_PATH_ERROR).into());
        }
        child.push(part);
        match fs::symlink_metadata(&child) {
            Ok(meta) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(tr!(SUBMODULE_PATH_ERROR).into());
                    }
                }
                if !meta.is_dir() {
                    return Err(tr!(SUBMODULE_PATH_ERROR).into());
                }
                populated = match fs::symlink_metadata(child.join(".git")) {
                    Ok(meta) if meta.is_dir() || meta.is_file() => true,
                    Ok(_) => return Err(tr!(SUBMODULE_PATH_ERROR).into()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    Err(e) => return Err(e.to_string()),
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(populated)
}

pub(crate) fn read(root: &Path) -> Result<Vec<Module>, String> {
    match fs::symlink_metadata(root.join(".gitmodules")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
        Ok(meta) if !meta.is_file() => return Err(tr!(SUBMODULE_INVALID).into()),
        _ => {}
    }
    let entries = config(root, false)?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let local = config(root, true)?;
    let mut paths = BTreeMap::new();
    for (name, entry) in entries {
        let path = entry.path.ok_or(tr!(SUBMODULE_INVALID))?;
        if name.is_empty()
            || name.chars().any(char::is_control)
            || name.contains('\\')
            || name.split('/').any(|p| p == "..")
            || path.starts_with('-')
        {
            return Err(tr!(SUBMODULE_INVALID).into());
        }
        let populated = check_path(root, &path)?;
        let settings = local.get(&name);
        let url = entry.url.unwrap_or_default();
        let local_url = settings.and_then(|e| e.url.as_deref());
        let mut hash = DefaultHasher::new();
        (&url, local_url).hash(&mut hash);
        let module = Module {
            name,
            path: path.clone(),
            url: git::redact_urls_in_text(&url),
            local_url: local_url.map(git::redact_urls_in_text),
            config_id: hash.finish(),
            local_section: settings.is_some(),
            inactive: settings.is_some_and(|s| s.inactive),
            populated,
            oid: String::new(),
        };
        if paths.insert(path, module).is_some() {
            return Err(tr!(SUBMODULE_INVALID).into());
        }
    }
    // Query only declared paths, keeping Windows command lines bounded.
    for batch in paths.keys().cloned().collect::<Vec<_>>().chunks(32) {
        let data = git::checked(
            git::read_command(root)
                .args(["ls-files", "--stage", "-z", "--"])
                .args(batch),
            tr!(SUBMODULE_INVALID),
        )?;
        for record in data
            .split(|b| *b == 0)
            .filter(|r| r.starts_with(b"160000 "))
        {
            let tab = record
                .iter()
                .position(|b| *b == b'\t')
                .ok_or(tr!(SUBMODULE_INVALID))?;
            let path =
                std::str::from_utf8(&record[tab + 1..]).map_err(|_| tr!(SUBMODULE_INVALID))?;
            let entry = paths.get_mut(path).ok_or(tr!(SUBMODULE_INVALID))?;
            let oid = record[..tab]
                .strip_suffix(b" 0")
                .ok_or(tr!(SUBMODULE_INVALID))?;
            entry.oid = git::object_id(&oid[7..])?;
        }
    }
    if paths.values().any(|m| m.oid.is_empty()) {
        return Err(tr!(SUBMODULE_INVALID).into());
    }
    let mut modules = paths.into_values().collect::<Vec<_>>();
    modules.sort_unstable_by(|a, b| Path::new(&a.path).cmp(Path::new(&b.path)));
    Ok(modules)
}

fn run(root: &Path, args: &[&str]) -> Result<(), String> {
    git::checked(git::read_command(root).args(args), tr!(SUBMODULE_FAILED)).map(drop)
}

fn check_clean(root: &Path, args: &[&str], message: &str) -> Result<(), String> {
    let out = git::checked(git::read_command(root).args(args), tr!(SUBMODULE_FAILED))?;
    if out.is_empty() {
        Ok(())
    } else {
        Err(message.to_owned())
    }
}

fn protect_checkout(root: &Path, module: &Module, deinit: bool) -> Result<(), String> {
    let path = root.join(&module.path);
    if !module.populated {
        if path.try_exists().map_err(|e| e.to_string())?
            && fs::read_dir(path)
                .map_err(|e| e.to_string())?
                .next()
                .is_some()
        {
            return Err(tr!(SUBMODULE_DIRTY).into());
        }
        return Ok(());
    }
    git::verify_root(&path)?;
    check_clean(
        &path,
        &[
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
        tr!(SUBMODULE_DIRTY),
    )?;
    let head = git::checked(
        git::read_command(&path).args(["rev-parse", "--verify", "HEAD"]),
        tr!(SUBMODULE_FAILED),
    )?;
    if String::from_utf8_lossy(&head).trim() != module.oid {
        let refs = git::checked(
            git::read_command(&path).args([
                "for-each-ref",
                "--count=1",
                "--contains=HEAD",
                "refs/heads",
                "refs/tags",
                "refs/remotes",
            ]),
            tr!(SUBMODULE_FAILED),
        )?;
        if refs.is_empty() {
            return Err(tr!(SUBMODULE_DETACHED).into());
        }
    }
    if deinit {
        let nested = git::checked(
            git::read_command(&path).args(["submodule", "status"]),
            tr!(SUBMODULE_FAILED),
        )?;
        if nested
            .split(|b| *b == b'\n')
            .any(|line| !line.is_empty() && !line.starts_with(b"-"))
        {
            return Err(tr!(SUBMODULE_NESTED).into());
        }
    }
    Ok(())
}

fn check_url(url: &str) -> Result<(), String> {
    if url.is_empty()
        || url.starts_with('-')
        || url.chars().any(char::is_control)
        || url
            .split_once("::")
            .is_some_and(|(prefix, _)| !prefix.contains(['/', ':']))
    {
        return Err(tr!(REPO_ENTER_VALID_REMOTE_REPOSITORY_URL).into());
    }
    Ok(())
}

fn allow_explicit_source(cmd: &mut std::process::Command, url: &str) {
    // Only opt in for a local path entered by the user, never a URL from .gitmodules.
    if Path::new(url).is_absolute() || url.starts_with("file://") {
        cmd.args(["-c", "protocol.file.allow=always"]);
    }
}

fn add(root: &Path, req: &Request) -> Result<(), String> {
    let path = req.path.trim_end_matches('/');
    if path.starts_with('-') || path.eq_ignore_ascii_case(".gitmodules") {
        return Err(tr!(SUBMODULE_PATH_ERROR).into());
    }
    if check_path(root, path)? {
        git::verify_root(&root.join(path))?;
    }
    check_url(&req.url)?;
    if !req.stored_url.is_empty() {
        check_url(&req.stored_url)?;
    }
    let mut cmd = git::read_command(root);
    allow_explicit_source(&mut cmd, &req.url);
    cmd.args(["submodule", "add"]);
    if !req.branch.is_empty() && req.branch != "HEAD" {
        run(root, &["check-ref-format", "--branch", &req.branch])?;
        cmd.args(["-b", &req.branch]);
    }
    git::checked(
        cmd.arg("--")
            .arg(crate::platform::git_location_for(root, &req.url))
            .arg(path),
        tr!(SUBMODULE_FAILED),
    )?;
    if !req.stored_url.is_empty() {
        run(
            root,
            &[
                "config",
                "--file",
                ".gitmodules",
                &format!("submodule.{path}.url"),
                &req.stored_url,
            ],
        )?;
        run(root, &["add", "--", ".gitmodules"])?;
    }
    Ok(())
}

fn apply(root: &Path, module: &Module, req: &Request) -> Result<(), String> {
    let path = module.path.as_str();
    let section = format!("submodule.{}", module.name);
    match req.operation {
        Operation::Initialize => {
            run(root, &["submodule", "init", "--", path])?;
            if module.inactive {
                run(
                    root,
                    &["config", "--local", &format!("{section}.active"), "true"],
                )?;
            }
            if !req.url.is_empty() {
                git::checked(
                    git::read_command(root)
                        .args(["config", "--local", &format!("{section}.url")])
                        .arg(crate::platform::git_location_for(root, &req.url)),
                    tr!(SUBMODULE_FAILED),
                )?;
            }
        }
        Operation::Synchronize => run(root, &["submodule", "sync", "--", path])?,
        Operation::Reset => {}
        Operation::Deactivate => {
            return run(
                root,
                &["config", "--local", &format!("{section}.active"), "false"],
            );
        }
        Operation::Deinit => return run(root, &["submodule", "deinit", "--", path]),
        Operation::Unregister => {
            run(root, &["rm", "--cached", "--", path])?;
            run(
                root,
                &[
                    "config",
                    "--file",
                    ".gitmodules",
                    "--remove-section",
                    &section,
                ],
            )?;
            run(root, &["add", "--", ".gitmodules"])?;
            if module.local_section {
                run(root, &["config", "--local", "--remove-section", &section])?;
            }
            return Ok(());
        }
        Operation::Add => return Err(tr!(SUBMODULE_INVALID).into()),
    }
    if req.operation == Operation::Reset || req.update {
        let mut cmd = git::read_command(root);
        if req.operation == Operation::Initialize && !module.populated {
            allow_explicit_source(&mut cmd, &req.url);
        }
        git::checked(
            cmd.args(["submodule", "update", "--checkout", "--", path]),
            tr!(SUBMODULE_FAILED),
        )?;
    }
    Ok(())
}

/// An unscoped --init can reactivate explicitly disabled modules if no active
/// pathspec is configured. Keep user pathspecs and apply the default only here.
pub(crate) fn update_after_pull(
    root: &Path,
    mut command: std::process::Command,
    initialize: bool,
) -> Result<(), String> {
    if initialize && git::config_values(root, "submodule.active".as_ref())?.is_empty() {
        command.args(["-c", "submodule.active=."]);
    }
    command.args(["submodule", "update", "--checkout"]);
    if initialize {
        command.arg("--init");
    }
    git::checked(&mut command, tr!(REPO_CONFIG_UPDATE_ERROR)).map(drop)
}

pub(crate) fn execute(
    snapshot: &BranchSnapshot,
    req: Request,
    progress: &mut dyn FnMut(String, Option<u8>),
) -> Result<(), String> {
    use Operation::*;
    snapshot.verify_checkout()?;
    let root = &snapshot.worktree().root;
    let modules = snapshot.submodules.as_ref().map_err(Clone::clone)?;
    if read(root)? != *modules {
        return Err(tr!(SUBMODULE_STALE).into());
    }
    if matches!(req.operation, Add | Unregister) {
        check_clean(
            root,
            &[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--",
                ".gitmodules",
            ],
            tr!(SUBMODULE_CONFIG_DIRTY),
        )?;
    }
    if req.operation == Add {
        return add(root, &req);
    }
    let paths = req.paths.iter().collect::<BTreeSet<_>>();
    let selected = modules
        .iter()
        .filter(|m| paths.contains(&m.path) && m.allows(req.operation))
        .collect::<Vec<_>>();
    if selected.is_empty() || selected.len() != req.paths.len() {
        return Err(tr!(SUBMODULE_STALE).into());
    }
    if req.operation == Initialize && !req.url.is_empty() {
        if selected.len() != 1 {
            return Err(tr!(SUBMODULE_INVALID).into());
        }
        check_url(&req.url)?;
    }
    // Complete the safety checks for the entire selection before the first write.
    for module in &selected {
        if matches!(req.operation, Reset | Deinit)
            || (req.update && matches!(req.operation, Initialize | Synchronize))
        {
            protect_checkout(root, module, req.operation == Deinit)
                .map_err(|e| format!("{}: {e}", module.path))?;
        }
        if req.operation == Unregister {
            check_clean(
                root,
                &[
                    "diff",
                    "--cached",
                    "--name-only",
                    "--ignore-submodules=none",
                    "--",
                    &module.path,
                ],
                tr!(SUBMODULE_CONFIG_DIRTY),
            )?;
        }
    }
    for (i, module) in selected.iter().enumerate() {
        progress(module.path.clone(), Some((i * 100 / selected.len()) as u8));
        apply(root, module, &req).map_err(|e| format!("{}: {e}", module.path))?;
    }
    Ok(())
}
