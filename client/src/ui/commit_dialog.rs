#[cfg(all(test, windows))]
mod native_test;

use crate::ui::list_keys::RowKeys;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::ui::list_keys::ScrollKeys;
use githalo::{
    history::{self, Commit},
    i18n::msg,
    staging::{
        ChangeKind, ChangesHead, ChangesSnapshot, CommitOptions, CommitScope, DiffSide, FileChange,
    },
    tr, tr_format,
    workspace::{Action, Panel},
    worktree::WorktreeTarget,
};
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Pixels, Role, Toggled, Window, div,
    prelude::*, px, rgb, uniform_list,
};

use super::{
    CommitAndPushNow, CommitNow, DesktopView, TextField,
    components::*,
    daily::{WorkingSelection, check_indicator},
    overlay::{Dialog, Overlay, cursor_menu, dialog_heading, menu_item_row, menu_panel},
    text_field,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Staged,
    Local,
    Selected,
}

pub(super) struct AmendCheck {
    target: WorktreeTarget,
    head: Rc<ChangesHead>,
    branches: Option<std::sync::Weak<githalo::branch_ops::BranchSnapshot>>,
    result: Option<Result<Rc<AmendInfo>, String>>,
}

struct AmendInfo {
    published: bool,
    message: String,
}

impl AmendInfo {
    fn read(root: &Path, oid: &str) -> Result<Self, String> {
        Ok(Self {
            published: history::on_remote_tracking_branch(root, oid)?,
            message: history::commit_message(root, oid)?,
        })
    }

    fn unavailable(
        result: Option<&Result<Rc<Self>, String>>,
        allow_published: bool,
    ) -> Option<&str> {
        match result {
            None => Some(tr!(COMMIT_FORM_CHECKING)),
            Some(Err(error)) => Some(error),
            Some(Ok(info)) if info.published && !allow_published => {
                Some(tr!(COMMIT_FORM_AMEND_DISABLED))
            }
            Some(Ok(_)) => None,
        }
    }
}

pub(super) struct AmendDraft {
    head: Rc<ChangesHead>,
    previous: Option<String>,
    info: Rc<AmendInfo>,
}

impl AmendDraft {
    pub(super) fn matches(&self, snapshot: &ChangesSnapshot) -> bool {
        snapshot.head == *self.head
    }

    fn restore(self, draft: &Entity<TextField>, cx: &mut Context<DesktopView>) {
        if let Some(previous) = self.previous
            && draft.read(cx).text() == self.info.message
        {
            draft.update(cx, |field, cx| field.set_text(previous, cx));
        }
    }
}

const MESSAGE_ROW_HEIGHT: f32 = 26.;

struct MessageLog {
    filter: Entity<TextField>,
    scroll: gpui::ScrollHandle,
    rows: Option<Vec<Commit>>,
    graph: Option<super::graph::Graph>,
    selected: Option<usize>,
    range_anchor: Option<usize>,
    message: Option<String>,
    error: Option<String>,
}

impl MessageLog {
    fn is_selected(&self, index: usize) -> bool {
        self.selected.is_some_and(|active| {
            let anchor = self.range_anchor.unwrap_or(active);
            (active.min(anchor)..=active.max(anchor)).contains(&index)
        })
    }

    fn matching(&self, filter: &str) -> impl Iterator<Item = (usize, &Commit)> {
        self.rows
            .iter()
            .flatten()
            .enumerate()
            .filter(move |(_, row)| {
                filter.is_empty()
                    || row.oid.starts_with(filter)
                    || row.subject.to_lowercase().contains(filter)
                    || row.author.to_lowercase().contains(filter)
            })
    }
}

struct FileMenu {
    position: gpui::Point<Pixels>,
    path: Rc<Path>,
}

pub(super) struct CommitDialog {
    file_cursor: Option<usize>,
    file_menu: Option<Box<FileMenu>>,
    file_scroll: gpui::UniformListScrollHandle,
    target: WorktreeTarget,
    source: Option<Source>,
    selected: Option<Rc<WorkingSelection>>,
    selection: BTreeMap<PathBuf, bool>,
    excluded_staged: BTreeSet<PathBuf>,
    amend: Option<AmendDraft>,
    log: Option<MessageLog>,
    #[cfg(windows)]
    spelling: Option<Rc<super::spelling::Report>>,
    more: bool,
    options: CommitOptions,
    error: Option<String>,
}

impl CommitDialog {
    fn preview_file(
        &self,
        snapshot: &ChangesSnapshot,
        index: usize,
    ) -> Option<(DiffSide, FileChange)> {
        let (side, file) = match self.source(Some(snapshot)) {
            Source::Staged => (DiffSide::Staged, snapshot.staged.get(index)?),
            Source::Local => (DiffSide::Unstaged, snapshot.unstaged.get(index)?),
            Source::Selected => {
                let (side, path) = self.selected.as_ref()?.entries().nth(index)?;
                let files = match side {
                    DiffSide::Staged => &snapshot.staged,
                    DiffSide::Unstaged => &snapshot.unstaged,
                };
                (side, files.iter().find(|f| f.path == path)?)
            }
        };
        Some((side, file.clone()))
    }

    fn toggle_file(&mut self, source: Source, path: &std::path::Path, checked: bool) {
        if source == Source::Staged {
            if checked {
                self.excluded_staged.insert(path.to_owned());
            } else {
                self.excluded_staged.remove(path);
            }
        } else {
            self.selection.insert(path.to_owned(), !checked);
        }
    }

    fn new(target: WorktreeTarget, options: CommitOptions) -> Self {
        Self {
            target,
            source: None,
            file_cursor: None,
            file_menu: None,
            file_scroll: gpui::UniformListScrollHandle::new(),
            selected: None,
            selection: BTreeMap::new(),
            excluded_staged: BTreeSet::new(),
            amend: None,
            log: None,
            #[cfg(windows)]
            spelling: None,
            more: options.sign_off || options.no_verify,
            options,
            error: None,
        }
    }

    fn source(&self, snapshot: Option<&ChangesSnapshot>) -> Source {
        self.source.unwrap_or_else(|| {
            if snapshot.is_some_and(|snapshot| !snapshot.staged.is_empty()) {
                Source::Staged
            } else {
                Source::Local
            }
        })
    }

    fn includes_local(&self, file: &FileChange) -> bool {
        !matches!(file.kind, ChangeKind::Conflicted(_))
            && self
                .selection
                .get(&file.path)
                .copied()
                .unwrap_or(!matches!(file.kind, ChangeKind::Untracked))
    }

    fn scope(&self, snapshot: &ChangesSnapshot) -> CommitScope {
        match self.source(Some(snapshot)) {
            Source::Selected => self
                .selected
                .as_ref()
                .expect("selected source")
                .commit_scope(),
            Source::Staged if self.excluded_staged.is_empty() => CommitScope::AllStaged,
            Source::Staged => CommitScope::CheckedPaths {
                include_full: Vec::new(),
                include_staged_only: snapshot
                    .staged
                    .iter()
                    .filter(|file| !self.excluded_staged.contains(&file.path))
                    .map(|file| file.path.clone())
                    .collect(),
            },
            Source::Local => CommitScope::CheckedPaths {
                include_full: snapshot
                    .unstaged
                    .iter()
                    .filter(|file| self.includes_local(file))
                    .map(|file| file.path.clone())
                    .collect(),
                include_staged_only: Vec::new(),
            },
        }
    }

    fn amend_oid(&self, snapshot: &ChangesSnapshot) -> Option<&str> {
        let amend = self.amend.as_ref()?;
        amend
            .matches(snapshot)
            .then_some(amend.head.oid.as_deref())
            .flatten()
    }
}

impl DesktopView {
    fn preview_commit_file(&mut self, expected: Option<&Path>, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Commit(form))) = &self.overlay else {
            return;
        };
        let Some(snapshot) = self.form_snapshot(form) else {
            return;
        };
        let Some((side, file)) = form
            .file_cursor
            .and_then(|i| form.preview_file(snapshot, i))
        else {
            return;
        };
        if expected.is_some_and(|path| path != file.path) {
            return;
        }
        if let Some(snapshot) = self.workspace.daily.changes.clone() {
            self.compare_working_file(snapshot, side, file, cx);
        }
    }

    fn commit_file_menu(&self, form: &CommitDialog, cx: &mut Context<Self>) -> Option<AnyElement> {
        let FileMenu { position, path } = form.file_menu.as_deref()?;
        let show = menu_item_row(
            "commit-file-show",
            tr!(WORKFLOW_SHOW).into(),
            false,
            Some(file_name(path)),
        );
        #[cfg(all(test, windows))]
        let show = super::repo_tabs::native_test::track(show);
        let panel = menu_panel("commit-file-menu", px(256.), px(96.))
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                if let Some(form) = view.commit_form_mut() {
                    form.file_menu = None;
                    cx.notify();
                }
            }))
            .child(show.on_click(cx.listener(|view, _, _, cx| {
                cx.stop_propagation();
                if let Some(menu) = view.commit_form_mut().and_then(|f| f.file_menu.take()) {
                    cx.notify();
                    view.preview_commit_file(Some(&menu.path), cx);
                }
            })));
        Some(
            gpui::deferred(cursor_menu(*position).child(panel))
                .with_priority(3)
                .into_any_element(),
        )
    }

    pub(super) fn complete_commit_path(
        &mut self,
        _: &super::CompleteCommitPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        if !draft.focus_handle(cx).is_focused(window) || draft.read(cx).is_composing() {
            return;
        }
        let Some(snapshot) = self
            .workspace
            .daily
            .changes
            .as_deref()
            .filter(|s| Some(&s.worktree) == self.active_worktree())
        else {
            return;
        };
        let paths: Vec<&Path> = match &self.overlay {
            Some(Overlay::Dialog(Dialog::Commit(form))) if self.form_snapshot(form).is_some() => {
                match form.source(Some(snapshot)) {
                    Source::Staged => snapshot.staged.iter().map(|f| f.path.as_path()).collect(),
                    Source::Local => snapshot.unstaged.iter().map(|f| f.path.as_path()).collect(),
                    Source::Selected => form
                        .selected
                        .iter()
                        .flat_map(|group| group.entries().map(|(_, p)| p))
                        .collect(),
                }
            }
            None => snapshot
                .staged
                .iter()
                .chain(&snapshot.unstaged)
                .map(|f| f.path.as_path())
                .collect(),
            _ => return,
        };
        draft.update(cx, |field, cx| field.complete_paths(paths, window, cx));
    }

    #[cfg(all(test, windows))]
    pub(in crate::ui) fn test_commit_log_status(&self, oid: &str) -> (Option<usize>, bool) {
        let Some(Overlay::Dialog(Dialog::Commit(form))) = &self.overlay else {
            return (None, false);
        };
        let Some(log) = &form.log else {
            return (None, false);
        };
        (
            log.rows
                .as_ref()
                .and_then(|rows| rows.iter().position(|row| row.oid == oid)),
            log.message.is_some(),
        )
    }

    pub(super) fn open_commit_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.active_git_ready() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        if self.workspace.panel != Panel::Commit {
            let graph = self.log_has_worktree(cx);
            self.dispatch(Action::ShowPanel(Panel::Commit), cx);
            self.graph_worktree = graph;
        }
        let mut form = CommitDialog::new(target, self.commit_options());
        if let Some(group) = self.working_group() {
            if !self.files_ready() || !group.clean {
                return;
            }
            form.source = Some(Source::Selected);
            form.selected = Some(group.clone());
        }
        self.sync_commit_amend(cx);
        self.open_confirmation(Dialog::Commit(form), w, cx);
        self.focus_commit_message(w, cx);
        self.refresh_app_menus(cx);
    }

    fn commit_form_mut(&mut self) -> Option<&mut CommitDialog> {
        match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::Commit(form))) => Some(form),
            _ => None,
        }
    }

    fn form_snapshot(&self, form: &CommitDialog) -> Option<&ChangesSnapshot> {
        let snapshot = self.workspace.daily.changes.as_ref()?;
        if form.source == Some(Source::Selected)
            && !form
                .selected
                .as_ref()
                .is_some_and(|group| group.matches_snapshot(snapshot))
        {
            return None;
        }
        (snapshot.worktree == form.target && Some(&form.target) == self.active_worktree())
            .then_some(snapshot)
    }

    pub(super) fn close_commit_subdialog(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(form) = self.commit_form_mut()
            && form.file_menu.take().is_some()
        {
            cx.notify();
            return true;
        }
        #[cfg(windows)]
        if let Some(form) = self.commit_form_mut()
            && form.spelling.take().is_some()
        {
            self.focus_commit_message(w, cx);
            return true;
        }
        match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::Commit(form))) if form.log.is_some() => {
                form.log = None;
                self.focus_commit_message(w, cx);
                true
            }
            Some(Overlay::Dialog(Dialog::Commit(form))) if form.amend.is_some() => {
                self.toggle_commit_amend(cx);
                false
            }
            Some(Overlay::Dialog(Dialog::AmendCommit(dialog))) if dialog.back.is_some() => {
                let Some(form) = dialog.back.take() else {
                    return false;
                };
                self.pending_push_commit = None;
                self.open_confirmation(Dialog::Commit(*form), w, cx);
                self.focus_commit_message(w, cx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn sync_commit_amend(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.workspace.daily.changes.as_ref().filter(|s| {
            self.workspace.panel == Panel::Commit && Some(&s.worktree) == self.active_worktree()
        }) else {
            self.daily_ui.amend_check = None;
            return;
        };
        let Some(oid) = &snapshot.head.oid else {
            self.daily_ui.amend_check = None;
            return;
        };
        if !self.active_git_ready() || self.amend_check().is_some() {
            return;
        }
        let head = Rc::new(snapshot.head.clone());
        let root = snapshot.worktree.root.clone();
        let oid = oid.clone();
        self.daily_ui.amend_check = Some(AmendCheck {
            target: snapshot.worktree.clone(),
            head: head.clone(),
            branches: self
                .workspace
                .daily
                .branches
                .as_ref()
                .map(std::sync::Arc::downgrade),
            result: None,
        });
        let task = cx.background_spawn(async move { AmendInfo::read(&root, &oid) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(check) = view
                    .daily_ui
                    .amend_check
                    .as_mut()
                    .filter(|check| Rc::ptr_eq(&check.head, &head))
                {
                    check.result = Some(result.map(Rc::new));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn amend_check(&self) -> Option<&AmendCheck> {
        let snapshot = self.workspace.daily.changes.as_ref()?;
        let check = self.daily_ui.amend_check.as_ref()?;
        // A fetch or push can change publication without changing HEAD.
        let same_refs = match (&check.branches, &self.workspace.daily.branches) {
            (Some(old), Some(new)) => old.as_ptr() == std::sync::Arc::as_ptr(new),
            (None, None) => true,
            _ => false,
        };
        (same_refs
            && *check.head == snapshot.head
            && check.target == snapshot.worktree
            && Some(&check.target) == self.active_worktree())
        .then_some(check)
    }

    pub(super) fn amend_unavailable(&self) -> Option<&str> {
        if let Some(problem) = self.active_git_problem() {
            return Some(problem);
        }
        let daily = &self.workspace.daily;
        if daily.changes_summary.has_conflicts {
            return Some(tr!(COMMIT_RESOLVE_CONFLICTS_BEFORE_COMMITTING));
        }
        if self.has_ongoing_operation() {
            return Some(tr!(
                COMMIT_CHECK_FINISH_CURRENT_GIT_OPERATION_BEFORE_COMMITTING
            ));
        }
        if daily.changes.is_none() || daily.changes_loading || daily.awaiting_validation() {
            return Some(tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION));
        }
        if daily.changes.as_ref().is_some_and(|s| s.head.oid.is_none()) {
            return Some(tr!(COMMIT_FORM_NO_HEAD));
        }
        if !self.can_start_repo_op() {
            return Some(tr!(COMMIT_WAITING_CURRENT_REPOSITORY_OPERATION));
        }
        AmendInfo::unavailable(
            self.amend_check().and_then(|check| check.result.as_ref()),
            self.allow_published_amend,
        )
    }

    pub(super) fn can_amend_head(&self) -> bool {
        self.amend_unavailable().is_none()
    }

    pub(super) fn toggle_commit_amend(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let dialog = if let Some(Overlay::Dialog(Dialog::Commit(form))) = &self.overlay {
            if form.amend.is_none() && self.form_snapshot(form).is_none() {
                return;
            }
            true
        } else {
            false
        };
        let active = if let Some(form) = self.commit_form_mut() {
            form.amend.take()
        } else {
            self.daily_ui.amend.take()
        };
        if let Some(amend) = active {
            amend.restore(&draft, cx);
        } else {
            if !self.can_amend_head() {
                return;
            }
            let Some(check) = self.amend_check() else {
                return;
            };
            let Some(Ok(info)) = &check.result else {
                return;
            };
            let text = draft.read(cx).text();
            let amend = AmendDraft {
                head: check.head.clone(),
                previous: (dialog || text.trim().is_empty()).then(|| text.to_owned()),
                info: info.clone(),
            };
            if amend.previous.is_some() {
                draft.update(cx, |field, cx| {
                    field.set_text(amend.info.message.clone(), cx)
                });
            }
            if let Some(form) = self.commit_form_mut() {
                form.amend = Some(amend);
            } else {
                self.daily_ui.amend = Some(amend);
            }
        }
        cx.notify();
    }

    pub(super) fn open_commit_message_log(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.message_log(None, w, cx)
    }

    pub(super) fn reuse_graph_message(
        &mut self,
        commit: Commit,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_commit_dialog(w, cx);
        self.message_log(Some(commit), w, cx);
    }

    fn message_log(&mut self, selected: Option<Commit>, w: &mut Window, cx: &mut Context<Self>) {
        if !self.active_git_ready() {
            return;
        }
        let Some(form) = self.commit_form_mut() else {
            return;
        };
        let root = form.target.root.clone();
        let filter =
            cx.new(|cx| TextField::search(msg::WINDOW_SEARCH_COMMITS_OR_HASHES_ACTION, cx));
        cx.subscribe(&filter, |_, _, _: &text_field::Changed, cx| cx.notify())
            .detach();
        filter.focus_handle(cx).focus(w, cx);
        form.log = Some(MessageLog {
            filter: filter.clone(),
            scroll: Default::default(),
            rows: None,
            graph: None,
            selected: None,
            range_anchor: None,
            message: None,
            error: None,
        });
        if let Some(commit) = selected {
            let rows = vec![commit];
            if let Some(log) = form.log.as_mut() {
                log.graph = Some(super::graph::Graph::from_commits(&rows));
                log.rows = Some(rows);
            }
            self.select_commit_message(0, cx);
            return;
        }
        let task = cx.background_spawn(async move { history::recent(&root) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(log) = view
                    .commit_form_mut()
                    .and_then(|form| form.log.as_mut())
                    .filter(|log| log.filter == filter)
                else {
                    return;
                };
                match result {
                    Ok(rows) => {
                        log.graph = Some(super::graph::Graph::from_commits(&rows));
                        log.rows = Some(rows);
                    }
                    Err(error) => log.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn step_message_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        use super::list_keys::Move;
        self.navigate_message_log(if forward { Move::Down } else { Move::Up }, true, cx);
    }

    fn navigate_message_log(
        &mut self,
        key: super::list_keys::Move,
        wrap: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(log) = self.commit_form_mut().and_then(|form| form.log.as_ref()) else {
            return;
        };
        let filter = log.filter.read(cx).text().trim().to_lowercase();
        let matches: Vec<_> = log.matching(&filter).map(|(i, _)| i).collect();
        let current = log.selected.and_then(|i| matches.binary_search(&i).ok());
        let next = if wrap {
            super::search_nav::next(current, matches.len(), key == super::list_keys::Move::Down)
        } else {
            let height = f32::from(log.scroll.bounds().size.height);
            let page = super::scrollbar::page_rows(height, MESSAGE_ROW_HEIGHT, true);
            key.target(current, matches.len(), page as usize)
        };
        if let Some(i) = next {
            log.scroll.scroll_to_item(i);
            self.select_commit_message(matches[i], cx);
        }
    }

    pub(super) fn select_commit_message(&mut self, index: usize, cx: &mut Context<Self>) {
        self.select_message_range(index, None, cx);
    }

    fn jump_message_edge(&mut self, edge: &super::LogEdge, cx: &mut Context<Self>) {
        let Some(log) = self.commit_form_mut().and_then(|form| form.log.as_ref()) else {
            return;
        };
        let filter = log.filter.read(cx).text().trim().to_lowercase();
        let matches: Vec<_> = log.matching(&filter).map(|(i, _)| i).collect();
        let Some(pos) = edge.position(matches.len()) else {
            return;
        };
        let anchor = edge.extend.then(|| {
            log.range_anchor
                .into_iter()
                .chain(log.selected)
                .find(|i| matches.binary_search(i).is_ok())
                .unwrap_or(matches[0])
        });
        log.scroll.scroll_to_item(pos);
        self.select_message_range(matches[pos], anchor, cx);
    }

    // The preview and Use Message/ID still refer to the active end of the range.
    fn select_message_range(
        &mut self,
        index: usize,
        anchor: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if !self.active_git_ready() {
            return;
        }
        let Some(form) = self.commit_form_mut() else {
            return;
        };
        let Some(log) = form.log.as_mut() else { return };
        let Some(commit) = log.rows.as_ref().and_then(|rows| rows.get(index)) else {
            return;
        };
        log.range_anchor = anchor;
        if log.selected == Some(index) && log.error.is_none() {
            cx.notify();
            return;
        }
        let oid = commit.oid.clone();
        let root = form.target.root.clone();
        let filter = log.filter.clone();
        log.selected = Some(index);
        log.message = None;
        log.error = None;
        let task = cx.background_spawn(async move { history::message_for_commit(&root, &oid) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(log) = view
                    .commit_form_mut()
                    .and_then(|form| form.log.as_mut())
                    .filter(|log| log.filter == filter && log.selected == Some(index))
                else {
                    return;
                };
                match result {
                    Ok(message) => log.message = Some(message),
                    Err(error) => log.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn use_commit_message(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let target = self.active_worktree().cloned();
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let Some(form) = self
            .commit_form_mut()
            .filter(|form| Some(&form.target) == target.as_ref())
        else {
            return;
        };
        let Some(message) = form.log.as_mut().and_then(|log| log.message.take()) else {
            return;
        };
        form.log = None;
        draft.update(cx, |field, cx| field.set_text(message, cx));
        self.focus_commit_message(w, cx);
    }

    fn use_commit_id(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let target = self.active_worktree().cloned();
        let Some(form) = self
            .commit_form_mut()
            .filter(|form| Some(&form.target) == target.as_ref())
        else {
            return;
        };
        let Some(oid) = form
            .log
            .as_ref()
            .and_then(|log| log.selected.and_then(|index| log.rows.as_ref()?.get(index)))
            .map(|commit| commit.oid.clone())
        else {
            return;
        };
        form.log = None;
        draft.update(cx, |field, cx| {
            let mut text = field.text().to_owned();
            if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                text.push(' ');
            }
            text.push_str(&oid);
            field.set_text(text, cx);
        });
        self.focus_commit_message(w, cx);
    }

    pub(super) fn submit_commit_dialog(
        &mut self,
        push: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::Commit(form))) = &self.overlay else {
            return;
        };
        let Some(snapshot) = self.form_snapshot(form) else {
            return;
        };
        let amend = form.amend_oid(snapshot).map(str::to_owned);
        if form.log.is_some()
            || (form.amend.is_some() && (amend.is_none() || !self.can_amend_head()))
        {
            return;
        }
        let scope = form.scope(snapshot);
        self.submit_commit_scope(scope, amend.as_deref(), form.options, push, w, cx);
    }

    #[cfg(windows)]
    pub(super) fn accepts_commit_spelling(&self) -> bool {
        matches!(&self.overlay, Some(Overlay::Dialog(Dialog::Commit(form)))
            if form.log.is_none() && form.spelling.is_none() && Some(&form.target) == self.active_worktree())
    }

    #[cfg(windows)]
    pub(super) fn show_commit_spelling(
        &mut self,
        result: Result<Rc<super::spelling::Report>, String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = self.commit_form_mut() {
            match result {
                Ok(report) => {
                    form.error = None;
                    form.spelling = Some(report);
                    self.overlay_focus.focus(w, cx);
                }
                Err(status) => form.error = Some(status),
            }
            cx.notify();
        }
    }

    pub(super) fn render_commit_dialog(
        &self,
        form: &CommitDialog,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(log) = &form.log {
            return self.render_commit_message_log(log, height, cx);
        }
        #[cfg(windows)]
        if let Some(report) = &form.spelling {
            return div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(dialog_heading(tr!(WORKFLOW_SPELL)))
                .child(
                    div()
                        .id("commit-spelling-results")
                        .max_h(height * 0.6)
                        .overflow_y_scroll()
                        .children(super::spelling::items(report, cx))
                        .keyboard_scroll(),
                )
                .child(
                    text_button("commit-spelling-back", tr!(COMMON_CLOSE), false)
                        .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                );
        }
        let snapshot = self.form_snapshot(form);
        let source = form.source(snapshot);
        let (rows, count) = snapshot.map_or((0, 0), |snap| match source {
            Source::Staged => {
                let excluded = if form.excluded_staged.is_empty() {
                    0
                } else {
                    snap.staged
                        .iter()
                        .filter(|file| form.excluded_staged.contains(&file.path))
                        .count()
                };
                (snap.staged.len(), snap.staged.len() - excluded)
            }
            Source::Local => (
                snap.unstaged.len(),
                snap.unstaged
                    .iter()
                    .filter(|file| form.includes_local(file))
                    .count(),
            ),
            Source::Selected => {
                let n = form.selected.as_ref().map_or(0, |g| g.len());
                (n, n)
            }
        });
        let amend = form.amend.is_some();
        let same_head = snapshot.is_some_and(|snapshot| form.amend_oid(snapshot).is_some());
        let git_ready = self.active_git_ready();
        let can_amend = snapshot.is_some() && self.can_amend_head();
        let enabled = snapshot.is_some()
            && self.commit_request_ready(cx)
            && if amend {
                same_head && can_amend
            } else {
                count > 0
            };
        let status = if snapshot.is_none()
            && source == Source::Selected
            && !self.workspace.daily.changes_loading
        {
            tr!(COMMIT_FORM_SELECTION_CHANGED)
        } else if amend && !same_head && snapshot.is_some() {
            tr!(COMMIT_FORM_HEAD_CHANGED)
        } else if let Some(reason) = self.amend_unavailable() {
            reason
        } else if form.amend.as_ref().is_some_and(|a| a.info.published) {
            tr!(COMMIT_FORM_PUBLISHED)
        } else {
            ""
        };
        let table_snapshot = self.workspace.daily.changes.clone();
        let list = uniform_list(
            "commit-form-files",
            rows,
            cx.processor(move |view, range: Range<usize>, _, cx| {
                let Some(Overlay::Dialog(Dialog::Commit(form))) = &view.overlay else {
                    return Vec::new();
                };
                let Some(snapshot) = table_snapshot
                    .as_ref()
                    .filter(|s| s.worktree == form.target)
                else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| {
                        let file = match source {
                            Source::Staged => snapshot.staged.get(index),
                            Source::Local => snapshot.unstaged.get(index),
                            Source::Selected => None,
                        };
                        let path = if source == Source::Selected {
                            form.selected.as_ref()?.path_at(index)?
                        } else {
                            file?.path.as_path()
                        };
                        let enabled =
                            file.is_some_and(|f| !matches!(f.kind, ChangeKind::Conflicted(_)));
                        let checked = match source {
                            Source::Staged => !form.excluded_staged.contains(path),
                            Source::Local => file.is_some_and(|f| form.includes_local(f)),
                            Source::Selected => true,
                        };
                        let clicked_path = Rc::<Path>::from(path);
                        let menu_path = clicked_path.clone();
                        let toggle_path = clicked_path.clone();
                        let row = div().id(("commit-form-file", index));
                        #[cfg(all(test, windows))]
                        let row = if index == 0 {
                            super::repo_tabs::native_test::track_as(row, "commit-first-file".into())
                        } else {
                            row
                        };
                        Some(
                            row.when(form.file_cursor == Some(index), |r| {
                                r.bg(rgb(theme().active))
                            })
                            .h(px(28.))
                            .pr(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .selectable_button_feedback(form.file_cursor == Some(index))
                            .on_mouse_down(
                                gpui::MouseButton::Right,
                                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(form) = view.commit_form_mut() {
                                        form.file_cursor = Some(index);
                                        form.file_menu = Some(Box::new(FileMenu {
                                            position: event.position,
                                            path: menu_path.clone(),
                                        }));
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_click(cx.listener(move |view, event: &gpui::ClickEvent, _, cx| {
                                let Some(form) = view.commit_form_mut() else {
                                    return;
                                };
                                form.file_cursor = Some(index);
                                cx.notify();
                                if event.click_count() == 2 {
                                    view.preview_commit_file(Some(&clicked_path), cx);
                                }
                            }))
                            .child(
                                div()
                                    .id(("commit-check", index))
                                    .pl(px(8.))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .child(check_indicator(checked))
                                    .role(Role::CheckBox)
                                    .aria_label(file_name(path))
                                    .aria_toggled(if checked {
                                        Toggled::True
                                    } else {
                                        Toggled::False
                                    })
                                    .aria_disabled(!enabled)
                                    .when(enabled, |mark| {
                                        mark.on_click(cx.listener(move |view, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(form) = view.commit_form_mut() {
                                                form.file_cursor = Some(index);
                                                form.toggle_file(source, &toggle_path, checked);
                                                cx.notify();
                                            }
                                        }))
                                    })
                                    .when(!enabled, |mark| mark.opacity(0.5)),
                            )
                            .child(super::file_icons::file_type_icon(path).size(px(16.)))
                            .child(elide(file_name(path)).w(px(200.)))
                            .child(
                                elide(directory_name(path))
                                    .flex_1()
                                    .text_color(rgb(theme().muted)),
                            ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scrollbar(&form.file_scroll)
        .check_keys(
            &form.file_scroll,
            form.file_cursor,
            rows,
            cx,
            move |v, index, toggle, _| {
                let Some(snapshot) = v.workspace.daily.changes.clone() else {
                    return;
                };
                let Some(form) = v
                    .commit_form_mut()
                    .filter(|form| snapshot.worktree == form.target)
                else {
                    return;
                };
                form.file_cursor = Some(index);
                if !toggle {
                    return;
                }
                let file = match source {
                    Source::Staged => snapshot.staged.get(index),
                    Source::Local => snapshot.unstaged.get(index),
                    Source::Selected => None,
                };
                if let Some(file) = file.filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_))) {
                    let checked = if source == Source::Staged {
                        !form.excluded_staged.contains(&file.path)
                    } else {
                        form.includes_local(file)
                    };
                    form.toggle_file(source, &file.path, checked);
                }
            },
        )
        .h(((height * 0.26).clamp(px(84.), px(280.))
            + px(f32::from(githalo::i18n::DEFAULT_COMMIT_DRAFT_HEIGHT))
            - self.daily_ui.draft_height)
            .max(px(64.)));
        let staged = snapshot.is_some_and(|s| !s.staged.is_empty());
        let local = snapshot.is_some_and(|s| !s.unstaged.is_empty());
        let selected = form.selected.is_some() && snapshot.is_some();
        let switchable = (staged && local) || (selected && (staged || local));
        let mode = |value, id, label, cx: &mut Context<Self>| {
            let available = match value {
                Source::Staged => staged,
                Source::Local => local,
                Source::Selected => selected,
            };
            commit_option(
                id,
                label,
                source == value,
                available && (switchable || source != value),
                Role::RadioButton,
                cx.listener(move |view, _, _, cx| {
                    if let Some(form) = view.commit_form_mut() {
                        form.source = Some(value);
                        form.file_cursor = None;
                        form.file_menu = None;
                        form.file_scroll = gpui::UniformListScrollHandle::new();
                        cx.notify();
                    }
                }),
            )
        };
        let can_preview = git_ready && form.file_cursor.is_some_and(|i| i < rows);
        div().min_h_0().child(
            div()
                .id("commit-form")
                .children(self.commit_file_menu(form, cx))
                .key_context("CommitMessageInput")
                .on_action(cx.listener(Self::complete_commit_path))
                .flex()
                .flex_col()
                .gap(px(8.))
                .scrollable_y()
                .on_action(
                    cx.listener(|view, _: &CommitNow, w, cx| {
                        view.submit_commit_dialog(false, w, cx)
                    }),
                )
                .on_action(cx.listener(|view, _: &CommitAndPushNow, w, cx| {
                    view.submit_commit_dialog(true, w, cx)
                }))
                .child(dialog_heading(tr!(COMMIT_FORM_HEADING)))
                .child(
                    div()
                        .text_color(rgb(theme().muted))
                        .child(tr!(COMMIT_FORM_INSTRUCTIONS)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .items_center()
                        .when(form.selected.is_some(), |row| {
                            row.child(mode(
                                Source::Selected,
                                "commit-source-selected",
                                tr!(COMMIT_FORM_SELECTED),
                                cx,
                            ))
                        })
                        .child(mode(
                            Source::Staged,
                            "commit-source-staged",
                            tr!(COMMIT_FORM_STAGED),
                            cx,
                        ))
                        .child(mode(
                            Source::Local,
                            "commit-source-local",
                            tr!(COMMIT_FORM_LOCAL),
                            cx,
                        ))
                        .child(div().flex_1())
                        .child(tr_format!(CommitFormFileCount, count))
                        .child(
                            command_button(
                                "commit-show-changes",
                                tr!(WORKFLOW_SHOW),
                                false,
                                can_preview,
                            )
                            .when(can_preview, |button| {
                                button.on_click(
                                    cx.listener(|view, _, _, cx| {
                                        view.preview_commit_file(None, cx)
                                    }),
                                )
                            }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(4.))
                                .bg(rgb(theme().panel))
                                .child(div().w(px(246.)).pl(px(46.)).child(tr!(COMMIT_FORM_NAME)))
                                .child(tr!(COMMIT_FORM_DIRECTORY)),
                        )
                        .child(list),
                )
                .child(self.draft_splitter("commit-form-splitter", cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!(COMMON_COMMIT_MESSAGE)),
                        )
                        .child(div().flex_1())
                        .children({
                            #[cfg(windows)]
                            {
                                Some(self.spelling_button(cx))
                            }
                            #[cfg(not(windows))]
                            {
                                None::<AnyElement>
                            }
                        })
                        .child(
                            command_button(
                                "select-from-log",
                                tr!(COMMIT_FORM_SELECT_LOG),
                                false,
                                git_ready,
                            )
                            .when(git_ready, |button| {
                                button.on_click(
                                    cx.listener(|view, _, w, cx| {
                                        view.open_commit_message_log(w, cx)
                                    }),
                                )
                            }),
                        ),
                )
                .children(self.draft().cloned())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(4.))
                        .child(commit_option(
                            "commit-form-amend",
                            tr!(COMMIT_AMEND_LAST_COMMIT),
                            amend,
                            amend || can_amend,
                            Role::CheckBox,
                            cx.listener(|view, _, _, cx| view.toggle_commit_amend(cx)),
                        ))
                        .when(!status.is_empty(), |panel| {
                            panel.child(
                                div()
                                    .pl(px(24.))
                                    .text_sm()
                                    .text_color(rgb(theme().muted))
                                    .child(status.to_owned()),
                            )
                        })
                        .child(commit_option(
                            "commit-form-more",
                            tr!(COMMIT_FORM_MORE),
                            form.more,
                            true,
                            Role::CheckBox,
                            cx.listener(|view, _, _, cx| {
                                if let Some(form) = view.commit_form_mut() {
                                    form.more = !form.more;
                                    cx.notify();
                                }
                            }),
                        ))
                        .when(form.more, |panel| {
                            panel.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .pl(px(24.))
                                    .gap(px(4.))
                                    .child(commit_option(
                                        "commit-form-sign-off",
                                        tr!(COMMIT_FORM_SIGN_OFF),
                                        form.options.sign_off,
                                        true,
                                        Role::CheckBox,
                                        cx.listener(|view, _, _, cx| {
                                            if let Some(form) = view.commit_form_mut() {
                                                form.options.sign_off = !form.options.sign_off;
                                                cx.notify();
                                            }
                                        }),
                                    ))
                                    .child(commit_option(
                                        "commit-form-bypass",
                                        tr!(COMMIT_FORM_BYPASS),
                                        form.options.no_verify,
                                        true,
                                        Role::CheckBox,
                                        cx.listener(|view, _, _, cx| {
                                            if let Some(form) = view.commit_form_mut() {
                                                form.options.no_verify = !form.options.no_verify;
                                                cx.notify();
                                            }
                                        }),
                                    ))
                                    .child(commit_option(
                                        "commit-form-review",
                                        tr!(COMMIT_REVIEW_DIFF_BEFORE_COMMIT),
                                        self.commit_review_before,
                                        true,
                                        Role::CheckBox,
                                        cx.listener(|view, _, _, cx| {
                                            view.commit_review_before = !view.commit_review_before;
                                            view.save_preferences();
                                            cx.notify();
                                        }),
                                    )),
                            )
                        }),
                )
                .when(form.options.no_verify, |panel| {
                    panel.child(super::daily::skipped_checks_notice())
                })
                .when_some(form.error.clone(), |panel, error| {
                    panel.child(div().text_color(rgb(theme().warning)).child(error))
                })
                .child(
                    div()
                        .border_t_1()
                        .border_color(rgb(theme().border))
                        .pt(px(8.))
                        .flex()
                        .gap(px(8.))
                        .justify_end()
                        .child(
                            command_button(
                                "commit-form-submit",
                                tr!(COMMIT_FORM_TITLE),
                                true,
                                enabled,
                            )
                            .w(px(120.))
                            .when(enabled, |button| {
                                button.on_click(cx.listener(|view, _, w, cx| {
                                    view.submit_commit_dialog(false, w, cx)
                                }))
                            }),
                        )
                        .child(
                            command_button(
                                "commit-form-push",
                                tr!(COMMIT_FORM_PUSH),
                                false,
                                enabled,
                            )
                            .w(px(120.))
                            .when(enabled, |button| {
                                button.on_click(cx.listener(|view, _, w, cx| {
                                    view.submit_commit_dialog(true, w, cx)
                                }))
                            }),
                        )
                        .child(
                            text_button("commit-form-cancel", tr!(COMMON_CANCEL), false)
                                .w(px(120.))
                                .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                        ),
                ),
        )
    }

    fn render_commit_message_log(
        &self,
        log: &MessageLog,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let filter = log.filter.read(cx).text().trim().to_lowercase();
        let git_ready = self.active_git_ready();
        let mut current = None;
        let rows: Vec<AnyElement> = log
            .matching(&filter)
            .enumerate()
            .map(|(position, (index, row))| {
                if log.selected == Some(index) {
                    current = Some(position);
                }
                let label = format!(
                    "{} · {} · {}",
                    row.oid.get(..8).unwrap_or(&row.oid),
                    row.subject,
                    row.author
                );
                let graph_width = log
                    .graph
                    .as_ref()
                    .map_or(24., |graph| graph.width.min(120.));
                div()
                    .id(("commit-log-row", index))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .aria_selected(log.is_selected(index))
                    .when(row.is_unpushed, |row| {
                        row.aria_description(tr!(LOG_UNPUSHED_COMMIT))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(MESSAGE_ROW_HEIGHT))
                    .when(log.is_selected(index), |row| row.bg(rgb(theme().active)))
                    .aria_disabled(!git_ready)
                    .when(git_ready, |item| {
                        item.selectable_button_feedback(log.is_selected(index))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.select_commit_message(index, cx)
                            }))
                    })
                    .when(!git_ready, |item| item.opacity(0.52))
                    .when(filter.is_empty(), |item| {
                        item.child(super::graph::cell(
                            log.graph.clone(),
                            index,
                            graph_width,
                            row.stash.is_some(),
                        ))
                    })
                    .child(elide(label).flex_1().min_w_0())
                    .into_any_element()
            })
            .collect();
        let has_message = log.message.is_some();
        let status = if log.rows.is_none() || (log.selected.is_some() && !has_message) {
            tr!(COMMIT_FORM_LOADING_MESSAGE)
        } else if rows.is_empty() {
            tr!(COMMIT_FORM_EMPTY_LOG)
        } else {
            ""
        };
        let list_height = (height * 0.32).clamp(px(80.), px(360.));
        let preview_height = (height * 0.20).clamp(px(64.), px(200.));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .min_h_0()
            .child(dialog_heading(tr!(COMMIT_FORM_SELECT_LOG)))
            .child(
                super::search_nav::filter_row(
                    "message-nav",
                    &log.filter,
                    if filter.is_empty() || !git_ready {
                        super::search_nav::Status::Idle
                    } else {
                        super::search_nav::Status::at(current, rows.len())
                    },
                    Self::step_message_match,
                    cx,
                )
                .flex_none(),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h(list_height + preview_height)
                    .min_h_0()
                    .child(
                        self.panes.rows(
                            "message-log-list",
                            tr!(COMMIT_FORM_SELECT_LOG),
                            list_height,
                            div()
                                .id("commit-log-files")
                                .tab_index(0)
                                .key_context("MessageLog RowArrows")
                                .on_action(cx.listener(
                                    |view, key: &super::list_keys::Move, _, cx| {
                                        view.navigate_message_log(*key, false, cx)
                                    },
                                ))
                                .on_action(cx.listener(|view, edge: &super::LogEdge, _, cx| {
                                    view.jump_message_edge(edge, cx)
                                }))
                                .on_action(cx.listener(|view, _: &super::ListPageUp, _, cx| {
                                    view.navigate_message_log(
                                        super::list_keys::Move::PageUp,
                                        false,
                                        cx,
                                    )
                                }))
                                .on_action(cx.listener(|view, _: &super::ListPageDown, _, cx| {
                                    view.navigate_message_log(
                                        super::list_keys::Move::PageDown,
                                        false,
                                        cx,
                                    )
                                }))
                                .track_scrollbar(&log.scroll)
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .border_1()
                                .border_color(rgb(theme().border))
                                .children(rows),
                            div()
                                .id("commit-log-message")
                                .flex_1()
                                .min_h_0()
                                .px(px(8.))
                                .py(px(4.))
                                .overflow_y_scroll()
                                .bg(rgb(theme().panel))
                                .child(
                                    log.error
                                        .clone()
                                        .or_else(|| log.message.clone())
                                        .unwrap_or_else(|| status.to_owned()),
                                )
                                .keyboard_scroll(),
                            cx,
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        command_button(
                            "commit-log-use",
                            tr!(COMMIT_FORM_USE_MESSAGE),
                            true,
                            has_message,
                        )
                        .when(has_message, |button| {
                            button.on_click(
                                cx.listener(|view, _, w, cx| view.use_commit_message(w, cx)),
                            )
                        }),
                    )
                    .child(
                        command_button(
                            "commit-log-use-id",
                            tr!(COMMIT_FORM_USE_ID),
                            false,
                            log.selected.is_some(),
                        )
                        .when(log.selected.is_some(), |button| {
                            button.on_click(cx.listener(|view, _, w, cx| view.use_commit_id(w, cx)))
                        }),
                    )
                    .child(
                        text_button("commit-log-back", tr!(COMMON_CANCEL), false)
                            .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                    ),
            )
    }
}

fn commit_option(
    id: &'static str,
    label: &'static str,
    checked: bool,
    enabled: bool,
    role: Role,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(role)
        .aria_label(label)
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .aria_disabled(!enabled)
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(24.))
        .px(px(4.))
        .rounded(px(4.))
        .when(enabled, |row| {
            row.tab_index(0).button_feedback().on_click(on_click)
        })
        .when(!enabled, |row| row.opacity(0.5))
        .child(if role == Role::RadioButton {
            super::admin::radio_dot(checked)
        } else {
            check_indicator(checked)
        })
        .child(label)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn directory_name(path: &Path) -> String {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| ".".into(), |path| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::daily::tests::{init_test_repo, run_test_git};
    use githalo::staging::changes;

    #[test]
    fn amend_requires_a_successful_check_and_explicit_permission_for_published_history() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        assert!(AmendInfo::unavailable(None, true).is_some());
        assert!(AmendInfo::unavailable(Some(&Err("read failed".into())), true).is_some());
        run_test_git(
            root,
            &["commit", "--allow-empty", "-qm", "subject", "-m", "body"],
        );
        let head = changes(&target).unwrap().head;
        let read = || AmendInfo::read(root, head.oid.as_deref().unwrap()).map(Rc::new);
        let local = read();
        assert_eq!(local.as_ref().unwrap().message, "subject\n\nbody");
        assert!(AmendInfo::unavailable(Some(&local), false).is_none());
        run_test_git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let published = read();
        assert!(AmendInfo::unavailable(Some(&published), false).is_some());
        assert!(AmendInfo::unavailable(Some(&published), true).is_none());

        let draft = AmendDraft {
            head: Rc::new(head),
            previous: None,
            info: local.unwrap(),
        };
        assert!(draft.matches(&changes(&target).unwrap()));
        run_test_git(root, &["switch", "-qc", "another"]);
        assert!(!draft.matches(&changes(&target).unwrap()));
    }

    #[test]
    fn staged_selection_and_local_edits_use_independent_scopes() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        for path in ["a.txt", "b.txt"] {
            std::fs::write(root.join(path), "staged").unwrap();
        }
        run_test_git(root, &["add", "a.txt", "b.txt"]);
        std::fs::write(root.join("a.txt"), "local edit").unwrap();
        let snapshot = changes(&target).unwrap();
        let mut form = CommitDialog::new(target, CommitOptions::default());
        assert_eq!(form.scope(&snapshot), CommitScope::AllStaged);
        let (side, file) = form.preview_file(&snapshot, 0).unwrap();
        assert_eq!(side, DiffSide::Staged);
        let staged = githalo::staging::diff(&snapshot, side, &file).unwrap();
        assert!(staged.text.contains("+staged"));
        assert!(!staged.text.contains("local edit"));
        assert!(form.preview_file(&snapshot, 2).is_none());
        form.excluded_staged.insert("b.txt".into());
        assert_eq!(
            form.scope(&snapshot),
            CommitScope::CheckedPaths {
                include_full: vec![],
                include_staged_only: vec!["a.txt".into()],
            }
        );
        form.source = Some(Source::Local);
        let (side, file) = form.preview_file(&snapshot, 0).unwrap();
        assert_eq!(side, DiffSide::Unstaged);
        let local = githalo::staging::diff(&snapshot, side, &file).unwrap();
        assert!(local.text.contains("-staged"));
        assert!(local.text.contains("+local edit"));
        assert_eq!(
            form.scope(&snapshot),
            CommitScope::CheckedPaths {
                include_full: vec!["a.txt".into()],
                include_staged_only: vec![],
            }
        );
    }
}
