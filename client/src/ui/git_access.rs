use super::DesktopView;
use githalo::git_env::{GitProbeResult, ScopedGit};
use githalo::workspace::{Action, GroupId, WorktreeId};
use gpui::{AppContext, Context};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub(super) struct GitAccessChanged;
impl gpui::EventEmitter<GitAccessChanged> for DesktopView {}

#[cfg(windows)]
const GIT_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GitFileState {
    Missing,
    Present {
        created: u64,
        modified: u64,
        size: u64,
    },
}

#[cfg(windows)]
impl GitFileState {
    fn changed_from(self, previous: Option<Self>) -> bool {
        previous.map_or(self == Self::Missing, |old| old != self)
    }

    fn read(executable: &Path) -> Self {
        use std::os::windows::fs::MetadataExt;
        match std::fs::metadata(executable) {
            Ok(meta) if meta.is_file() => Self::Present {
                created: meta.creation_time(),
                modified: meta.last_write_time(),
                size: meta.file_size(),
            },
            _ => Self::Missing,
        }
    }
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
    #[cfg(windows)]
    version_warnings: HashMap<ScopedGit, String>,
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
            #[cfg(windows)]
            if !ok {
                self.version_warnings.remove(git);
            }
            return recovered;
        }
        false
    }

    #[cfg(windows)]
    fn record_version(&mut self, git: &ScopedGit, probe: &GitProbeResult) -> bool {
        if let Some(warning) = super::git_update::version_warning(probe) {
            self.version_warnings.insert(git.clone(), warning);
            false
        } else {
            self.version_warnings.remove(git).is_some()
        }
    }

    #[cfg(windows)]
    pub(super) fn version_warning(&self, root: &Path) -> Option<&str> {
        if self.version_warnings.is_empty() || githalo::wsl::is_wsl_path(root) {
            return None;
        }
        self.version_warnings
            .get(&ScopedGit::for_repo(root)?)
            .map(String::as_str)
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

// A probe started before a path change or verified installation must not
// overwrite the version now displayed in Preferences and the status bar.
fn publish_git_probe(
    cache: &mut Option<Result<GitProbeResult, String>>,
    current: u64,
    seq: u64,
    result: Result<GitProbeResult, String>,
) -> Option<bool> {
    if seq != current {
        return None;
    }
    // Both probes can succeed even when the previous Git could not read
    // repositories. Refresh stale reads once, not on every window activation.
    let changed = matches!((cache.as_ref(), &result), (Some(Ok(old)), Ok(new))
        if old.version_line != new.version_line
            || (old.executable != new.executable
                && githalo::platform::display_path(&old.executable) != githalo::platform::display_path(&new.executable)));
    *cache = Some(result);
    Some(changed)
}

// The picker and a drop can arrive before the first probe finishes or before
// the next retry sees a new installation. Keep the original paths and group.
#[cfg(windows)]
#[derive(Default)]
pub(super) struct PendingRepoOpens(Vec<(Vec<PathBuf>, Option<GroupId>)>);

#[cfg(windows)]
impl PendingRepoOpens {
    fn submit(
        &mut self,
        paths: Vec<PathBuf>,
        group: Option<GroupId>,
        status: GitStatus,
        configured: &str,
    ) -> Option<Action> {
        if status != GitStatus::Available
            && configured.trim().is_empty()
            && paths.iter().any(|path| ScopedGit::for_repo(path).is_none())
        {
            self.0.push((paths, group));
            return None;
        }
        Some(Action::AddRepos { paths, group })
    }

    fn finish(&mut self, available: bool) -> impl Iterator<Item = Action> + use<> {
        std::mem::take(&mut self.0)
            .into_iter()
            .filter_map(move |(mut paths, group)| {
                if !available {
                    // A missing Git must not turn a repository into a container scan.
                    paths.retain(|path| ScopedGit::for_repo(path).is_some());
                }
                (!paths.is_empty()).then_some(Action::AddRepos { paths, group })
            })
    }
}

impl DesktopView {
    pub(super) fn open_repository_paths(
        &mut self,
        paths: Vec<PathBuf>,
        group: Option<GroupId>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        let Some(action) =
            self.pending_repo_opens
                .submit(paths, group, self.default_git_status(), &self.git_path)
        else {
            // An in-flight startup probe may predate the installation.
            if self.pending_repo_opens.0.len() == 1 {
                self.refresh_global_git_probe(cx);
            }
            return;
        };
        #[cfg(not(windows))]
        let action = Action::AddRepos { paths, group };
        self.dispatch(action, cx);
    }

    pub(super) fn git_access_changed(&mut self, reload: bool, cx: &mut Context<Self>) {
        if reload {
            // A user-initiated Reload also requests a probe. Don't recursively probe here.
            self.workspace.dispatch(githalo::workspace::Action::Reload);
            self.sync_after_dispatch(cx);
        }
        #[cfg(windows)]
        if !self.git_probing
            && !self.pending_repo_opens.0.is_empty()
            && let Some(result) = &self.git_probe_cache
        {
            if let Err(error) = result {
                self.notice = Some(error.clone());
            }
            for action in self.pending_repo_opens.finish(result.is_ok()) {
                self.dispatch(action, cx);
            }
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
        let recovered = self.default_git_status().recovered(result.is_ok());
        let Some(changed) =
            publish_git_probe(&mut self.git_probe_cache, self.git_probe_seq, seq, result)
        else {
            return;
        };
        #[cfg(windows)]
        let rerouted = self
            .git_probe_cache
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .is_some_and(githalo::git_env::use_probed_default);
        #[cfg(not(windows))]
        let rerouted = false;
        self.git_probing = false;
        #[cfg(windows)]
        {
            if changed {
                self.git_update.target_changed();
            }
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
        self.git_access_changed(recovered || rerouted || changed, cx);
    }

    #[cfg(windows)]
    pub(super) fn watch_git_file(
        &self,
        seq: u64,
        scope: Option<ScopedGit>,
        executable: &Path,
        cx: &mut Context<Self>,
    ) {
        // Never start a WSL distribution just to observe an executable.
        if !executable.is_absolute() || githalo::wsl::is_wsl_path(executable) {
            return;
        }
        let mut path = executable.to_owned();
        cx.spawn(async move |view, cx| {
            let mut previous = None;
            loop {
                if previous.is_some() {
                    cx.background_executor().timer(GIT_CHECK_INTERVAL).await;
                }
                if view.read_with(cx, |v, _| v.git_probe_seq).ok() != Some(seq) {
                    return;
                }
                // Only check metadata while Git is healthy. A newer probe owns its own watch.
                let (file, state) = cx
                    .background_spawn(async move {
                        let state = GitFileState::read(&path);
                        (path, state)
                    })
                    .await;
                path = file;
                if !state.changed_from(previous.replace(state)) {
                    continue;
                }
                let keep_watching = view.update(cx, |v, cx| {
                    if v.git_probe_seq != seq {
                        return false;
                    }
                    if state != GitFileState::Missing {
                        // A new generation also rechecks repository overrides.
                        v.refresh_global_git_probe(cx);
                        return false;
                    }
                    if let Some(git) = scope.as_ref() {
                        v.git_access.complete(git, seq, false);
                        v.git_access_changed(false, cx);
                        true
                    } else {
                        let error = githalo::tr_format!(
                            GitPathPathDoesNotExistOrCannotBeAccessed,
                            path = githalo::platform::path_text(&path)
                        );
                        v.finish_git_probe(seq, Err(error), cx);
                        // System Git already has a PATH/registry discovery loop.
                        !v.git_path.trim().is_empty()
                    }
                });
                if !matches!(keep_watching, Ok(true)) {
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
                    let recovered = if let Ok(probe) = probe {
                        let upgraded = view.git_access.record_version(&git, &probe);
                        view.watch_git_file(seq, Some(git), &probe.executable, cx);
                        recovered || upgraded
                    } else {
                        recovered
                    };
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
    fn first_open_waits_for_current_git_and_is_dispatched_once() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join("new git.cmd");
        let probe = || githalo::git_env::probe_desktop_git(None, git.to_str().unwrap());
        let mut cache = Some(probe());
        assert!(cache.as_ref().unwrap().is_err());
        let mut pending = PendingRepoOpens::default();
        let folder = dir.path().join("first repo");
        let file = folder.join("file.txt");
        for (path, status) in [
            (&folder, GitStatus::Unavailable),
            (&file, GitStatus::Checking),
        ] {
            assert!(
                pending
                    .submit(vec![path.clone()], None, status, "")
                    .is_none()
            );
        }
        std::fs::write(&git, "@echo git version 2.43.0.windows.1\r\n").unwrap();
        assert_eq!(
            publish_git_probe(&mut cache, 2, 1, Err("stale".into())),
            None
        );
        assert_eq!(publish_git_probe(&mut cache, 2, 2, probe()), Some(false));
        let ready = cache.as_ref().unwrap().is_ok();
        assert!(ready);
        let mut opens = pending.finish(ready);
        for path in [folder, file] {
            assert!(
                matches!(opens.next(), Some(Action::AddRepos { paths, group: None }) if paths == [path])
            );
        }
        assert!(opens.next().is_none());
        assert!(pending.finish(true).next().is_none());
        assert!(
            pending
                .submit(vec![dir.path().to_owned()], None, GitStatus::Available, "")
                .is_some()
        );
    }

    #[cfg(windows)]
    #[test]
    fn failed_first_open_does_not_scan_or_replay_and_preserves_independent_git_paths() {
        let dir = tempfile::tempdir().unwrap();
        let native = dir.path().join("default");
        let custom = dir.path().join("custom");
        let wsl = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\repo");
        githalo::git_env::set_test_repo_override(&custom, Some(&dir.path().join("git.exe")));
        let mut pending = PendingRepoOpens::default();
        let missing = GitStatus::Unavailable;
        assert!(
            pending
                .submit(vec![native.clone()], None, missing, "")
                .is_none()
        );
        assert!(pending.finish(false).next().is_none());
        assert!(pending.finish(true).next().is_none());
        for path in [&custom, &wsl] {
            assert!(
                pending
                    .submit(vec![path.clone()], None, missing, "")
                    .is_some()
            );
        }
        assert!(
            pending
                .submit(vec![native.clone()], None, missing, "custom.exe")
                .is_some()
        );
        assert!(
            pending
                .submit(vec![native, wsl.clone(), custom.clone()], None, missing, "")
                .is_none()
        );
        assert!(
            matches!(pending.finish(false).next(), Some(Action::AddRepos { paths, .. }) if paths == [wsl, custom.clone()])
        );
        githalo::git_env::set_test_repo_override(&custom, None);
    }

    #[cfg(windows)]
    #[test]
    fn replacing_git_in_place_refreshes_the_warning_without_polling_unchanged_versions() {
        use super::super::git_update::version_warning;
        use githalo::git_env::probe_desktop_git;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mock-git.cmd");
        let probe = || probe_desktop_git(None, path.to_str().unwrap()).unwrap();
        std::fs::write(&path, "@echo git version 2.30.2.windows.1\r\n").unwrap();
        let old = GitFileState::read(&path);
        assert!(!old.changed_from(None));
        assert!(!GitFileState::read(&path).changed_from(Some(old)));
        assert!(version_warning(&probe()).is_some());

        // Change the length too, independent of filesystem timestamp resolution.
        std::fs::write(&path, "@echo off\r\necho git version 2.43.0.windows.1\r\n").unwrap();
        let updated = GitFileState::read(&path);
        assert!(updated.changed_from(Some(old)));
        assert!(updated.changed_from(Some(GitFileState::Missing)));
        assert!(version_warning(&probe()).is_none());
        assert!(!GitFileState::read(&path).changed_from(Some(updated)));
    }

    #[cfg(windows)]
    #[test]
    fn returning_from_setup_to_the_same_path_does_not_reload_or_clear_success() {
        let mut git = GitProbeResult {
            executable: r"\\?\C:\Program Files\Git\cmd\git.exe".into(),
            version_line: "git version 2.56.1.windows.2".into(),
            is_system_default: true,
            supports_windows_update: true,
        };
        let mut cache = Some(Ok(git.clone()));
        git.executable = r"C:\Program Files\Git\cmd\git.exe".into();
        assert_eq!(publish_git_probe(&mut cache, 2, 2, Ok(git)), Some(false));
    }

    #[cfg(windows)]
    #[test]
    fn replacing_supported_git_with_an_older_build_restores_the_warning() {
        use super::super::git_update::version_warning;
        use githalo::git_env::probe_desktop_git;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mock-git.cmd");
        let read = || probe_desktop_git(None, path.to_str().unwrap()).unwrap();
        std::fs::write(&path, "@echo git version 2.43.0.windows.1\r\n").unwrap();
        let original = GitFileState::read(&path);
        let supported = read();
        assert!(version_warning(&supported).is_none());
        let mut cache = Some(Ok(supported.clone()));

        // Same path and size. Set a distinct timestamp even on coarse filesystems.
        std::fs::write(&path, "@echo git version 2.42.9.windows.1\r\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
            .unwrap();
        assert!(GitFileState::read(&path).changed_from(Some(original)));
        assert_eq!(publish_git_probe(&mut cache, 2, 2, Ok(read())), Some(true));
        assert_eq!(publish_git_probe(&mut cache, 2, 1, Ok(supported)), None);
        let warning = version_warning(cache.as_ref().unwrap().as_ref().unwrap()).unwrap();
        assert!(warning.contains("2.42.9") && warning.contains("2.43.0"));
        assert_eq!(publish_git_probe(&mut cache, 3, 3, Ok(read())), Some(false));
    }

    #[cfg(windows)]
    #[test]
    fn changing_the_default_executable_clears_the_warning_and_ignores_late_results() {
        use super::super::git_update::version_warning;
        use githalo::git_env::probe_desktop_git;
        let dir = tempfile::tempdir().unwrap();
        let select = |name: &str, version: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("@echo git version {version}.windows.1\r\n")).unwrap();
            probe_desktop_git(None, path.to_str().unwrap()).unwrap()
        };
        let old = select("old.cmd", "2.42.9");
        for version in ["2.43.0", "2.56.1"] {
            let mut cache = Some(Ok(old.clone()));
            let selected = select("new.cmd", version);
            assert!(version_warning(&old).is_some());
            assert!(version_warning(&selected).is_none());
            assert_eq!(
                publish_git_probe(&mut cache, 2, 2, Ok(selected.clone())),
                Some(true)
            );
            assert!(publish_git_probe(&mut cache, 2, 1, Ok(old.clone())).is_none());
            let current = cache.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(current, &selected);
            assert!(version_warning(current).is_none());

            assert_eq!(
                publish_git_probe(&mut cache, 3, 3, Ok(old.clone())),
                Some(true)
            );
            assert!(publish_git_probe(&mut cache, 3, 2, Ok(selected)).is_none());
            let current = cache.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(current.executable, old.executable);
            assert!(version_warning(current).is_some());
        }
    }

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
            let missing = GitFileState::read(&file) == GitFileState::Missing;
            if !expected {
                assert!(missing);
            }
            let status = GitStatus::from_probe(Some(!missing));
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
    }

    #[test]
    #[cfg(windows)]
    fn old_repository_git_warns_only_for_its_scope_until_corrected() {
        use githalo::git_env::set_test_repo_override;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let executable = dir.path().join("git.exe");
        set_test_repo_override(&root, Some(&executable));
        let scope = ScopedGit::for_repo(&root).unwrap();
        let mut access = GitAccess::default();
        let mut probe = GitProbeResult {
            executable,
            version_line: "git version 2.30.2.windows.1".into(),
            is_system_default: false,
            supports_windows_update: false,
        };
        access.request(&scope, 1);
        access.complete(&scope, 1, true);
        assert!(!access.record_version(&scope, &probe));
        assert!(
            access
                .version_warning(&root.join("nested"))
                .unwrap()
                .contains("2.43.0")
        );
        assert!(access.version_warning(dir.path()).is_none());
        probe.version_line = "git version 2.43.0.windows.1".into();
        assert!(access.record_version(&scope, &probe));
        assert!(access.version_warning(&root).is_none());
        assert!(!access.record_version(&scope, &probe));
        probe.version_line = "git version 2.42.9.windows.1".into();
        assert!(!access.record_version(&scope, &probe));
        assert!(access.version_warning(&root).unwrap().contains("2.42.9"));
        assert!(access.version_warning(dir.path()).is_none());
        set_test_repo_override(&root, None);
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
        assert_eq!(GitFileState::read(&probe.executable), GitFileState::Missing);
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
