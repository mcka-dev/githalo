use super::*;
use crate::ui::commands::{Command, copy_path};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::ui) enum FileAction {
    Show,
    Log,
    Blame,
    History,
    NewTab,
    CompareLocal,
    CompareBefore,
    OpenVersion,
    OpenLocal,
    Edit,
    Reveal,
    Revert,
    CherryPick,
    Extract,
    Drop,
    Patch,
    Get,
    CopyName,
    CopyPath,
    CopyRelative,
    WorkingTree,
    Rule,
}

use FileAction::*;

#[derive(Clone, Copy, Default)]
pub(in crate::ui) struct FileState {
    pub(in crate::ui) active: bool,
    pub(in crate::ui) git_unavailable: bool,
    pub(in crate::ui) writable: bool,
    pub(in crate::ui) single: bool,
    pub(in crate::ui) local: bool,
    pub(in crate::ui) working_change: bool,
    pub(in crate::ui) deleted: bool,
    pub(in crate::ui) added: bool,
    pub(in crate::ui) merge: bool,
    pub(in crate::ui) parent_list: bool,
    pub(in crate::ui) multiple_files: bool,
    pub(in crate::ui) missing_parent: bool,
}

impl FileAction {
    pub(in crate::ui) const MENU: &'static [Self] = &[
        OpenVersion,
        OpenLocal,
        Reveal,
        Edit,
        WorkingTree,
        Rule,
        Show,
        Log,
        Blame,
        NewTab,
        CompareLocal,
        CompareBefore,
        Rule,
        Revert,
        CherryPick,
        Extract,
        Drop,
        Rule,
        Patch,
        Get,
        History,
        Rule,
        CopyName,
        CopyPath,
        CopyRelative,
    ];
    pub(in crate::ui) fn caption(self) -> (&'static str, &'static str) {
        let cmd = match self {
            Rule => return ("", ""),
            Show => Command::Show,
            Log => Command::HistoryLog,
            Blame => Command::Blame,
            CopyName => Command::CopyName,
            CopyPath => Command::CopyPath,
            CopyRelative => Command::CopyRelative,
            WorkingTree => return (tr!(WORKFLOW_WORKING_FILE_MENU), ""),
            OpenLocal => Command::OpenFile,
            Reveal => Command::Reveal,
            Edit => return (tr!(CHANGE_EDIT_SOURCE), Command::Edit.hint(true)),
            History => return (tr!(CHANGE_HISTORY_UP_HERE), ""),
            NewTab => return (tr!(CHANGE_SHOW_DIFF_NEW_TAB), ""),
            CompareLocal => return (tr!(CHANGE_COMPARE_LOCAL), ""),
            CompareBefore => return (tr!(CHANGE_COMPARE_BEFORE_LOCAL), ""),
            OpenVersion => return (tr!(CHANGE_OPEN_REPOSITORY_VERSION), ""),
            Revert => return (tr!(CHANGE_REVERT_SELECTED_CHANGES), ""),
            CherryPick => return (tr!(CHANGE_CHERRY_PICK_SELECTED_CHANGES), ""),
            Extract => {
                return (
                    tr!(CHANGE_EXTRACT_SELECTED_CHANGES_SEPARATE_COMMIT_ACTION),
                    "",
                );
            }
            Drop => return (tr!(CHANGE_DROP_SELECTED_CHANGES_ACTION), ""),
            Patch => return (tr!(CHANGE_CREATE_PATCH_ACTION), ""),
            Get => return (tr!(CHANGE_GET_REVISION_ACTION), ""),
        };
        (cmd.label(), cmd.hint(true))
    }

    pub(in crate::ui) fn copy_command(self) -> Option<Command> {
        match self {
            CopyName => Some(Command::CopyName),
            CopyPath => Some(Command::CopyPath),
            CopyRelative => Some(Command::CopyRelative),
            _ => None,
        }
    }

    pub(in crate::ui) fn enabled(self, state: FileState) -> bool {
        if self.copy_command().is_some() {
            return true;
        }
        if state.git_unavailable && !matches!(self, OpenLocal | Edit | Reveal) {
            return false;
        }
        if self == Log {
            return state.single;
        }
        if self == Rule || !state.active {
            return false;
        }
        if state.missing_parent
            && matches!(
                self,
                Show | NewTab | CompareBefore | Patch | Revert | CherryPick | Extract | Drop
            )
        {
            return false;
        }
        match self {
            WorkingTree => state.working_change,
            OpenLocal | Edit | Reveal => state.local,
            Blame => state.single && !state.deleted,
            OpenVersion => !state.deleted,
            CompareLocal => !state.deleted || state.local,
            CompareBefore => !state.added || state.local,
            Revert | CherryPick | Get => state.writable,
            Extract | Drop => {
                state.writable
                    && state.single
                    && !state.merge
                    && !state.parent_list
                    && state.multiple_files
            }
            _ => true,
        }
    }
}

impl CommitChangeFileTarget {
    pub(in crate::ui) fn local_path(&self) -> Option<&Path> {
        match self.local.get() {
            (true, _) => Some(&self.file.path),
            (_, true) => self.file.previous_path.as_deref(),
            _ => None,
        }
    }

    pub(in crate::ui) fn state(&self, view: &DesktopView) -> FileState {
        let single = matches!(&self.oids[..], [oid] if !oid.is_empty());
        FileState {
            active: true,
            git_unavailable: !view.git_ready_for(&self.worktree.root),
            single,
            writable: view.daily_can_write(),
            local: self.local_path().is_some(),
            working_change: view.working_file_side(&self.file.path).is_some(),
            deleted: self.file.status.starts_with('D'),
            added: self.file.status.starts_with('A'),
            merge: self.merge,
            parent_list: self.parent_oid.is_some(),
            multiple_files: self.total_commit_files > 1,
            missing_parent: self.missing_parent,
        }
    }

    pub(in crate::ui) fn run(
        &self,
        action: FileAction,
        view: &mut DesktopView,
        window: &mut Window,
        cx: &mut Context<DesktopView>,
    ) {
        let target = &self.worktree;
        let Some(oid) = self.oids.first() else { return };
        if view.active_worktree() != Some(target) || !action.enabled(self.state(view)) {
            return;
        }
        let file = &self.file;
        let parent = &self.parent_oid;
        match action {
            Rule => {}
            WorkingTree => view.open_working_file_menu(file.path.clone(), window, cx),
            Show => view.compare_commit_path(self.oids.clone(), parent.clone(), file.clone(), cx),
            Log => view.open_file_log_at(file.path.clone(), oid.clone(), cx),
            Blame | History => view.open_file_inspect_dialog_mode(
                oid.clone(),
                file.path.clone(),
                action == Blame,
                window,
                cx,
            ),
            NewTab => view.open_commit_file_diff_tab(
                target.clone(),
                self.oids.clone(),
                file.clone(),
                parent.clone(),
                cx,
            ),
            CompareLocal | CompareBefore => view.open_local_compare_tab(
                target.clone(),
                self.oids.clone(),
                file.clone(),
                action == CompareBefore,
                parent.clone(),
                cx,
            ),
            OpenVersion => {
                view.open_repo_version_tab(target.clone(), oid.clone(), file.path.clone(), cx)
            }
            Edit | Reveal | OpenLocal => {
                let Some(path) = self.local_path() else {
                    return;
                };
                if action == Edit {
                    view.custom_tabs.active_id = None;
                    view.open_project_file_tab(path.to_owned(), true, window, cx);
                    return;
                }
                let absolute = target.root.join(path);
                let result = if action == Reveal {
                    reveal_in_file_manager(&absolute, cx)
                } else {
                    crate::ui::file_viewer::open_with_default_app(&absolute, cx)
                };
                if let Err(e) = result {
                    view.notice = Some(e);
                    cx.notify();
                }
            }
            Revert | CherryPick => view.dispatch_repo_op(
                RepoOpAction::ApplySelectedFileChanges {
                    target: target.clone(),
                    oids: self.oids.clone(),
                    files: vec![file.clone()],
                    reverse: action == Revert,
                    explicit_parent: parent.clone(),
                },
                cx,
            ),
            Extract => view.open_extract_changes_dialog(
                target.clone(),
                oid.clone(),
                vec![file.clone()],
                window,
                cx,
            ),
            Drop => view.open_drop_changes_dialog(
                target.clone(),
                oid.clone(),
                vec![file.clone()],
                window,
                cx,
            ),
            Patch => view.open_create_patch_dialog(
                target.clone(),
                self.oids.clone(),
                vec![file.clone()],
                parent.clone(),
                window,
                cx,
            ),
            Get => view.open_get_from_revision_dialog(
                target.clone(),
                oid.clone(),
                vec![file.clone()],
                window,
                cx,
            ),
            CopyPath | CopyRelative | CopyName => {
                copy_path(action.copy_command().unwrap(), &target.root, &file.path, cx);
                view.notice = Some(
                    match action {
                        CopyPath => tr!(CHANGE_COPIED_ABSOLUTE_PATH),
                        CopyRelative => tr!(CHANGE_COPIED_RELATIVE_PATH),
                        _ => tr!(COMMON_COPY),
                    }
                    .to_owned(),
                );
                cx.notify();
            }
        }
    }
}
