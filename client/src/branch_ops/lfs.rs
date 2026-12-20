//! Git LFS operations scoped to a confirmed worktree.
use super::WorktreeState;
use crate::{git, project_files, tr, tr_format, worktree::WorktreeTarget};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Install,
    Track,
    Lock,
    Unlock,
    Prune,
}

impl Operation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => tr!(LFS_INSTALL),
            Self::Track => tr!(LFS_TRACK),
            Self::Lock => tr!(LFS_LOCK),
            Self::Unlock => tr!(LFS_UNLOCK),
            Self::Prune => tr!(LFS_PRUNE),
        }
    }

    pub fn uses_files(self) -> bool {
        matches!(self, Self::Track | Self::Lock | Self::Unlock)
    }
}

#[derive(Debug)]
pub struct Preview {
    state: WorktreeState,
    pub operation: Operation,
    pub paths: Vec<PathBuf>,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub enum Options {
    Install,
    Track {
        pattern: Option<String>,
        lockable: bool,
    },
    Lock,
    Unlock,
    Prune {
        verify: bool,
    },
}

pub fn available(root: &Path) -> bool {
    configured(root)
        && git::run(git::read_command(root).args(["lfs", "version"]))
            .is_ok_and(|out| out.status.success())
}

fn configured(root: &Path) -> bool {
    git::run(git::read_command(root).args([
        "config",
        "--get-regexp",
        r"^filter\.lfs\.(process|clean)$",
        "git-lfs",
    ]))
    .is_ok_and(|out| out.status.success())
}

fn command(state: &WorktreeState, action: &str) -> Command {
    let mut command = state.command();
    // LFS runs its own Git commands, including glob matching for track.
    command
        .env_remove("GIT_LITERAL_PATHSPECS")
        .args(["lfs", action]);
    command
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let output = git::run(cmd)?;
    if !output.status.success() {
        // Some LFS versions report hook conflicts on stdout.
        let error = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        return Err(git::failure_detail(tr!(LFS_FAILED), output.status, error));
    }
    Ok(git::redact_urls_in_text(
        String::from_utf8_lossy(&output.stdout).trim(),
    ))
}

fn path_arg(path: &Path) -> Result<String, String> {
    let path = path.to_str().ok_or(tr!(LFS_INVALID_PATH))?;
    if path.chars().any(char::is_control) || (!cfg!(windows) && path.contains('\\')) {
        return Err(tr!(LFS_INVALID_PATH).into());
    }
    Ok(path.replace('\\', "/"))
}

pub fn valid_pattern(pattern: &str) -> bool {
    !pattern.is_empty()
        && !pattern.chars().any(char::is_control)
        && !pattern.starts_with(['!', '#'])
        && !pattern.ends_with('/')
        && !pattern
            .split('/')
            .any(|p| p == ".." || p.eq_ignore_ascii_case(".git"))
}

fn validate(state: &WorktreeState, op: Operation, paths: &[PathBuf]) -> Result<(), String> {
    let root = &state.target.root;
    if op != Operation::Install && !configured(root) {
        return Err(tr!(LFS_NOT_CONFIGURED).into());
    }
    if op == Operation::Track {
        match root.join(".gitattributes").symlink_metadata() {
            Ok(meta) if meta.is_file() => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(tr!(LFS_ATTRIBUTES_UNSAFE).into()),
        }
    }
    if matches!(op, Operation::Lock | Operation::Unlock) && paths.is_empty() {
        return Err(tr!(LFS_INVALID_PATH).into());
    }
    for path in paths {
        let name = path_arg(path)?;
        if !project_files::resolve_existing(root, path)?.is_file()
            || root.join(path).is_symlink()
            || path
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
            || (op == Operation::Track && name.eq_ignore_ascii_case(".gitattributes"))
        {
            return Err(tr_format!(LfsFileUnavailable, name));
        }
    }
    Ok(())
}

impl Preview {
    pub fn read(
        target: &WorktreeTarget,
        operation: Operation,
        paths: Vec<PathBuf>,
    ) -> Result<Self, String> {
        let state = WorktreeState::read(target)?;
        let version =
            run(&mut command(&state, "version")).map_err(|why| tr_format!(LfsUnavailable, why))?;
        validate(&state, operation, &paths)?;
        let detail = match operation {
            Operation::Install => version,
            Operation::Prune => {
                run(command(&state, "prune").args(["--dry-run", "--no-verify-remote"]))?
            }
            Operation::Track | Operation::Lock | Operation::Unlock => String::new(),
        };
        Ok(Self {
            state,
            operation,
            paths,
            detail,
        })
    }

    pub fn target(&self) -> &WorktreeTarget {
        &self.state.target
    }

    pub fn lock_status(&self) -> Result<String, String> {
        let [path] = self.paths.as_slice() else {
            return Err(tr!(LFS_INVALID_PATH).into());
        };
        self.state.verify()?;
        let name = path_arg(path)?;
        let result = run(command(&self.state, "locks")
            .arg(format!("--path={name}"))
            .arg("--limit=1"))?;
        if result.is_empty() {
            Ok(tr!(LFS_NO_LOCK).into())
        } else {
            Ok(result.replace('\t', " · "))
        }
    }

    pub(crate) fn execute(
        &self,
        options: Options,
        progress: &mut dyn FnMut(String, Option<u8>),
    ) -> Result<String, String> {
        self.state.verify()?;
        validate(&self.state, self.operation, &self.paths)?;
        match (self.operation, options) {
            (Operation::Install, Options::Install) => {
                run(command(&self.state, "install").arg("--local"))?;
                Ok(tr!(LFS_INSTALLED).into())
            }
            (Operation::Track, Options::Track { pattern, lockable }) => {
                let track = || {
                    let mut cmd = command(&self.state, "track");
                    if lockable {
                        cmd.arg("--lockable");
                    }
                    cmd
                };
                match pattern {
                    Some(pattern) if valid_pattern(&pattern) => {
                        run(track().arg("--").arg(pattern))?;
                    }
                    None if !self.paths.is_empty() => {
                        // Leave room for the Git executable, worktree paths and Windows quoting.
                        let count = self.paths.len();
                        let mut done = 0;
                        while done < count {
                            let mut cmd = track();
                            cmd.args(["--filename", "--"]);
                            let mut end = done;
                            let mut bytes = 0;
                            for path in &self.paths[done..] {
                                bytes += path.as_os_str().len() + 3;
                                if bytes > 16 * 1024 && end > done {
                                    break;
                                }
                                cmd.arg(path_arg(path)?);
                                end += 1;
                            }
                            if done > 0 || end < count {
                                progress(
                                    tr_format!(LfsTotal, count),
                                    Some((done * 100 / count) as u8),
                                );
                            }
                            run(&mut cmd)
                                .map_err(|why| tr_format!(LfsTrackFailed, done, count, why))?;
                            done = end;
                        }
                    }
                    _ => return Err(tr!(LFS_INVALID_PATTERN).into()),
                }
                Ok(tr!(LFS_TRACKED).into())
            }
            (Operation::Lock, Options::Lock) | (Operation::Unlock, Options::Unlock) => {
                let lock = self.operation == Operation::Lock;
                let count = self.paths.len();
                for (done, path) in self.paths.iter().enumerate() {
                    let name = path_arg(path)?;
                    progress(name.clone(), Some((done * 100 / count) as u8));
                    run(command(&self.state, if lock { "lock" } else { "unlock" })
                        .arg("--")
                        .arg(&name))
                    .map_err(|why| tr_format!(LfsLockFailed, name, done, count, why))?;
                }
                Ok(if lock {
                    tr_format!(LfsLocked, count)
                } else {
                    tr_format!(LfsUnlocked, count)
                })
            }
            (Operation::Prune, Options::Prune { verify }) => {
                let mut cmd = command(&self.state, "prune");
                if verify {
                    cmd.args([
                        "--verify-remote",
                        "--verify-unreachable",
                        "--when-unverified=halt",
                    ]);
                }
                let detail = run(&mut cmd)?;
                Ok(tr_format!(LfsPruned, detail))
            }
            _ => Err(tr!(LFS_FAILED).into()),
        }
    }
}
