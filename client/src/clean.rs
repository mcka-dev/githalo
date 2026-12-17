use crate::{
    git::{WorktreeIdentity, checked, read_command, worktree_identity},
    tr,
    worktree::WorktreeTarget,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CleanOptions {
    pub ignored_only: bool,
    pub directories: bool,
}

#[derive(Debug)]
pub struct CleanPreview {
    target: WorktreeTarget,
    identity: WorktreeIdentity,
    options: CleanOptions,
    output: Vec<u8>,
}

impl CleanPreview {
    pub fn target(&self) -> &WorktreeTarget {
        &self.target
    }

    pub fn changed_paths(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.output)
    }

    pub fn is_empty(&self) -> bool {
        self.output.is_empty()
    }
}

pub fn preview(target: WorktreeTarget, options: CleanOptions) -> Result<CleanPreview, String> {
    let identity = worktree_identity(&target.root)?;
    let output = clean(&target, options, true)?;
    Ok(CleanPreview {
        target,
        identity,
        options,
        output,
    })
}

pub fn execute(preview: &CleanPreview) -> Result<(), String> {
    if preview.is_empty() {
        return Ok(());
    }
    if worktree_identity(&preview.target.root)? != preview.identity
        || clean(&preview.target, preview.options, true)? != preview.output
    {
        return Err(tr!(CLEAN_PREVIEW_CHANGED).into());
    }
    clean(&preview.target, preview.options, false)?;
    Ok(())
}

fn clean(target: &WorktreeTarget, options: CleanOptions, dry_run: bool) -> Result<Vec<u8>, String> {
    let mut command = read_command(&target.root);
    command
        .env("LC_ALL", "C")
        .arg("clean")
        .arg(if dry_run { "-n" } else { "-f" });
    if options.ignored_only {
        command.arg("-X");
    }
    if options.directories {
        command.arg("-d");
    }
    checked(command.arg("--"), tr!(CLEAN_FAILED))
}
