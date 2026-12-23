use super::*;
use Command::*;
use githalo::staging::{ChangeKind, ChangesSnapshot, DiffSide, FileChange};
use gpui::SharedString;
use std::rc::Rc;
use std::sync::Arc;

pub(super) const FILE_LOG_SHORTCUT: &str = "Ctrl+L";

pub(super) fn close_repository_hint(profile: bool) -> &'static str {
    if cfg!(windows) && profile {
        "Ctrl+F4"
    } else {
        ""
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Pull,
    Sync,
    Push,
    PushTo,
    Commit,
    Stage,
    Index,
    Unstage,
    Discard,
    Clean,
    SaveStash,
    ApplyStash,
    StashSelection,
    Log,
    Blame,
    Investigate,
    Flow,
    Merge,
    Rebase,
    Checkout,
    Reset,
    Pick,
    Revert,
    Show,
    Open,
    OpenFile,
    Reveal,
    Edit,
    SetExec,
    UnsetExec,
    Rename,
    Conflict,
    Resolve,
    Ignore,
    Assume,
    Skip,
    Remove,
    Delete,
    CopyName,
    CopyPath,
    CopyRelative,
    Directory,
    Root,
    Review,
    Switch,
    Refresh,
    NewBranch,
    Fetch,
    Shelve,
    CopyBranch,
    BranchLog,
    BranchPush,
    BranchPushTo,
    BranchRename,
    BranchDelete,
    ResetAdvanced,
    SetTracked,
    StopTracking,
    FormatPatch,
    FastForward,
    RepoLog,
    HistoryLog,
    ResetCommit,
    UndoLastCommit,
    RepoSettings,
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
pub(super) struct Invoke(pub(super) Command);

impl Command {
    fn requires_git(self) -> bool {
        !matches!(
            self,
            Edit | OpenFile
                | Reveal
                | CopyName
                | CopyPath
                | CopyRelative
                | Directory
                | Root
                | CopyBranch
                | RepoSettings
        )
    }

    pub(super) fn descriptor(self) -> (&'static str, Icon) {
        match self {
            Pull => (tr!(WORKFLOW_PULL), Icon::Download),
            Sync => (tr!(WORKFLOW_SYNC), Icon::Sync),
            Push => (tr!(WORKFLOW_PUSH), Icon::Upload),
            PushTo => (tr!(WORKFLOW_PUSH_TO), Icon::Upload),
            Commit => (tr!(WORKFLOW_COMMIT), Icon::Stack),
            Stage => (tr!(WORKFLOW_STAGE), Icon::DiffApplyRight),
            Index => (tr!(WORKFLOW_INDEX), Icon::IndexEditor),
            Unstage => (tr!(WORKFLOW_UNSTAGE), Icon::DiffApplyLeft),
            Discard => (tr!(WORKFLOW_DISCARD_FILE), Icon::Rollback),
            Clean => (tr!(CLEAN_TITLE), Icon::Rollback),
            SaveStash => (tr!(WORKFLOW_STASH), Icon::SaveStash),
            ApplyStash => (tr!(WORKFLOW_APPLY), Icon::ApplyStash),
            StashSelection => (tr!(WORKFLOW_STASH_SELECTION), Icon::SaveStash),
            Log => (tr!(WORKFLOW_HISTORY), Icon::HistoryClock),
            Blame => (tr!(WORKFLOW_BLAME), Icon::ListTree),
            Investigate => (tr!(WORKFLOW_INVESTIGATE), Icon::Search),
            Flow => (tr!(WORKFLOW_FLOW), Icon::Branch),
            Merge => (tr!(WORKFLOW_MERGE), Icon::Merge),
            Rebase => (tr!(WORKFLOW_REBASE), Icon::Target),
            Checkout => (tr!(WORKFLOW_CHECKOUT), Icon::Branch),
            Reset => (tr!(WORKFLOW_RESET), Icon::Rollback),
            Pick => (tr!(WORKFLOW_PICK), Icon::CherryPick),
            Revert => (tr!(WORKFLOW_REVERT), Icon::DiffRevert),
            Show => (tr!(WORKFLOW_SHOW), Icon::Compare),
            Open => (tr!(WORKFLOW_OPEN), Icon::File),
            OpenFile => (tr!(WORKFLOW_OPEN_FILE), Icon::File),
            Reveal => (tr!(WORKFLOW_EXPLORER), Icon::Folder),
            Edit => (tr!(COMMON_EDIT), Icon::File),
            SetExec => (tr!(WORKFLOW_SET_EXEC), Icon::File),
            UnsetExec => (tr!(WORKFLOW_UNSET_EXEC), Icon::File),
            Rename => (tr!(COMMON_RENAME_ACTION), Icon::File),
            Conflict => (tr!(WORKFLOW_CONFLICT), Icon::Compare),
            Resolve => (tr!(WORKFLOW_RESOLVE), Icon::Compare),
            Ignore => (tr!(WORKFLOW_IGNORE), Icon::EyeOff),
            Assume => (tr!(WORKFLOW_ASSUME), Icon::EyeOff),
            Skip => (tr!(WORKFLOW_SKIP), Icon::EyeOff),
            Remove => (tr!(WORKFLOW_REMOVE), Icon::Minus),
            Delete => (tr!(WORKFLOW_DELETE), Icon::Close),
            CopyName => (tr!(WORKFLOW_COPY_NAME), Icon::Copy),
            CopyPath => (tr!(WORKFLOW_COPY_PATH), Icon::Copy),
            CopyRelative => (tr!(COMMON_COPY_RELATIVE_PATH), Icon::Copy),
            Directory => (tr!(WORKFLOW_DIRECTORY), Icon::Folder),
            Root => (tr!(WORKFLOW_ROOT), Icon::RepoBook),
            Review => (tr!(WORKFLOW_CREATE_REVIEW), Icon::Eye),
            Switch => (tr!(WORKFLOW_SWITCH_BRANCH), Icon::Branch),
            Refresh => (tr!(CHANGE_REFRESH), Icon::Refresh),
            NewBranch => (tr!(WORKFLOW_NEW_BRANCH), Icon::Branch),
            Fetch => (tr!(MENU_FETCH), Icon::Fetch),
            Shelve => (tr!(COMMIT_SHELVE_FILE_ACTION), Icon::Shelve),
            CopyBranch => (tr!(COMMON_COPY), Icon::Copy),
            BranchLog => Log.descriptor(),
            HistoryLog => Log.descriptor(),
            ResetCommit => Reset.descriptor(),
            UndoLastCommit => (tr!(WORKFLOW_UNDO_LAST_COMMIT), Icon::Rollback),
            RepoSettings => (tr!(WORKFLOW_REPO_SETTINGS), Icon::Settings),
            RepoLog => (tr!(WORKFLOW_LOG), Icon::HistoryClock),
            BranchPush => Push.descriptor(),
            BranchPushTo => PushTo.descriptor(),
            BranchRename => (tr!(COMMON_RENAME_ACTION), Icon::File),
            BranchDelete => (tr!(WORKFLOW_DELETE), Icon::Rollback),
            ResetAdvanced => (tr!(WORKFLOW_RESET_ADVANCED), Icon::Rollback),
            SetTracked => (tr!(WORKFLOW_SET_TRACKED), Icon::Branch),
            StopTracking => (tr!(WORKFLOW_STOP_TRACKING), Icon::Branch),
            FormatPatch => (tr!(WORKFLOW_FORMAT_PATCH), Icon::File),
            FastForward => (tr!(WORKFLOW_FAST_FORWARD), Icon::Branch),
        }
    }

    pub(super) fn label(self) -> &'static str {
        if self == Sync {
            tr!(SYNC_TITLE)
        } else {
            self.descriptor().0
        }
    }
    fn branch_action(self) -> bool {
        matches!(
            self,
            Merge
                | Rebase
                | Checkout
                | Reset
                | CopyBranch
                | BranchLog
                | BranchPush
                | BranchPushTo
                | BranchRename
                | BranchDelete
                | ResetAdvanced
                | SetTracked
                | StopTracking
                | FormatPatch
                | FastForward
        )
    }

    // Keep GPUI keystrokes and their menu labels together. Contexts live in workflow::bindings.
    pub(super) fn shortcut(self, profile: bool) -> (&'static str, &'static str) {
        match self {
            Show => ("f4", "F4"),
            Refresh => ("f5", "F5"),
            Commit => (primary_keystroke!("k"), concat!(primary_key!(), "K")),
            Index => ("ctrl-alt-t", "Ctrl+Alt+T"),
            UndoLastCommit => ("ctrl-alt-r", "Ctrl+Alt+R"),
            BranchRename => ("f2", "F2"),
            BranchDelete => ("delete", "Delete"),
            Pull if !profile => (primary_keystroke!("t"), concat!(primary_key!(), "T")),
            Fetch if !profile => (
                primary_keystroke!("shift-t"),
                concat!(primary_key!(shift), "T"),
            ),
            Push if !profile => (
                primary_keystroke!("shift-k"),
                concat!(primary_key!(shift), "K"),
            ),
            CopyRelative if !profile => (primary_keystroke!("c"), concat!(primary_key!(), "C")),
            _ if !profile => ("", ""),
            Pull => ("alt-pagedown", "Alt+PgDn"),
            Push | BranchPush => ("alt-pageup", "Alt+PgUp"),
            PushTo | BranchPushTo => ("alt-shift-pageup", "Alt+Shift+PgUp"),
            Sync => ("ctrl-y", "Ctrl+Y"),
            RepoSettings => ("alt-enter", "Alt+Enter"),
            NewBranch => ("f7", "F7"),
            Open => ("enter", "Enter"),
            Edit => ("ctrl-e", "Ctrl+E"),
            Log | RepoLog | BranchLog | HistoryLog => ("ctrl-l", FILE_LOG_SHORTCUT),
            Blame => ("ctrl-shift-l", "Ctrl+Shift+L"),
            Investigate => ("ctrl-alt-shift-l", "Ctrl+Alt+Shift+L"),
            Stage => ("ctrl-t", "Ctrl+T"),
            Unstage => ("ctrl-shift-t", "Ctrl+Shift+T"),
            Rename => ("f2", "F2"),
            Ignore => ("ctrl-i", "Ctrl+I"),
            Discard => ("ctrl-z", "Ctrl+Z"),
            Remove => ("ctrl--", "Ctrl+-"),
            Delete => ("delete", "Delete"),
            CopyPath => ("alt-insert", "Alt+Insert"),
            CopyRelative => ("alt-shift-insert", "Alt+Shift+Insert"),
            CopyBranch => ("ctrl-c", "Ctrl+C"),
            Checkout => ("ctrl-g", "Ctrl+G"),
            Merge => ("ctrl-m", "Ctrl+M"),
            Rebase => ("ctrl-d", "Ctrl+D"),
            Reset | ResetCommit => ("ctrl-r", "Ctrl+R"),
            ResetAdvanced => ("ctrl-shift-r", "Ctrl+Shift+R"),
            _ => ("", ""),
        }
    }

    pub(super) fn hint(self, profile: bool) -> &'static str {
        self.shortcut(profile).1
    }
    pub(super) fn file_operation(self) -> Option<githalo::staging::FileOperation> {
        use githalo::staging::FileOperation as Op;
        Some(match self {
            StashSelection => Op::Stash {
                include_staged: true,
            },
            SetExec | UnsetExec => Op::Executable(self == SetExec),
            Assume => Op::Assume,
            Skip => Op::Skip,
            Remove => Op::Remove,
            Delete => Op::Delete,
            _ => return None,
        })
    }
}

pub(super) const FILE_MENU: &[&[Command]] = &[
    &[Open, OpenFile, Reveal, Edit, SetExec, UnsetExec],
    &[Show, Log, Blame, Investigate],
    &[Commit, StashSelection],
    &[Stage, Unstage, Index, Rename],
    &[Conflict, Resolve],
    &[Ignore, Assume, Skip, Discard, Remove, Delete],
    &[CopyName, CopyPath, CopyRelative],
    &[Directory, Root],
];

pub(super) const LOCAL_BRANCH_MENU: &[&[Command]] = &[
    &[Checkout],
    &[Merge, Rebase],
    &[BranchPush, BranchPushTo],
    &[BranchLog, BranchRename],
    &[Reset, ResetAdvanced, BranchDelete],
    &[SetTracked, StopTracking],
    &[CopyBranch],
    &[FormatPatch, FastForward],
];

pub(super) const BRANCH_MENU: &[&[Command]] = &[
    &[Checkout],
    &[Merge, Rebase],
    &[BranchPush, BranchPushTo],
    &[BranchLog, Reset, CopyBranch],
];

#[derive(Default)]
pub(super) struct FilePositions {
    snapshot: std::sync::Weak<ChangesSnapshot>,
    path: PathBuf,
    staged: Option<usize>,
    unstaged: Option<usize>,
}

// Keep indices without extending the lifetime of a large snapshot.
impl FilePositions {
    fn lookup(&mut self, snapshot: &Arc<ChangesSnapshot>, path: &std::path::Path) {
        if self.snapshot.as_ptr() == Arc::as_ptr(snapshot) && path == self.path {
            return;
        }
        self.snapshot = Arc::downgrade(snapshot);
        self.path.clear();
        self.path.push(path);
        self.staged = snapshot.staged.iter().position(|f| f.path == path);
        self.unstaged = snapshot.unstaged.iter().position(|f| f.path == path);
    }
}

struct SelectedFile<'a> {
    snapshot: &'a Arc<ChangesSnapshot>,
    side: DiffSide,
    file: &'a FileChange,
    staged: bool,
    unstaged: bool,
    added: bool,
    index_editable: bool,
}

impl<'a> SelectedFile<'a> {
    fn find(
        snapshot: &'a Arc<ChangesSnapshot>,
        side: DiffSide,
        path: &std::path::Path,
        positions: &mut FilePositions,
    ) -> Option<Self> {
        positions.lookup(snapshot, path);
        let staged = positions.staged.and_then(|i| snapshot.staged.get(i));
        let unstaged = positions.unstaged.and_then(|i| snapshot.unstaged.get(i));
        let file = match side {
            DiffSide::Staged => staged?,
            DiffSide::Unstaged => unstaged?,
        };
        Some(Self {
            snapshot,
            side,
            file,
            staged: staged.is_some(),
            unstaged: unstaged.is_some(),
            added: staged.is_some_and(|f| f.kind == ChangeKind::Added),
            // The editor needs the same path in HEAD, the index and the working tree.
            index_editable: snapshot.head.oid.is_some()
                && staged
                    .into_iter()
                    .chain(unstaged)
                    .all(|f| f.kind == ChangeKind::Modified),
        })
    }
    fn allows(&self, command: Command, writable: bool) -> bool {
        let conflict = matches!(self.file.kind, ChangeKind::Conflicted(_));
        let present = self.file.kind != ChangeKind::Deleted;
        let tracked = self.file.kind != ChangeKind::Untracked;
        match command {
            Stage => writable && self.unstaged && !conflict,
            Unstage => writable && self.staged && !conflict,
            Index => writable && self.index_editable,
            Conflict | Resolve => writable && conflict,
            Ignore => writable && !tracked,
            StashSelection => writable && !conflict && self.snapshot.head.oid.is_some(),
            SetExec | UnsetExec | Assume | Skip | Remove => {
                writable && !conflict && tracked && present
            }
            Investigate => tracked && !conflict && !self.added && self.snapshot.head.oid.is_some(),
            Discard | Shelve => writable && !conflict,
            Rename => writable && present && !conflict,
            Delete => {
                writable
                    && self
                        .snapshot
                        .can_delete_entry(&self.file.path, &self.file.kind)
            }
            Open | Edit | OpenFile | Reveal => {
                present
                    && (!conflict
                        || self
                            .snapshot
                            .can_delete_entry(&self.file.path, &self.file.kind))
            }
            Show | CopyPath | CopyRelative | CopyName | Directory | Root => true,
            Blame | Log => tracked && !self.added && self.snapshot.head.oid.is_some(),
            _ => false,
        }
    }

    fn log_path(&self) -> &std::path::Path {
        let previous_path = |file: &'a FileChange| {
            file.previous_path
                .as_deref()
                .filter(|_| file.kind == ChangeKind::Renamed)
                .unwrap_or(&file.path)
        };
        let path = previous_path(self.file);
        if self.side == DiffSide::Staged {
            return path;
        }
        self.snapshot
            .staged
            .iter()
            .find(|file| file.path == path && file.kind == ChangeKind::Renamed)
            .map_or(path, previous_path)
    }
}

pub(super) struct Availability<'a> {
    view: &'a DesktopView,
    file: Option<SelectedFile<'a>>,
    writable: bool,
    git_ready: bool,
}
impl<'a> Availability<'a> {
    pub(super) fn new(view: &'a DesktopView) -> Self {
        let d = &view.workspace.daily;
        let file = (|| {
            if !view.files_ready() || view.working_group().is_some() {
                return None;
            }
            let snapshot = d.changes.as_ref()?;
            let (side, path) = d.selection.as_ref()?;
            SelectedFile::find(snapshot, *side, path, &mut view.file_positions.borrow_mut())
        })();
        Self {
            view,
            file,
            writable: view.daily_can_write(),
            git_ready: view.active_git_ready(),
        }
    }
    pub(super) fn selected_kind(&self) -> Option<&ChangeKind> {
        self.file.as_ref().map(|f| &f.file.kind)
    }

    pub(super) fn allows(&self, c: Command) -> bool {
        if c.requires_git() && !self.git_ready {
            return false;
        }
        let v = self.view;
        if let Some(group) = v.working_group() {
            let ready = v.files_ready();
            let writable = ready && self.writable;
            match c {
                Stage | Unstage => return writable && group.can_index(c == Stage),
                Ignore => return writable && group.untracked,
                Delete => return writable && group.deletable,
                StashSelection => {
                    return writable
                        && group.clean
                        && v.workspace
                            .daily
                            .changes
                            .as_ref()
                            .is_some_and(|s| s.head.oid.is_some());
                }
                SetExec | UnsetExec | Assume | Skip | Remove => {
                    return writable && group.clean && group.tracked;
                }
                Discard => return writable && group.can_discard(),
                Shelve | Commit => return writable && group.clean,
                CopyName | CopyPath | CopyRelative | Root => return ready,
                Log => return false,
                _ => {}
            }
        }
        let history = v.workspace.panel == Panel::Repositories
            && v.workspace.selected_commit.is_some()
            && v.workspace.selected_commits.len() <= 1;
        let branch_commit = || {
            history
                && v.workspace
                    .selected_commit
                    .as_deref()
                    .and_then(|oid| v.workspace.commit_position(oid))
                    .is_some_and(|i| {
                        v.workspace.commits[i].allows_commit_commands(v.allow_stash_commands)
                    })
        };
        match c {
            Pull | Push | Fetch | Switch | NewBranch | SaveStash | Clean => self.writable,
            Sync => v.can_start_repo_op() && v.has_sync_upstream(),
            Flow => {
                v.can_start_repo_op()
                    && v.active_branch_snapshot()
                        .is_some_and(|s| s.head_oid().is_some())
            }
            Review => self.writable && v.review_target().is_some(),
            Investigate if history => v
                .selected_history_file()
                .is_some_and(|file| !file.status.starts_with('D')),
            Investigate | SetExec | UnsetExec | Assume | Skip | Remove
                if v.workspace.panel == Panel::ProjectFiles =>
            {
                v.workspace
                    .active_project_file
                    .as_deref()
                    .is_some_and(|p| v.project_command_available(c, p))
            }
            PushTo => self.writable && v.can_push_current_to(),
            Log if v.working_patch_available() && v.workspace.daily.selection.is_some() => {
                self.file.as_ref().is_some_and(|f| f.allows(Log, false))
            }
            Refresh | Log | RepoLog | Commit | ApplyStash | RepoSettings => {
                v.active_worktree().is_some()
            }
            Pick => branch_commit() && v.can_start_cherry_pick(),
            Revert | ResetCommit => branch_commit() && v.can_start_repo_op(),
            UndoLastCommit => v.active_worktree().is_some() && v.can_start_repo_op(),
            Stage if self.file.is_some() && v.selected_conflict().is_some() => {
                v.conflict_action_enabled(githalo::conflict_ops::ConflictAction::Stage)
            }
            Discard if self.file.is_some() && v.selected_conflict().is_some() => {
                v.conflict_action_enabled(githalo::conflict_ops::ConflictAction::RestoreHead)
            }
            _ if c.branch_action() => v.branch_command_available(c),
            Show if !v.working_patch_available() => {
                v.workspace.panel == Panel::Repositories
                    && v.workspace.diff.is_some()
                    && !v.workspace.diff_loading
                    && v.workspace.active_project_file.is_none()
                    && v.custom_tabs.active().is_none()
            }
            Blame | HistoryLog if history => v
                .selected_history_file()
                .is_some_and(|file| c == HistoryLog || !file.status.starts_with('D')),
            CopyName | CopyPath | CopyRelative if v.workspace.panel == Panel::Repositories => {
                v.workspace.selected_file.is_some() && !v.workspace.changes_loading
            }
            _ => self
                .file
                .as_ref()
                .is_some_and(|f| f.allows(c, self.writable)),
        }
    }
}

impl DesktopView {
    fn has_sync_upstream(&self) -> bool {
        matches!(self.workspace.active_upstream(), Some((_, false)))
            && matches!(
                self.workspace.active_sync_counts(),
                Some((Some(_), None, false))
            )
    }

    pub(super) fn working_file_side(&self, path: &std::path::Path) -> Option<DiffSide> {
        let daily = &self.workspace.daily;
        let snapshot = daily.changes.as_ref()?;
        if self.active_worktree() != Some(&snapshot.worktree)
            || daily.changes_loading
            || daily.awaiting_validation()
        {
            return None;
        }
        let mut positions = self.file_positions.borrow_mut();
        positions.lookup(snapshot, path);
        if positions.unstaged.is_some() {
            Some(DiffSide::Unstaged)
        } else {
            positions.staged.map(|_| DiffSide::Staged)
        }
    }

    pub(super) fn open_working_file_menu(
        &mut self,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.working_file_side(&path) else {
            return;
        };
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return;
        };
        if !self.working_patch_available() {
            self.show_repo_view(Panel::Commit, cx);
        }
        self.dispatch_daily(
            githalo::workspace::DailyAction::OpenChange {
                snapshot: snapshot.clone(),
                side,
                path: path.clone(),
            },
            cx,
        );
        self.show_working_patch(true, cx);
        self.working_focus.focus(w, cx);
        self.open_menu(
            MenuKind::WorkingChange(daily::WorkingChangeMenuTarget::File {
                submenu: None,
                snapshot,
                side,
                path,
                check_state: None,
            }),
            gpui::point(px(300.), px(180.)),
            w,
            cx,
        );
    }

    pub(super) fn run_workflow(&mut self, c: Command, w: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        let context = Availability::new(self);
        if !context.allows(c) {
            return;
        }
        if c.file_operation().is_some() {
            let paths = if self.workspace.panel == Panel::ProjectFiles {
                self.workspace.active_project_file.iter().cloned().collect()
            } else if let Some(group) = self.working_group() {
                group.paths()
            } else if let Some(file) = &context.file {
                vec![file.file.path.clone()]
            } else {
                return;
            };
            return self.open_local_files(c, paths, w, cx);
        }
        if c == Investigate {
            let revision = if let Some(file) = &context.file {
                file.snapshot
                    .head
                    .oid
                    .clone()
                    .map(|oid| (oid, file.log_path().to_path_buf()))
            } else if self.workspace.panel == Panel::ProjectFiles {
                self.local_head()
                    .zip(self.workspace.active_project_file.clone())
            } else {
                self.workspace
                    .selected_commit
                    .clone()
                    .zip(self.workspace.selected_file.clone())
            };
            if let Some((oid, path)) = revision {
                self.open_investigate(oid, path, w, cx);
            }
            return;
        }
        if let Some(group) = self.working_group()
            && let Some(snapshot) = self.workspace.daily.changes.clone()
        {
            match c {
                Stage if !group.clean => return self.stage_conflict_selection(w, cx),
                Stage | Unstage => {
                    return self.dispatch_stage_action(
                        snapshot,
                        group.index_paths(c == Stage),
                        c == Stage,
                        cx,
                    );
                }
                Commit => return self.open_commit_dialog(w, cx),
                Discard => {
                    return self.open_rollback_files_dialog(
                        snapshot.head.clone(),
                        group.rollback_targets(&snapshot),
                        w,
                        cx,
                    );
                }
                Shelve => return self.open_shelve_dialog(group.paths(), w, cx),
                Ignore => {
                    return self.open_confirmation(
                        Dialog::IgnorePath {
                            snapshot,
                            paths: group.paths(),
                        },
                        w,
                        cx,
                    );
                }
                CopyName | CopyPath | CopyRelative => {
                    let mut text = String::new();
                    for (_, path) in group.entries() {
                        if !text.is_empty() {
                            text.push_str(if cfg!(windows) { "\r\n" } else { "\n" });
                        }
                        append_path(&mut text, c, &snapshot.worktree.root, path);
                    }
                    return cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                Root => {
                    if let Err(err) =
                        file_viewer::open_with_default_app(&snapshot.worktree.root, cx)
                    {
                        self.notice = Some(err);
                        cx.notify();
                    }
                    return;
                }
                _ => {}
            }
        }
        match c {
            Pull => w.dispatch_action(Box::new(TriggerPull), cx),
            Sync => self.prepare_remote(RemoteOperation::Sync(self.sync_order), w, cx),
            Push => w.dispatch_action(Box::new(TriggerPush), cx),
            PushTo => self.push_current_to(w, cx),
            Fetch => w.dispatch_action(Box::new(app_menu::TriggerFetch), cx),
            Commit => w.dispatch_action(Box::new(OpenCommit), cx),
            NewBranch => w.dispatch_action(Box::new(app_menu::MenuNewBranch), cx),
            SaveStash => w.dispatch_action(Box::new(app_menu::MenuOpenStash), cx),
            Clean => self.open_clean_dialog(w, cx),
            Flow => self.open_flow(w, cx),
            Review => self.open_review(w, cx),
            UndoLastCommit => self.open_undo_commit_dialog(None, w, cx),
            ApplyStash => self.choose_stash_to_apply(w, cx),
            Refresh => self.dispatch(Action::RefreshActive, cx),
            Switch => self.open_branches(gpui::point(px(24.), px(80.)), w, cx),
            _ if c.branch_action() => self.run_selected_branch(c, w, cx),
            RepoLog => self.open_log(cx),
            RepoSettings => {
                if let Some(id) = self.workspace.selected {
                    self.open_repository_config(id, w, cx);
                }
            }
            Pick | Revert | ResetCommit => {
                if let Some(oid) = self.workspace.selected_commit.clone() {
                    if c == Pick {
                        self.open_cherry_pick_dialog(oid, w, cx);
                    } else if c == ResetCommit {
                        self.open_reset_dialog(oid, w, cx);
                    } else {
                        self.open_revert_dialog(oid, w, cx);
                    }
                }
            }
            Log => {
                if let Some(f) = context.file {
                    self.open_file_log(f.log_path().to_path_buf(), cx);
                } else {
                    self.open_log(cx);
                }
            }
            Show if !self.working_patch_available() => self.open_compare(cx),
            CopyName | CopyPath | CopyRelative if self.workspace.panel == Panel::Repositories => {
                if let Some((repo, path)) = self
                    .active_worktree()
                    .zip(self.workspace.selected_file.as_ref())
                {
                    copy_path(c, &repo.root, path, cx);
                }
            }
            Blame | HistoryLog if self.workspace.panel == Panel::Repositories => {
                if let Some((oid, path)) = self
                    .workspace
                    .selected_commit
                    .clone()
                    .zip(self.workspace.selected_file.clone())
                {
                    if c == HistoryLog {
                        self.open_file_log_at(path, oid, cx);
                    } else {
                        self.open_file_inspect_dialog(oid, path, w, cx);
                    }
                }
            }
            _ => {
                let Some(f) = context.file else {
                    return;
                };
                let snapshot = f.snapshot.clone();
                let file = f.file.clone();
                let side = f.side;
                let path = file.path.clone();
                let absolute = snapshot.worktree.root.join(&path);
                match c {
                    Stage if matches!(file.kind, ChangeKind::Conflicted(_)) => self
                        .run_conflict_action(githalo::conflict_ops::ConflictAction::Stage, w, cx),
                    Discard if matches!(file.kind, ChangeKind::Conflicted(_)) => self
                        .run_conflict_action(
                            githalo::conflict_ops::ConflictAction::RestoreHead,
                            w,
                            cx,
                        ),
                    Stage | Unstage => {
                        self.dispatch_stage_action(snapshot, vec![path], c == Stage, cx)
                    }
                    Index => self.open_index(snapshot, path, cx),
                    Show | Open => self.compare_working_file(snapshot, side, file, cx),
                    Discard => self.open_rollback_dialog(snapshot.head.clone(), side, file, w, cx),
                    Shelve => self.open_shelve_dialog(vec![path], w, cx),
                    Ignore => self.open_confirmation(
                        Dialog::IgnorePath {
                            snapshot,
                            paths: vec![path],
                        },
                        w,
                        cx,
                    ),
                    Conflict | Resolve => self.open_resolve_conflict_dialog(path, w, cx),
                    Blame => {
                        if let Some(oid) = snapshot.head.oid.clone() {
                            self.open_file_inspect_dialog(oid, f.log_path().to_path_buf(), w, cx);
                        }
                    }
                    Rename => self.open_project_entry_form(
                        file_viewer::ProjectEntryFormKind::Rename,
                        path.parent()
                            .map(std::path::Path::to_path_buf)
                            .unwrap_or_default(),
                        Some(path),
                        w,
                        cx,
                    ),
                    Edit => self.open_project_file_tab(path, true, w, cx),
                    CopyName | CopyPath | CopyRelative => {
                        copy_path(c, &snapshot.worktree.root, &path, cx);
                    }
                    Reveal | OpenFile | Directory | Root => {
                        let result = match c {
                            Reveal => file_viewer::reveal_in_file_manager(&absolute, cx),
                            OpenFile => file_viewer::open_with_default_app(&absolute, cx),
                            Directory => file_viewer::open_with_default_app(
                                absolute.parent().unwrap_or(&snapshot.worktree.root),
                                cx,
                            ),
                            _ => file_viewer::open_with_default_app(&snapshot.worktree.root, cx),
                        };
                        if let Err(err) = result {
                            self.notice = Some(err);
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

pub(super) fn copy_path(c: Command, root: &std::path::Path, path: &std::path::Path, cx: &App) {
    let mut text = String::new();
    append_path(&mut text, c, root, path);
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

fn append_path(text: &mut String, c: Command, root: &std::path::Path, path: &std::path::Path) {
    match c {
        CopyName => text.push_str(&path.file_name().unwrap_or_default().to_string_lossy()),
        CopyPath => {
            let absolute = root.join(path);
            #[cfg(windows)]
            let absolute = githalo::platform::shell_path(&absolute);
            text.push_str(&absolute.to_string_lossy());
        }
        _ => text.push_str(&path.to_string_lossy()),
    }
}

const REMOTE: &[Command] = &[Pull, Sync, Push];
const WORK: &[Command] = &[Stage, Index, Unstage];
const HISTORY: &[Command] = &[Pick, Revert];
const STASH: &[Command] = &[SaveStash, ApplyStash];
const QUERY: &[Command] = &[Log, Blame, Investigate];
const BRANCH: &[Command] = &[Flow, Merge, Rebase];

fn groups(history: bool) -> [&'static [Command]; 7] {
    [
        REMOTE,
        &[Commit],
        if history { HISTORY } else { WORK },
        if history { &[] } else { &[Discard] },
        if history { &[ApplyStash] } else { STASH },
        QUERY,
        BRANCH,
    ]
}

pub(super) fn dropdown(command: Command) -> Option<&'static [Command]> {
    match command {
        Pull => Some(&[Pull, Fetch]),
        Push => Some(&[Push, PushTo]),
        SaveStash => Some(&[SaveStash, StashSelection, Shelve]),
        ApplyStash => Some(&[ApplyStash, SaveStash]),
        Log => Some(&[Log, Blame, Investigate]),
        _ => None,
    }
}

impl DesktopView {
    pub(super) fn workflow_toolbar(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let scale = self.ui_scale as f32 / 100.;
        let compact = width < px(1140. * scale);
        let context = Availability::new(self);
        let mut row = div()
            .id("workflow-toolbar")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .overflow_x_scroll();
        for (i, group) in groups(self.workspace.panel == Panel::Repositories)
            .iter()
            .enumerate()
        {
            if group.is_empty() {
                continue;
            }
            if matches!(i, 2 | 5 | 6) {
                row = row.child(div().flex_1().min_w(px(8.)));
            } else if i > 0 {
                row = row.child(
                    div()
                        .w(px(1.))
                        .h(px(28.))
                        .mx(px(4.))
                        .bg(rgb(theme().border)),
                );
            }
            for &command in *group {
                let (name, glyph) = command.descriptor();
                let enabled = context.allows(command);
                let shortcut = command.hint(self.workflow_keys);
                let info = if command == Sync && enabled {
                    self.sync_order.label()
                } else if enabled {
                    shortcut
                } else if command.requires_git()
                    && !context.git_ready
                    && let Some(problem) = self.active_git_problem()
                {
                    problem
                } else if command == Sync && !self.has_sync_upstream() {
                    tr!(SYNC_NEEDS_UPSTREAM)
                } else {
                    tr!(WORKFLOW_UNAVAILABLE)
                };
                let mut button = div()
                    .id(("workflow-tool", command as usize))
                    .role(Role::Button)
                    .aria_label(name)
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(2.))
                    .min_w(px(if compact { 32. } else { 46. }))
                    .px(px(6.))
                    .h_full()
                    .rounded(px(4.))
                    .tooltip(tooltip(if !shortcut.is_empty() && info != shortcut {
                        format!("{name}  {shortcut} · {info}")
                    } else {
                        format!("{name}  {info}")
                    }))
                    .child(icon_sized(
                        glyph,
                        if enabled {
                            theme().text
                        } else {
                            theme().subtle
                        },
                        18. * scale,
                    ));
                if !compact {
                    button = button.child(
                        div()
                            .text_size(px(11. * scale))
                            .whitespace_nowrap()
                            .child(name),
                    );
                }
                if enabled {
                    button = button
                        .tab_index(0)
                        .cursor_pointer()
                        .button_feedback()
                        .focus_visible(|s| s.bg(rgb(theme().active)))
                        .on_click(cx.listener(move |v, _, w, cx| v.run_workflow(command, w, cx)));
                } else {
                    button = button.aria_disabled(true).opacity(0.52);
                }
                let available = if command == Sync {
                    true
                } else if let Some(items) = dropdown(command) {
                    items.iter().any(|&cmd| context.allows(cmd))
                } else {
                    row = row.child(button);
                    continue;
                };
                let bounds = Rc::new(std::cell::Cell::new(None));
                let anchor = bounds.clone();
                let arrow = div()
                    .id(("workflow-dropdown", command as usize))
                    .role(Role::Button)
                    .aria_label(format!("{} · {}", name, tr!(WORKFLOW_MORE)))
                    .aria_disabled(!available)
                    .flex_shrink_0()
                    .flex()
                    .h_full()
                    .items_center()
                    .rounded(px(4.))
                    .child(icon_sized(Icon::ChevronDown, theme().subtle, 12.))
                    .when(!available, |b| b.opacity(0.52))
                    .when(available, |b| {
                        b.tab_index(0)
                            .button_feedback()
                            .focus_visible(|s| s.bg(rgb(theme().active)))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if let Some(button) = anchor.get() {
                                    v.open_menu(
                                        MenuKind::ToolbarDropdown { command, button },
                                        button.bottom_left(),
                                        w,
                                        cx,
                                    );
                                }
                            }))
                    });
                row = row.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .h_full()
                        .on_children_prepainted(move |children, _, _| {
                            bounds.set(children.first().copied());
                        })
                        .child(button)
                        .child(arrow),
                );
            }
        }
        div()
            .flex()
            .flex_shrink_0()
            .px(px(6.))
            .py(px(4.))
            .h(px(Self::workflow_toolbar_height(width, scale)))
            .bg(rgb(theme().panel))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(row)
    }
    pub(super) fn workflow_toolbar_height(width: Pixels, scale: f32) -> f32 {
        if width < px(1140. * scale) {
            40. * scale
        } else {
            56. * scale
        }
    }

    pub(super) fn workflow_items(
        &self,
        groups: &[&[Command]],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let context = Availability::new(self);
        let mut items = Vec::new();
        for group in groups {
            if !items.is_empty() {
                items.push(overlay::menu_rule());
            }
            for &command in *group {
                if command == Resolve
                    && context.allows(Resolve)
                    && context.file.as_ref().is_some_and(
                        |f| matches!(&f.file.kind, ChangeKind::Conflicted(code) if code == "UU"),
                    )
                {
                    items.push(self.submenu_item(
                        "working-resolve",
                        tr!(WORKFLOW_RESOLVE).into(),
                        overlay::SubmenuEntry::Resolve,
                        self.active_submenu_entry(),
                        "",
                        cx,
                    ));
                    continue;
                }
                let label = match command {
                    Checkout => tr!(WORKFLOW_BRANCH_CHECKOUT),
                    Merge => tr!(WORKFLOW_BRANCH_MERGE),
                    Rebase => tr!(WORKFLOW_BRANCH_REBASE),
                    _ => command.label(),
                };
                items.push(context.item(label.into(), command, cx));
            }
        }
        items
    }
    pub(super) fn application_command(
        &self,
        label: SharedString,
        command: Command,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Availability::new(self).item(label, command, cx)
    }
}

impl Availability<'_> {
    fn item(
        &self,
        label: SharedString,
        command: Command,
        cx: &mut Context<DesktopView>,
    ) -> AnyElement {
        let shortcut = command.hint(self.view.workflow_keys);
        let id = ("workflow-command", command as usize);
        if !self.allows(command) {
            if command == Delete
                && (self.file.as_ref().is_some_and(|f| !f.allows(Delete, true))
                    || self.view.working_group().is_some_and(|g| !g.deletable))
            {
                return disabled_item_with_reason(
                    id,
                    label,
                    shortcut,
                    tr!(LOCAL_DELETE_FILES_ONLY),
                );
            }
            return disabled_item(id, label, shortcut, false);
        }
        let expected = self
            .file
            .as_ref()
            .map(|f| (Arc::downgrade(f.snapshot), f.side, f.file.path.clone()));
        let selection = self.view.working_group().map(Rc::downgrade);
        let repo = self.view.active_worktree().cloned();
        let branch = self.view.branches_ui.selected_key.clone();
        let snapshot = command
            .branch_action()
            .then(|| self.view.active_branch_snapshot())
            .flatten();
        let commit = self.view.workspace.selected_commit.clone();
        let project_file = self.view.workspace.active_project_file.clone();
        let history_file = self.view.workspace.selected_file.clone();
        branches::menu_item_shortcut(id, label, shortcut, cx, move |v, _, w, cx| {
            v.close_overlay(w, cx);
            let same_selection = match (&selection, v.working_group()) {
                (Some(expected), Some(current)) => expected.as_ptr() == Rc::as_ptr(current),
                (None, None) => true,
                _ => false,
            };
            if !same_selection
                || v.active_worktree() != repo.as_ref()
                || (command.branch_action()
                    && (branch != v.branches_ui.selected_key
                        || !snapshot
                            .as_ref()
                            .zip(v.active_branch_snapshot())
                            .is_some_and(|(a, b)| Arc::ptr_eq(a, &b))))
                || (matches!(command, Pick | Revert | Review | Investigate)
                    && commit != v.workspace.selected_commit)
                || (command == Investigate && history_file != v.workspace.selected_file)
                || ((command.file_operation().is_some() || command == Investigate)
                    && project_file != v.workspace.active_project_file)
            {
                return;
            }
            if let Some((snapshot, side, path)) = &expected {
                let state = &v.workspace.daily;
                if !state
                    .changes
                    .as_ref()
                    .is_some_and(|current| snapshot.ptr_eq(&Arc::downgrade(current)))
                    || !state
                        .selection
                        .as_ref()
                        .is_some_and(|(s, p)| s == side && p == path)
                {
                    return;
                }
            }
            v.run_workflow(command, w, cx);
        })
    }
}

pub(super) fn disabled_item(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    hint: &'static str,
    unsupported: bool,
) -> AnyElement {
    let reason = if unsupported {
        tr!(WORKFLOW_UNSUPPORTED_ACTION)
    } else {
        tr!(WORKFLOW_UNAVAILABLE)
    };
    disabled_item_with_reason(id, label, hint, reason)
}

fn disabled_item_with_reason(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    hint: &'static str,
    reason: &'static str,
) -> AnyElement {
    super::overlay::menu_row(false)
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label.clone())
        .aria_disabled(true)
        .min_h(px(27.))
        .flex()
        .items_center()
        .justify_between()
        .text_color(rgb(theme().subtle))
        .opacity(0.63)
        .tooltip(tooltip(reason.to_owned()))
        .gap(px(12.))
        .child(elide(label).flex_1())
        .child(div().flex_shrink_0().text_size(px(11.)).child(hint))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::worktree::WorktreeTarget;
    use std::{fs, path::Path};

    #[cfg(windows)]
    #[test]
    fn clipboard_paths_use_the_same_windows_form_as_repository_labels() {
        for root in [r"\\?\D:\GitHub\Тест", r"\\?\UNC\server\share\工作 树"] {
            let root = Path::new(root);
            let file = Path::new("src/deep file.rs");
            let mut text = String::new();
            append_path(&mut text, CopyPath, root, file);
            assert_eq!(
                text,
                format!(r"{}\src\deep file.rs", githalo::platform::path_text(root))
            );
            text.clear();
            append_path(&mut text, CopyRelative, root, file);
            assert_eq!(text, "src/deep file.rs");
            text.clear();
            append_path(&mut text, CopyName, root, file);
            assert_eq!(text, "deep file.rs");
        }
    }

    #[test]
    fn missing_git_blocks_workflow_tools_and_keeps_local_actions() {
        for history in [true, false] {
            for &command in groups(history).into_iter().flatten() {
                assert!(command.requires_git(), "{command:?}");
                for &option in dropdown(command).unwrap_or_default() {
                    assert!(option.requires_git(), "{option:?}");
                }
            }
        }
        for command in [
            Fetch,
            Commit,
            Stage,
            Log,
            Blame,
            HistoryLog,
            BranchLog,
            BranchDelete,
            NewBranch,
            RepoLog,
            ResetCommit,
            UndoLastCommit,
            Refresh,
            Show,
            Open,
        ] {
            assert!(command.requires_git(), "{command:?}");
        }
        for command in [
            Edit,
            OpenFile,
            Reveal,
            CopyName,
            CopyPath,
            CopyRelative,
            Directory,
            Root,
            CopyBranch,
            RepoSettings,
        ] {
            assert!(!command.requires_git(), "{command:?}");
        }
    }

    #[test]
    fn local_branch_menu_has_unique_supported_commands_in_order() {
        let expected = [
            (Checkout, "Ctrl+G"),
            (Merge, "Ctrl+M"),
            (Rebase, "Ctrl+D"),
            (BranchPush, "Alt+PgUp"),
            (BranchPushTo, "Alt+Shift+PgUp"),
            (BranchLog, FILE_LOG_SHORTCUT),
            (BranchRename, "F2"),
            (Reset, "Ctrl+R"),
            (ResetAdvanced, "Ctrl+Shift+R"),
            (BranchDelete, "Delete"),
            (SetTracked, ""),
            (StopTracking, ""),
            (CopyBranch, "Ctrl+C"),
            (FormatPatch, ""),
            (FastForward, ""),
        ];
        let actual = LOCAL_BRANCH_MENU
            .iter()
            .copied()
            .flatten()
            .map(|&cmd| {
                assert!(cmd.branch_action());
                (cmd, cmd.hint(true))
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn workflow_icons_distinguish_actions_in_both_toolbar_layouts() {
        for history in [false, true] {
            let mut seen = vec![
                Icon::AllBranches,
                Icon::NestedRepos,
                Icon::Stash,
                Icon::CloneRepo,
                Icon::DownloadToLine,
            ];
            for &command in groups(history)
                .into_iter()
                .flatten()
                .chain(&[Fetch, Shelve])
            {
                let icon = command.descriptor().1;
                assert!(!seen.contains(&icon), "{command:?} reuses {icon:?}");
                seen.push(icon);
            }
        }
        for (command, icon) in [
            (Pull, Icon::Download),
            (Push, Icon::Upload),
            (SaveStash, Icon::SaveStash),
            (StashSelection, Icon::SaveStash),
            (ApplyStash, Icon::ApplyStash),
            (Shelve, Icon::Shelve),
        ] {
            assert_eq!(command.descriptor().1, icon, "{command:?}");
        }
    }

    #[test]
    fn toolbar_order_depends_on_working_tree_or_history() {
        let list = |history| {
            groups(history)
                .into_iter()
                .flatten()
                .copied()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            list(false),
            [
                Pull,
                Sync,
                Push,
                Commit,
                Stage,
                Index,
                Unstage,
                Discard,
                SaveStash,
                ApplyStash,
                Log,
                Blame,
                Investigate,
                Flow,
                Merge,
                Rebase
            ]
        );
        assert_eq!(
            list(true),
            [
                Pull,
                Sync,
                Push,
                Commit,
                Pick,
                Revert,
                ApplyStash,
                Log,
                Blame,
                Investigate,
                Flow,
                Merge,
                Rebase
            ]
        );
        for c in list(false) {
            if let Some(items) = dropdown(c) {
                assert_eq!(items.first(), Some(&c));
            }
        }
        assert_eq!(FILE_MENU.iter().copied().flatten().count(), 29);
        for c in [
            StashSelection,
            SetExec,
            UnsetExec,
            Assume,
            Skip,
            Remove,
            Delete,
        ] {
            assert!(c.file_operation().is_some(), "{c:?}");
            assert!(FILE_MENU.iter().any(|group| group.contains(&c)));
        }
    }

    #[test]
    fn stash_conflict_menu_follows_the_working_copy_after_deletion() {
        use crate::ui::daily::tests::{init_test_repo, run_test_git};
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        let path = Path::new("new2.txt");
        fs::write(root.join(path), "base\n").unwrap();
        run_test_git(root, &["add", "."]);
        run_test_git(root, &["commit", "-qm", "base"]);
        fs::write(root.join(path), "stash\n").unwrap();
        run_test_git(root, &["stash", "push"]);
        fs::write(root.join(path), "ours\n").unwrap();
        run_test_git(root, &["commit", "-qam", "ours"]);
        assert!(
            !std::process::Command::new("git")
                .current_dir(root)
                .args(["stash", "apply"])
                .output()
                .unwrap()
                .status
                .success()
        );

        for present in [true, false] {
            if !present {
                fs::remove_file(root.join(path)).unwrap();
            }
            let snapshot = Arc::new(githalo::staging::changes(&target).unwrap());
            let f = SelectedFile::find(
                &snapshot,
                DiffSide::Unstaged,
                path,
                &mut FilePositions::default(),
            )
            .unwrap();
            assert!(matches!(&f.file.kind, ChangeKind::Conflicted(code) if code == "UU"));
            for cmd in [Open, Edit, OpenFile, Reveal, Delete] {
                assert_eq!(f.allows(cmd, true), present, "{cmd:?}");
            }
            for cmd in [
                Conflict,
                Resolve,
                Show,
                Log,
                Blame,
                CopyName,
                CopyPath,
                CopyRelative,
                Directory,
                Root,
            ] {
                assert!(f.allows(cmd, true), "{cmd:?}");
            }
            for cmd in [
                Unstage,
                Index,
                Rename,
                SetExec,
                UnsetExec,
                Assume,
                Skip,
                Remove,
                StashSelection,
                Shelve,
                Ignore,
                Investigate,
            ] {
                assert!(!f.allows(cmd, true), "{cmd:?}");
            }
            let diff = githalo::staging::diff(&snapshot, DiffSide::Unstaged, f.file).unwrap();
            let preview = diff.conflict.unwrap();
            use githalo::conflict_ops::ConflictAction as Quick;
            assert_eq!(preview.allows(Quick::Stage), !present);
            for action in [
                Quick::TakeOurs,
                Quick::TakeTheirs,
                Quick::Recreate,
                Quick::RestoreHead,
            ] {
                assert!(preview.allows(action), "{action:?}");
            }
        }
    }

    #[test]
    fn index_editor_needs_the_same_file_in_all_three_versions() {
        use crate::ui::daily::tests::{init_test_repo, run_test_git};
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        fs::write(root.join("removed"), "base\n").unwrap();
        run_test_git(root, &["add", "."]);
        run_test_git(root, &["commit", "-qm", "base"]);
        for path in ["removed", "added"] {
            fs::write(root.join(path), "index\n").unwrap();
        }
        run_test_git(root, &["add", "."]);
        fs::remove_file(root.join("removed")).unwrap();
        fs::write(root.join("added"), "working\n").unwrap();
        let snapshot = Arc::new(githalo::staging::changes(&target).unwrap());
        let mut positions = FilePositions::default();
        for path in ["removed", "added"] {
            for side in [DiffSide::Staged, DiffSide::Unstaged] {
                let file =
                    SelectedFile::find(&snapshot, side, Path::new(path), &mut positions).unwrap();
                assert!(!file.allows(Index, true));
                assert!(file.allows(Show, true));
                assert_eq!(file.allows(Log, true), path == "removed");
                assert_eq!(file.allows(Blame, true), path == "removed");
            }
        }
    }

    #[test]
    fn file_commands_follow_the_exact_path_side_and_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .current_dir(root)
                .args([
                    "-c",
                    "user.name=Tester",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{:?}", result.stderr);
        };
        git(&["init", "-q"]);
        fs::write(root.join("tracked.txt"), "base\n").unwrap();
        fs::write(root.join("missing.txt"), "base\n").unwrap();
        fs::write(root.join("old.txt"), "original\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "initial"]);
        git(&["mv", "old.txt", "renamed.txt"]);
        fs::write(root.join("renamed.txt"), "original\nunstaged\n").unwrap();
        fs::write(root.join("tracked.txt"), "staged\n").unwrap();
        git(&["add", "tracked.txt"]);
        fs::write(root.join("tracked.txt"), "working\n").unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();
        fs::remove_file(root.join("missing.txt")).unwrap();
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.canonicalize().unwrap(),
            path_revision: 1,
        };
        let snapshot = Arc::new(githalo::staging::changes(&target).unwrap());
        let mut positions = FilePositions::default();
        for side in [DiffSide::Staged, DiffSide::Unstaged] {
            let renamed =
                SelectedFile::find(&snapshot, side, Path::new("renamed.txt"), &mut positions)
                    .unwrap();
            assert_eq!(renamed.log_path(), Path::new("old.txt"));
            assert!(!renamed.allows(Index, true));
        }
        let tracked = Path::new("tracked.txt");
        for side in [DiffSide::Staged, DiffSide::Unstaged] {
            let f = SelectedFile::find(&snapshot, side, tracked, &mut positions).unwrap();
            assert!(f.allows(Stage, true) && f.allows(Unstage, true) && f.allows(Index, true));
            for c in [Stage, Unstage, Index, Delete, Discard, Rename] {
                assert!(!f.allows(c, false), "{c:?}");
            }
        }
        let missing = SelectedFile::find(
            &snapshot,
            DiffSide::Unstaged,
            Path::new("missing.txt"),
            &mut positions,
        )
        .unwrap();
        for c in [Open, OpenFile, Rename, Delete, Index, Edit] {
            assert!(!missing.allows(c, true), "{c:?}");
        }
        assert!(missing.allows(Show, true) && missing.allows(Discard, true));
        let new = SelectedFile::find(
            &snapshot,
            DiffSide::Unstaged,
            Path::new("new.txt"),
            &mut positions,
        )
        .unwrap();
        assert!(new.allows(Ignore, true) && new.allows(Stage, true) && new.allows(Delete, true));
        for c in [Index, Unstage, Log, Blame, Remove] {
            assert!(!new.allows(c, true));
        }
        assert!(
            SelectedFile::find(&snapshot, DiffSide::Unstaged, tracked, &mut positions).is_some()
        );
        git(&["add", "tracked.txt"]);
        let updated = Arc::new(githalo::staging::changes(&target).unwrap());
        assert!(
            SelectedFile::find(&updated, DiffSide::Unstaged, tracked, &mut positions).is_none()
        );
        let f = SelectedFile::find(&updated, DiffSide::Staged, tracked, &mut positions).unwrap();
        assert!(!f.allows(Stage, true) && f.allows(Unstage, true));
        assert!(f.allows(Index, true));
    }
}
