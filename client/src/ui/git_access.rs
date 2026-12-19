use super::DesktopView;
use githalo::git_env::{GitProbeResult, ScopedGit};
use githalo::workspace::WorktreeId;
use gpui::{AppContext, Context};
use std::{collections::HashMap, path::Path};

pub(super) struct GitAccessChanged;
impl gpui::EventEmitter<GitAccessChanged> for DesktopView {}

#[cfg(windows)]
const GIT_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(windows)]
fn missing_git_file(executable: &Path) -> Option<String> {
    // WSL probes return Linux paths. Never start a distribution to poll Git.
    if !executable.is_absolute() || executable.is_file() {
        return None;
    }
    Some(githalo::tr_format!(
        GitPathPathDoesNotExistOrCannotBeAccessed,
        path = executable.display()
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum GitRequirement {
    None,
    Create,
    SelectedRepo,
    ActiveWorktree,
}

impl GitRequirement {
    pub(super) fn met(self, view: &DesktopView) -> bool {
        let target = match self {
            Self::None => return true,
            Self::SelectedRepo => view
                .workspace
                .selected
                .and_then(|id| view.workspace.repo(id))
                .map(|repo| &repo.target),
            Self::Create | Self::ActiveWorktree => view.active_worktree(),
        };
        view.git_access.allows(
            self,
            view.default_git_status(),
            target.map(|t| t.root.as_path()),
            view.invalid_git_path(),
        )
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum GitStatus {
    #[default]
    Checking,
    Available,
    Unavailable,
}

impl GitStatus {
    fn from_probe(result: Option<bool>) -> Self {
        match result {
            Some(true) => Self::Available,
            Some(false) => Self::Unavailable,
            None => Self::Checking,
        }
    }

    fn reason(self) -> Option<&'static str> {
        use githalo::tr;
        match self {
            Self::Checking => Some(tr!(SETTINGS_PROBING_GIT_EXECUTABLE_ACTION)),
            Self::Unavailable => Some(tr!(WORKFLOW_GIT_UNAVAILABLE)),
            Self::Available => None,
        }
    }

    #[cfg(windows)]
    fn should_retry(self, configured: &str, requested: u64, current: u64) -> bool {
        self == Self::Unavailable && configured.trim().is_empty() && requested == current
    }

    fn recovered(self, ok: bool) -> bool {
        self == Self::Unavailable && ok
    }
}

#[derive(Clone, Copy)]
enum InvalidGitPath<'a> {
    Default,
    Repository(&'a Path),
}

#[derive(Default)]
pub(super) struct GitAccess {
    pub(super) applying: bool,
    synced: Option<(u64, u64)>,
    // One background check per installation, even for inherited overrides.
    probes: HashMap<ScopedGit, (u64, GitStatus)>,
}

impl GitAccess {
    fn allows(
        &self,
        requirement: GitRequirement,
        default: GitStatus,
        root: Option<&Path>,
        invalid: Option<InvalidGitPath>,
    ) -> bool {
        requirement == GitRequirement::None
            || (requirement == GitRequirement::Create
                && default == GitStatus::Available
                && !matches!(invalid, Some(InvalidGitPath::Default)))
            || root
                .is_some_and(|root| self.status_for(root, default, invalid) == GitStatus::Available)
    }

    fn status_for(
        &self,
        root: &Path,
        default: GitStatus,
        invalid: Option<InvalidGitPath>,
    ) -> GitStatus {
        let scope = ScopedGit::for_repo(root);
        match invalid {
            Some(InvalidGitPath::Default) if scope.is_none() => GitStatus::Unavailable,
            Some(InvalidGitPath::Repository(parent))
                if ScopedGit::would_use_override(parent, root) =>
            {
                GitStatus::Unavailable
            }
            _ => self.status(scope.as_ref(), default),
        }
    }

    fn request(&mut self, git: &ScopedGit, seq: u64) -> bool {
        if let Some((last, _)) = self.probes.get_mut(git) {
            if *last == seq {
                return false;
            }
            *last = seq;
        } else {
            self.probes.insert(git.clone(), (seq, GitStatus::Checking));
        }
        true
    }

    fn complete(&mut self, git: &ScopedGit, seq: u64, ok: bool) -> bool {
        if let Some((last, available)) = self.probes.get_mut(git)
            && *last == seq
        {
            let recovered = available.recovered(ok);
            *available = GitStatus::from_probe(Some(ok));
            return recovered;
        }
        false
    }

    fn status(&self, git: Option<&ScopedGit>, default: GitStatus) -> GitStatus {
        match git {
            None => default,
            Some(git) => self
                .probes
                .get(git)
                .map(|(_, status)| *status)
                .unwrap_or_default(),
        }
    }
}

impl DesktopView {
    pub(super) fn git_access_changed(&mut self, reload: bool, cx: &mut Context<Self>) {
        if reload {
            // A user-initiated Reload also requests a probe. Don't recursively probe here.
            self.workspace.dispatch(githalo::workspace::Action::Reload);
            self.sync_after_dispatch(cx);
        }
        if self.popup_menu_visible
            && let Some(handle) = self.popup_menu
        {
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
        cx.emit(GitAccessChanged);
        cx.notify();
    }

    pub(super) fn finish_git_probe(
        &mut self,
        seq: u64,
        result: Result<GitProbeResult, String>,
        cx: &mut Context<Self>,
    ) {
        if seq != self.git_probe_seq {
            return;
        }
        let recovered = self.default_git_status().recovered(result.is_ok());
        #[cfg(windows)]
        let rerouted = result
            .as_ref()
            .is_ok_and(githalo::git_env::use_probed_default);
        #[cfg(not(windows))]
        let rerouted = false;
        self.git_probing = false;
        self.git_probe_cache = Some(result);
        #[cfg(windows)]
        {
            self.git_update_probe_ready(cx);
            if let Some(Ok(probe)) = &self.git_probe_cache {
                self.watch_git_file(seq, None, &probe.executable, cx);
            } else if self.default_git_status().should_retry(
                &self.git_path,
                seq,
                self.git_probe_seq,
            ) {
                self.retry_missing_git(seq, cx);
            }
        }
        self.git_access_changed(recovered || rerouted, cx);
    }

    #[cfg(windows)]
    pub(super) fn watch_git_file(
        &self,
        seq: u64,
        scope: Option<ScopedGit>,
        executable: &Path,
        cx: &mut Context<Self>,
    ) {
        if !executable.is_absolute() {
            return;
        }
        let mut path = executable.to_owned();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(GIT_CHECK_INTERVAL).await;
                if view.read_with(cx, |v, _| v.git_probe_seq).ok() != Some(seq) {
                    return;
                }
                // Only check metadata while Git is healthy. A newer probe owns its own watch.
                let (file, error) = cx
                    .background_spawn(async move {
                        let error = missing_git_file(&path);
                        (path, error)
                    })
                    .await;
                path = file;
                if let Some(error) = error {
                    let _ = view.update(cx, |v, cx| {
                        if v.git_probe_seq != seq {
                            return;
                        }
                        if let Some(git) = scope.as_ref() {
                            v.git_access.complete(git, seq, false);
                            v.git_access_changed(false, cx);
                        } else {
                            v.finish_git_probe(seq, Err(error), cx);
                        }
                    });
                    return;
                }
            }
        })
        .detach();
    }

    #[cfg(windows)]
    fn retry_missing_git(&self, seq: u64, cx: &mut Context<Self>) {
        // This is local discovery only. Do not start update checks or poll WSL distributions.
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(GIT_CHECK_INTERVAL).await;
                let retry = view.read_with(cx, |v, _| {
                    v.default_git_status()
                        .should_retry(&v.git_path, seq, v.git_probe_seq)
                });
                if !matches!(retry, Ok(true)) {
                    return;
                }
                let result = cx
                    .background_spawn(async { githalo::git_env::probe_desktop_git(None, "") })
                    .await;
                if result.is_ok() {
                    let _ = view.update(cx, |v, cx| v.finish_git_probe(seq, result, cx));
                    return;
                }
            }
        })
        .detach();
    }

    fn default_git_status(&self) -> GitStatus {
        GitStatus::from_probe(self.git_probe_cache.as_ref().map(Result::is_ok))
    }

    // A rejected edit must not change routing. Cancel restores the saved path's status.
    fn invalid_git_path(&self) -> Option<InvalidGitPath<'_>> {
        use super::overlay::{Dialog, Overlay};
        let Some(Overlay::Dialog(Dialog::GitPathConfig(dialog))) = &self.overlay else {
            return None;
        };
        // Keep commands blocked between consecutive edits until validation succeeds.
        if matches!(dialog.probe_result, Some(Ok(_))) {
            return None;
        }
        Some(match &dialog.repo {
            Some((_, _, root)) => InvalidGitPath::Repository(root),
            None => InvalidGitPath::Default,
        })
    }

    pub(super) fn can_create_repo(&self) -> bool {
        GitRequirement::Create.met(self)
    }

    fn git_status_for(&self, root: &Path) -> GitStatus {
        self.git_access
            .status_for(root, self.default_git_status(), self.invalid_git_path())
    }

    pub(super) fn git_ready_for(&self, root: &Path) -> bool {
        self.git_status_for(root) == GitStatus::Available
    }

    pub(super) fn active_git_problem(&self) -> Option<&'static str> {
        self.git_status_for(&self.active_worktree()?.root).reason()
    }

    pub(super) fn active_git_ready(&self) -> bool {
        GitRequirement::ActiveWorktree.met(self)
    }

    pub(super) fn repo_git_ready(&self, id: WorktreeId) -> bool {
        self.workspace
            .repo(id)
            .is_some_and(|repo| self.git_ready_for(&repo.target.root))
    }

    pub(super) fn repo_and_nested_git_ready(&self, id: WorktreeId) -> bool {
        self.repo_git_ready(id)
            && self.workspace.nested.get(&id).is_none_or(|nested| {
                nested
                    .children
                    .iter()
                    .all(|&child| self.repo_git_ready(child))
            })
    }

    fn git_destination<'a>(&'a self, cx: &'a Context<Self>) -> Option<&'a Path> {
        use super::overlay::{Dialog, Overlay};
        let input = match &self.overlay {
            Some(Overlay::Dialog(Dialog::CloneRepo(form))) => &form.dest_input,
            Some(Overlay::Dialog(Dialog::InitRepo(form))) => &form.dir_input,
            _ => return None,
        };
        let path = githalo::platform::repository_path_input(input.read(cx).text());
        (!path.is_empty()).then(|| Path::new(path))
    }

    pub(super) fn destination_git_problem(&self, cx: &Context<Self>) -> Option<&'static str> {
        match self.git_destination(cx) {
            Some(root) => self.git_status_for(root).reason(),
            None if !self.can_create_repo() => self.default_git_status().reason(),
            None => None,
        }
    }

    pub(super) fn sync_git_access(&mut self, cx: &mut Context<Self>) {
        // Routing is replaced asynchronously when the user saves Git settings.
        if self.git_probe_cache.is_none() && !self.git_probing {
            return;
        }
        let seq = self.git_probe_seq;
        let version = (self.workspace.board_version, seq);
        let scan = self.git_access.synced != Some(version);
        self.git_access.synced = Some(version);
        let destination = self.git_destination(cx).map(Path::to_owned);
        let mut schedule = |root: &Path| {
            let Some(git) = ScopedGit::for_repo(root) else {
                return;
            };
            if !self.git_access.request(&git, seq) {
                return;
            }
            let check = cx.background_spawn(async move {
                let probe = git.probe();
                (git, probe)
            });
            cx.spawn(async move |view, cx| {
                let (git, probe) = check.await;
                let _ = view.update(cx, |view, cx| {
                    if view.git_probe_seq != seq {
                        return;
                    }
                    let recovered = view.git_access.complete(&git, seq, probe.is_ok());
                    #[cfg(windows)]
                    if let Ok(probe) = probe {
                        view.watch_git_file(seq, Some(git), &probe.executable, cx);
                    }
                    view.git_access_changed(recovered, cx);
                });
            })
            .detach();
        };
        if let Some(path) = destination {
            schedule(&path);
        }
        if scan {
            for repo in &self.workspace.repos {
                schedule(&repo.target.root);
            }
        }
        if let Some(linked) = &self.workspace.active_linked {
            schedule(&linked.target.root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn removing_the_watched_file_blocks_git_commands_and_preserves_local_actions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("git.exe");
        // A metadata-only fixture. Never run or change an installed executable.
        std::fs::write(&file, []).unwrap();
        let access = GitAccess::default();
        let root = Some(dir.path());
        for expected in [true, false] {
            if !expected {
                std::fs::remove_file(&file).unwrap();
            }
            let failure = missing_git_file(&file);
            if !expected {
                assert!(failure.as_ref().unwrap().contains("git.exe"));
            }
            let status = GitStatus::from_probe(Some(failure.is_none()));
            for requirement in [
                GitRequirement::Create,
                GitRequirement::SelectedRepo,
                GitRequirement::ActiveWorktree,
            ] {
                assert_eq!(access.allows(requirement, status, root, None), expected);
            }
            assert_eq!(
                access.allows(GitRequirement::Create, status, None, None),
                expected
            );
            assert!(access.allows(GitRequirement::None, status, root, None));
        }
        assert!(missing_git_file(Path::new("/usr/bin/git")).is_none());
    }

    #[test]
    #[cfg(windows)]
    fn a_validated_override_that_disappears_cannot_fall_back_to_the_default() {
        use githalo::git_env::set_test_repo_override;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mock-git.cmd");
        std::fs::write(&file, "@echo git version 2.46.1.windows.1\r\n").unwrap();
        let root = dir.path().join("repo");
        let nested = root.join("child");
        set_test_repo_override(&root, Some(&file));
        let scope = ScopedGit::for_repo(&nested).unwrap();
        let mut access = GitAccess::default();
        let allowed = |access: &GitAccess| {
            access.allows(
                GitRequirement::ActiveWorktree,
                GitStatus::Available,
                Some(&nested),
                None,
            )
        };
        assert!(access.request(&scope, 1));
        let probe = scope.probe().unwrap();
        access.complete(&scope, 1, true);
        assert!(allowed(&access));
        std::fs::remove_file(&file).unwrap();
        assert!(missing_git_file(&probe.executable).is_some());
        assert!(scope.probe().is_err());
        access.complete(&scope, 1, false);
        assert!(!allowed(&access));
        set_test_repo_override(&root, None);
        assert!(allowed(&access));
    }

    #[test]
    fn invalid_default_path_blocks_only_default_commands_until_cancel_or_correction() {
        use GitStatus::Available;
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path());
        let mut access = GitAccess::default();
        let wsl = Path::new(r"\\wsl.localhost\Ubuntu\home\work");
        let git = ScopedGit::for_repo(wsl).unwrap();
        assert!(access.request(&git, 1));
        access.complete(&git, 1, true);
        for invalid in [None, Some(InvalidGitPath::Default), None] {
            for requirement in [
                GitRequirement::Create,
                GitRequirement::SelectedRepo,
                GitRequirement::ActiveWorktree,
            ] {
                assert_eq!(
                    access.allows(requirement, Available, root, invalid),
                    invalid.is_none()
                );
                assert!(access.allows(requirement, Available, Some(wsl), invalid));
            }
            assert!(access.allows(GitRequirement::None, Available, root, invalid));
        }
    }

    #[test]
    fn invalid_repo_path_and_disappearing_override_respect_nested_overrides_and_newer_probes() {
        use GitStatus::{Available, Unavailable};
        use githalo::git_env::set_test_repo_override;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let child = root.join("child");
        let independent = root.join("independent");
        let other = dir.path().join("repo-other");
        set_test_repo_override(&root, Some(&dir.path().join("first/git.exe")));
        set_test_repo_override(&independent, Some(&dir.path().join("second/git.exe")));
        let mut access = GitAccess::default();
        let git = ScopedGit::for_repo(&root).unwrap();
        for target in [&root, &independent] {
            let scope = ScopedGit::for_repo(target).unwrap();
            assert!(access.request(&scope, 1));
            access.complete(&scope, 1, true);
        }
        let invalid = Some(InvalidGitPath::Repository(&root));
        for path in [&root, &child] {
            assert_eq!(access.status_for(path, Available, invalid), Unavailable);
            assert_eq!(access.status_for(path, Available, None), Available);
            assert_eq!(
                access.status_for(path, Available, Some(InvalidGitPath::Default)),
                Available
            );
        }
        for path in [&independent, &other] {
            assert_eq!(access.status_for(path, Available, invalid), Available);
        }
        access.complete(&git, 1, false);
        assert_eq!(access.status_for(&child, Available, None), Unavailable);
        assert_eq!(access.status_for(&independent, Available, None), Available);
        assert!(access.request(&git, 2));
        assert!(access.complete(&git, 2, true));
        access.complete(&git, 1, false);
        assert_eq!(access.status_for(&child, Available, None), Available);
        set_test_repo_override(&root, None);
        set_test_repo_override(&independent, None);
    }

    #[cfg(windows)]
    #[test]
    fn default_git_recovery_releases_menu_and_toolbar_gates_without_changing_selection() {
        let access = GitAccess::default();
        let root = tempfile::tempdir().unwrap();
        let missing = GitStatus::from_probe(Some(false));
        let ready = GitStatus::from_probe(Some(true));
        assert!(missing.should_retry("", 1, 1));
        assert!(!missing.should_retry("", 1, 2));
        assert!(!missing.should_retry(r"C:\custom\git.exe", 1, 1));
        assert!(missing.recovered(true));
        assert!(!ready.recovered(true));
        assert!(!ready.should_retry("", 1, 1));
        for requirement in [
            GitRequirement::Create,
            GitRequirement::SelectedRepo,
            GitRequirement::ActiveWorktree,
        ] {
            for status in [missing, GitStatus::Checking, ready] {
                assert_eq!(
                    access.allows(requirement, status, Some(root.path()), None),
                    status == ready,
                    "{requirement:?} {status:?}"
                );
            }
        }
        assert!(access.allows(GitRequirement::Create, ready, None, None));
        assert!(!access.allows(GitRequirement::ActiveWorktree, ready, None, None));
        assert!(access.allows(GitRequirement::None, missing, None, None));
    }

    #[test]
    fn fixing_a_repo_override_unlocks_inherited_commands_even_without_global_git() {
        use githalo::git_env::{probe_git_executable, set_test_repo_override};
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested");
        let mut access = GitAccess::default();
        let exe = probe_git_executable("").unwrap().executable;
        let missing = root.path().join("missing-git.exe");
        for (path, expected) in [(&missing, false), (&exe, true)] {
            set_test_repo_override(root.path(), Some(path));
            let git = ScopedGit::for_repo(&nested).unwrap();
            assert!(access.request(&git, 1));
            access.complete(&git, 1, git.probe().is_ok());
            for target in [root.path(), &nested] {
                assert_eq!(
                    access.allows(
                        GitRequirement::ActiveWorktree,
                        GitStatus::Unavailable,
                        Some(target),
                        None
                    ),
                    expected
                );
            }
        }
        set_test_repo_override(root.path(), None);
        assert!(!access.allows(
            GitRequirement::ActiveWorktree,
            GitStatus::Unavailable,
            Some(&nested),
            None
        ));
    }

    #[test]
    fn missing_override_blocks_only_its_subtree_even_with_a_healthy_default() {
        use githalo::git_env::set_test_repo_override;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let missing = root.join("missing-git.exe");
        set_test_repo_override(root, Some(&missing));
        let inherited = ScopedGit::for_repo(&root.join("nested")).unwrap();
        let mut access = GitAccess::default();
        assert!(access.request(&inherited, 1));
        access.complete(&inherited, 1, inherited.probe().is_ok());
        let installed = GitStatus::Available;
        assert_eq!(
            access.status(ScopedGit::for_repo(root).as_ref(), installed),
            GitStatus::Unavailable
        );
        set_test_repo_override(root, None);
        assert_eq!(
            access.status(ScopedGit::for_repo(root).as_ref(), installed),
            installed
        );
    }

    #[test]
    fn wsl_and_native_git_have_independent_availability_and_recover_after_recheck() {
        let ubuntu = ScopedGit::for_repo(Path::new(r"\\wsl.localhost\Ubuntu\home\repo")).unwrap();
        let same = ScopedGit::for_repo(Path::new(r"\\wsl$\Ubuntu\other")).unwrap();
        let debian = ScopedGit::for_repo(Path::new(r"\\wsl$\Debian\home\repo")).unwrap();
        use GitStatus::*;
        let mut access = GitAccess::default();
        assert_eq!(access.status(None, Unavailable), Unavailable);
        assert_eq!(access.status(None, Available), Available);
        assert_eq!(access.status(Some(&ubuntu), Available), Checking);
        assert!(access.request(&ubuntu, 1));
        assert!(!access.request(&same, 1));
        assert!(access.request(&debian, 1));
        assert!(!access.complete(&ubuntu, 1, true));
        access.complete(&debian, 1, false);
        assert_eq!(access.status(Some(&same), Unavailable), Available);
        assert_eq!(access.status(Some(&debian), Available), Unavailable);
        assert!(access.request(&ubuntu, 2));
        access.complete(&ubuntu, 2, false);
        assert!(!access.complete(&ubuntu, 1, true));
        assert_eq!(access.status(Some(&ubuntu), Available), Unavailable);
        assert!(access.request(&ubuntu, 3));
        assert!(access.complete(&ubuntu, 3, true));
        assert_eq!(access.status(Some(&ubuntu), Unavailable), Available);
    }
}
