use super::graph_view::Bookmark;
use super::*;
use crate::ui::stash::{StashMenuAction, StashOperation};
use githalo::stash::StashEntry;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct StashTree {
    pub(super) snapshot: Option<Arc<StashSnapshot>>,
    pub(super) branch_rows: usize,
    pub(super) focus: Option<String>,
    pub(super) jump: Option<String>,
    collapsed: bool,
    hidden: HashSet<usize>,
    observed: std::sync::Weak<StashSnapshot>,
}

impl StashTree {
    pub(super) fn visible(&self, index: usize) -> bool {
        !self.hidden.contains(&index)
    }

    fn entries(&self) -> &[StashEntry] {
        self.snapshot.as_ref().map_or(&[], |s| s.entries())
    }

    fn replace(&mut self, snapshot: Arc<StashSnapshot>) {
        // Reflog positions change on push and drop. Match the old objects before replacing the list.
        if !self.hidden.is_empty() {
            let hidden: HashSet<_> = self
                .entries()
                .iter()
                .filter(|e| !self.visible(e.index))
                .map(|e| &e.oid)
                .collect();
            self.hidden = snapshot
                .entries()
                .iter()
                .filter(|e| hidden.contains(&e.oid))
                .map(|e| e.index)
                .collect();
        }
        self.snapshot = Some(snapshot);
    }
}

impl Log {
    pub(super) fn history_revision(&self) -> Option<&str> {
        self.stash_tree
            .focus
            .as_deref()
            .or(self.revision.as_deref())
    }

    pub(super) fn update_stash_rows(&mut self) {
        self.refs.truncate(self.stash_tree.branch_rows);
        if self.path.is_none() {
            branches::append_stash_rows(
                &mut self.refs,
                self.stash_tree.entries(),
                "",
                self.stash_tree.collapsed,
            );
        }
    }

    pub(super) fn install_stashes(&mut self, snapshot: Arc<StashSnapshot>, graph: Arc<StashGraph>) {
        if self.path.is_some() || snapshot.worktree() != &self.target {
            return;
        }
        self.stash_tree.replace(snapshot);
        self.stashes = graph;
        self.update_stash_rows();
    }

    fn toggle_stash(&mut self, index: usize) {
        if !self.stash_tree.hidden.remove(&index) {
            self.stash_tree.hidden.insert(index);
        }
        self.rebuild_graph();
    }

    fn reveal_stash(&mut self, entry: &StashEntry) -> Option<usize> {
        if self.stash_tree.hidden.remove(&entry.index) {
            self.rebuild_graph();
            self.visible = None;
        }
        let position = self.commits.iter().position(|c| c.oid == entry.oid);
        if position.is_none() {
            // The base can be outside the current page or unreachable from the checked branches.
            self.stash_tree.focus = Some(entry.base_oid.clone());
            self.stash_tree.jump = Some(entry.oid.clone());
        }
        position
    }
}

impl Inspector {
    pub(super) fn sync_stashes(&mut self, owner: Entity<DesktopView>, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        let view = owner.read(cx);
        let Some(snapshot) = view
            .stash_snapshot()
            .filter(|s| s.worktree() == &log.target)
        else {
            return;
        };
        let observed = Arc::downgrade(snapshot);
        if log.stash_tree.observed.ptr_eq(&observed) {
            return;
        }
        log.stash_tree.observed = observed;
        if log
            .stash_tree
            .snapshot
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, snapshot) || s.entries() == snapshot.entries())
        {
            return;
        }
        let mark = log.bookmark();
        log.install_stashes(snapshot.clone(), view.workspace.stashes.graph.clone());
        self.log_ref_cursor = self
            .log_ref_cursor
            .filter(|&i| i < log.stash_tree.branch_rows);
        self.menu = None;
        if log
            .stash_tree
            .focus
            .as_ref()
            .is_some_and(|base| !log.stash_tree.entries().iter().any(|e| &e.base_oid == base))
        {
            log.stash_tree.focus = None;
            log.stash_tree.jump = None;
            self.load_log(false, cx);
        } else if !log.branch_page.is_empty() {
            log.rebuild_graph();
            self.filter_log_at(Some(&mark), cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_stash_section(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        self.log_ref_cursor = Some(i);
        log.stash_tree.collapsed = !log.stash_tree.collapsed;
        log.update_stash_rows();
        cx.notify();
    }

    pub(super) fn activate_stash(
        &mut self,
        entry: StashEntry,
        toggle: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(log) = self.log.as_mut() else { return };
        if log.stash_tree.entries().get(entry.index) != Some(&entry) {
            return;
        }
        if toggle {
            let mark = log.bookmark();
            log.toggle_stash(entry.index);
            if !log.branch_page.is_empty() {
                self.filter_log_at(Some(&mark), cx);
            }
            cx.notify();
            return;
        }
        let had_filter = log.visible.is_some();
        let position = log.reveal_stash(&entry);
        if let Some(i) = position
            && (!had_filter
                || log
                    .visible
                    .as_ref()
                    .is_some_and(|rows| rows.binary_search(&i).is_ok()))
        {
            self.select_commit(i, cx);
            return;
        }
        if had_filter {
            self.query
                .update(cx, |q, cx| q.restore_text(String::new(), cx));
        }
        if position.is_some() {
            self.filter_log_at(Some(&Bookmark::single(entry.oid)), cx);
        } else {
            self.load_log(false, cx);
        }
    }

    pub(super) fn stash_row(
        &self,
        row: Div,
        log: &Log,
        i: usize,
        entry: &StashEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (label, hint) = branches::stash_row_labels(entry);
        let checked = log.stash_tree.visible(entry.index);
        let selected = checked
            && log
                .selected
                .and_then(|i| log.commits.get(i))
                .is_some_and(|c| log.stashes.indices_for(&c.oid).contains(&entry.index));
        let click = entry.clone();
        let toggle = entry.clone();
        let menu = entry.clone();
        row.id(("log-stash", i))
            .role(Role::ListItem)
            .aria_selected(selected)
            .aria_label(hint.clone())
            .tooltip(tooltip(hint.clone()))
            .when(selected, |s| s.bg(rgb(theme().active)))
            .selectable_button_feedback(selected)
            .when(self.log_ref_cursor == Some(i), |s| {
                s.border_1().border_color(rgb(theme().brand))
            })
            .child(
                div()
                    .id(("log-stash-toggle", i))
                    .role(Role::CheckBox)
                    .aria_label(hint)
                    .aria_toggled(if checked {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .py(px(4.))
                    .child(admin::checkbox_mark(checked))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.log_ref_cursor = Some(i);
                        v.activate_stash(toggle.clone(), true, cx);
                    })),
            )
            .child(icon(Icon::Stack, theme().warning))
            .child(elide(label).flex_1())
            .on_click(cx.listener(move |v, e: &gpui::ClickEvent, _, cx| {
                v.log_ref_cursor = Some(i);
                if e.click_count() == 2 {
                    v.run_stash_action(&click, StashMenuAction::Review(StashOperation::Apply), cx);
                } else {
                    v.activate_stash(click.clone(), false, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    v.log_ref_cursor = Some(i);
                    v.popup = None;
                    v.menu = Some(window_menu::Popup::for_stash(e.position, &menu, |action| {
                        v.stash_action_enabled(&menu, action, cx)
                    }));
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn stash_action_enabled(&self, entry: &StashEntry, action: StashMenuAction, cx: &App) -> bool {
        if action == StashMenuAction::CopyMessage {
            return true;
        }
        let Some(log) = &self.log else { return false };
        let Some(owner) = self.owner.upgrade() else {
            return false;
        };
        let view = owner.read(cx);
        let Some(snapshot) = view
            .stash_snapshot()
            .filter(|s| s.worktree() == &log.target && s.entries().get(entry.index) == Some(entry))
        else {
            return false;
        };
        if view.overlay.is_some() || !view.git_ready_for(&log.target.root) {
            return false;
        }
        match action {
            StashMenuAction::CopyMessage => true,
            StashMenuAction::CompareHead => snapshot.head_oid().is_some(),
            StashMenuAction::CompareCommit => self.selected_commit().is_some(),
            StashMenuAction::Review(_) => view.stash_can_write(),
        }
    }

    pub(super) fn run_stash_action(
        &self,
        entry: &StashEntry,
        action: StashMenuAction,
        cx: &mut Context<Self>,
    ) {
        if !self.stash_action_enabled(entry, action, cx) {
            return;
        }
        if action == StashMenuAction::CopyMessage {
            cx.write_to_clipboard(ClipboardItem::new_string(entry.message.clone()));
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let Some(handle) = owner.read(cx).main_window else {
            return;
        };
        let selected = self.selected_commit().map(|c| c.oid.clone());
        let _ = handle.update(cx, |_, w, cx| {
            owner.update(cx, |v, cx| {
                w.activate_window();
                v.run_stash_menu_action(action, entry, selected, w, cx);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use branches::{BranchTreeRow, test_git as git};
    use githalo::stash::StashPart;

    fn refresh(log: &mut Log) {
        let snapshot = Arc::new(read_stashes(&log.target).unwrap());
        let graph = Arc::new(StashGraph::read(&snapshot).unwrap());
        log.install_stashes(snapshot, graph);
        log.rebuild_graph();
    }

    fn fixture() -> (tempfile::TempDir, Log) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "--initial-branch=main"]);
        git(root, &["config", "user.name", "UI Test"]);
        git(root, &["config", "user.email", "ui@example.test"]);
        git(root, &["commit", "--allow-empty", "-m", "root"]);
        git(root, &["branch", "old"]);
        git(root, &["commit", "--allow-empty", "-m", "base"]);
        for name in ["first", "second"] {
            std::fs::write(root.join("file"), name).unwrap();
            git(root, &["add", "file"]);
            std::fs::write(root.join("extra"), name).unwrap();
            git(root, &["stash", "push", "-u", "-m", name]);
        }
        let mut log = Log::new(
            WorktreeTarget {
                id: githalo::worktree::WorktreeId::new(1).unwrap(),
                root: root.canonicalize().unwrap(),
                path_revision: 0,
            },
            None,
        );
        log.update_refs(&githalo::branch_ops::read_branches(&log.target).unwrap());
        log.set_page(Default::default(), git_history::recent(root).unwrap());
        refresh(&mut log);
        (dir, log)
    }

    #[test]
    fn one_checkbox_per_stash_controls_all_layers_without_changing_refs_or_selection() {
        let (_dir, mut log) = fixture();
        log.revision = Some("HEAD\nrefs/heads/main".into());
        let page = log.branch_page.clone();
        let start = log.stash_tree.branch_rows;
        assert!(matches!(&log.refs[start..], [
            BranchTreeRow::Section {count: 2, expanded: true, ..},
            BranchTreeRow::Stash {entry:a,..}, BranchTreeRow::Stash {entry:b,..}
        ] if a.index == 0 && b.index == 1));
        let newest = log.stash_tree.entries()[0].clone();
        assert_eq!(log.commits.len(), page.len() + 6);
        log.pick(4, false, false);
        let selection = log.bookmark();
        let oid = log.commits[4].oid.clone();
        log.toggle_stash(0);
        assert_eq!(log.commits.len(), page.len() + 3);
        assert_eq!(log.commits[1].stash, Some(StashPart::Staged));
        assert!(log.restore_selection(&selection));
        assert_eq!(log.commits[log.selected.unwrap()].oid, oid);
        log.stash_tree.collapsed = true;
        log.update_stash_rows();
        assert!(matches!(
            &log.refs[start..],
            [BranchTreeRow::Section {
                count: 2,
                expanded: false,
                ..
            }]
        ));
        assert_eq!(log.commits.len(), page.len() + 3);
        log.toggle_stash(1);
        assert!(Arc::ptr_eq(&page, &log.commits));
        assert_eq!(log.reveal_stash(&newest), Some(0));
        assert_eq!(log.commits[0].oid, newest.oid);
        assert!(log.stash_tree.visible(0) && !log.stash_tree.visible(1));
        assert_eq!(log.history_revision(), Some("HEAD\nrefs/heads/main"));
        assert!(Arc::ptr_eq(&page, &log.branch_page));
    }

    #[test]
    fn refresh_tracks_hidden_stash_across_renumbering_and_removes_empty_section() {
        let (dir, mut log) = fixture();
        let start = log.stash_tree.branch_rows;
        let page = log.branch_page.clone();
        log.toggle_stash(1);
        git(dir.path(), &["stash", "drop", "stash@{0}"]);
        refresh(&mut log);
        assert_eq!(log.refs.len(), start + 2);
        assert!(!log.stash_tree.visible(0));
        assert!(Arc::ptr_eq(&page, &log.commits));
        git(dir.path(), &["stash", "drop", "stash@{0}"]);
        refresh(&mut log);
        assert_eq!(log.refs.len(), start);
        assert!(log.stash_tree.hidden.is_empty());
        std::fs::write(dir.path().join("new"), "new").unwrap();
        git(dir.path(), &["stash", "push", "-u", "-m", "added"]);
        refresh(&mut log);
        assert_eq!(log.refs.len(), start + 2);
        assert!(log.stash_tree.visible(0));
        assert!(Arc::ptr_eq(&page, &log.branch_page));
    }

    #[test]
    fn jump_outside_branch_scope_loads_base_but_keeps_checked_branch_and_file_log_is_separate() {
        let (dir, mut log) = fixture();
        let entry = log.stash_tree.entries()[1].clone();
        log.revision = Some("refs/heads/old".into());
        let (window, page) = HistoryWindow::first(dir.path(), log.history_revision(), 10).unwrap();
        log.set_page(window, page);
        assert_eq!(log.commits.len(), 1);
        assert_eq!(log.reveal_stash(&entry), None);
        let (window, page) = HistoryWindow::first(dir.path(), log.history_revision(), 10).unwrap();
        log.set_page(window, page);
        let mark = Bookmark::single(log.stash_tree.jump.take().unwrap());
        assert!(log.restore_selection(&mark));
        assert_eq!(log.commits[log.selected.unwrap()].oid, entry.oid);
        assert_eq!(log.revision.as_deref(), Some("refs/heads/old"));
        let mut file = Log::new(log.target.clone(), Some("file".into()));
        file.install_stashes(log.stash_tree.snapshot.unwrap(), log.stashes);
        assert!(file.refs.is_empty() && file.stash_tree.snapshot.is_none());
    }
}
