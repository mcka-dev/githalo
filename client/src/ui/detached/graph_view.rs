use super::*;
use branches::BranchTreeRow;
use window_menu::{Availability, GraphState};

#[derive(Default)]
pub(super) struct Bookmark {
    cursor: Option<String>,
    anchor: Option<String>,
    selection: std::collections::HashSet<String>,
    pub(super) path: Option<PathBuf>,
    pub(super) parent: Option<String>,
    range: bool,
}

impl Bookmark {
    pub(super) fn single(oid: String) -> Self {
        Self {
            cursor: Some(oid.clone()),
            anchor: Some(oid.clone()),
            selection: [oid].into(),
            ..Default::default()
        }
    }
}

impl Log {
    // A log opened at a commit starts from its SHA. It is not a checked
    // branch and must not silently remain an endpoint after the first click.
    fn branch_scope(&self) -> Option<&str> {
        self.revision
            .as_deref()
            .filter(|s| s.lines().all(|r| r == "HEAD" || r.starts_with("refs/")))
    }

    fn next_revision(&self, reference: Option<&str>, toggle: bool) -> Option<String> {
        match reference {
            Some(name) if toggle => git_history::toggle_log_ref(self.branch_scope(), name),
            other => other.map(str::to_owned),
        }
    }

    fn ref_selected(&self, reference: Option<&str>) -> bool {
        match reference {
            Some(name) => self
                .revision
                .as_deref()
                .is_some_and(|refs| refs.lines().any(|r| r == name)),
            None => self.revision.is_none(),
        }
    }

    pub(super) fn visible_refs<'a>(
        &'a self,
        commit: &'a Commit,
    ) -> impl Iterator<Item = &'a git_history::CommitRef> {
        use git_history::CommitRefKind::*;
        let scope = self.branch_scope();
        // Keep the original refs for operations such as Undo at HEAD.
        commit.refs.iter().filter(move |r| {
            scope.is_none_or(|refs| {
                let prefix = match r.kind {
                    Head | LocalBranch => "refs/heads/",
                    RemoteBranch => "refs/remotes/",
                    Tag => "refs/tags/",
                };
                refs.lines().any(|name| {
                    (r.kind == Head && name == "HEAD")
                        || name.strip_prefix(prefix) == Some(r.name.as_str())
                })
            })
        })
    }

    pub(super) fn hidden_menu_target(
        &self,
        menu: &window_menu::Popup,
        index: usize,
    ) -> Option<(Point<Pixels>, Option<String>)> {
        let selected = self.selected?;
        if self.selection.len() != 1 || !self.selection.contains(&selected) {
            return None;
        }
        let commit = self.commits.get(selected)?;
        let (position, badge) = menu.hidden_choice(index, &self.target, &commit.oid)?;
        self.visible_refs(commit)
            .any(|r| r == badge)
            .then(|| (position, branches::GraphBranch::reference(badge)))
    }

    fn commit_popup(
        &self,
        position: Point<Pixels>,
        reference: Option<String>,
        mut graph: GraphState,
        view: Option<&DesktopView>,
    ) -> Option<window_menu::Popup> {
        let commit = self.commits.get(self.selected?)?;
        let context = (graph.count == 1).then(|| {
            let branch = view
                .and_then(|v| v.workspace.repo(self.target.id))
                .map(|r| r.branch.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tr!(CHERRY_PICK_DIALOG_CURRENT_REPOSITORY).into());
            let target = reference
                .map(|r| branches::GraphBranch::new(self.target.clone(), commit.oid.clone(), r));
            graph.undo &= branches::GraphBranch::allows_undo(target.as_ref(), &commit.refs);
            window_menu::CommitContext {
                target,
                short: history::short_oid(&commit.oid).to_owned(),
                branch,
                base: view
                    .filter(|_| graph.compare_base)
                    .and_then(|v| v.compare_base.as_ref())
                    .map(|(_, oid)| history::short_oid(oid).to_owned()),
            }
        });
        Some(window_menu::Popup::for_log_commit(
            position,
            Availability {
                has_commit: true,
                graph,
                ..Default::default()
            },
            context,
            view,
        ))
    }

    pub(super) fn bookmark(&self) -> Bookmark {
        Bookmark {
            anchor: self
                .anchor
                .and_then(|i| self.commits.get(i))
                .map(|c| c.oid.clone()),
            cursor: self
                .selected
                .and_then(|i| self.commits.get(i))
                .map(|c| c.oid.clone()),
            selection: self
                .selection
                .iter()
                .map(|&i| self.commits[i].oid.clone())
                .collect(),
            path: self.selected_file.as_ref().map(|f| f.file.path.clone()),
            parent: self.parents.get(self.parent).map(|p| p.parent_oid.clone()),
            range: self.range,
        }
    }

    pub(super) fn restore_selection(&mut self, mark: &Bookmark) -> bool {
        self.selection.clear();
        let mut cursor = None;
        let mut anchor = None;
        for (i, c) in self.commits.iter().enumerate() {
            if mark.selection.contains(&c.oid)
                && self
                    .visible
                    .as_ref()
                    .is_none_or(|v| v.binary_search(&i).is_ok())
            {
                self.selection.insert(i);
                if mark.anchor.as_ref() == Some(&c.oid) {
                    anchor = Some(i);
                }
                if mark.cursor.as_ref() == Some(&c.oid) {
                    cursor = Some(i);
                }
            }
        }
        let complete = self.selection.len() == mark.selection.len();
        if !complete {
            // A partial range could silently change the target of a batch operation.
            self.selection.clear();
            self.selection.extend(cursor);
        }
        self.selected = cursor.or_else(|| self.selection.first().copied());
        self.anchor = anchor.filter(|_| complete).or(self.selected);
        self.range = complete && mark.range;
        complete
    }

    pub(super) fn update_refs(&mut self, snapshot: &githalo::branch_ops::BranchSnapshot) {
        self.tag_groups = snapshot.tag_groups.clone();
        self.refs = branches::build_branch_tree_rows(
            snapshot,
            &branches::TreeBuildOptions {
                query: "",
                group_by_dir: false,
                show_tags: true,
                only_favorites: false,
                favorites: &Default::default(),
                collapsed: &Default::default(),
            },
        );
        self.stash_tree.branch_rows = self.refs.len();
        self.update_stash_rows();
    }

    pub(super) fn oids(&self) -> Vec<String> {
        self.selection
            .iter()
            .map(|&i| self.commits[i].oid.clone())
            .collect()
    }

    fn clipboard_text(&self, item: Item) -> String {
        self.selection
            .iter()
            .map(|&i| {
                let commit = &self.commits[i];
                if item == Item::CopyHash {
                    commit.oid.as_str()
                } else {
                    commit.subject.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn edge_target(&mut self, edge: &LogEdge) -> Option<usize> {
        let visible = self.visible.as_deref();
        let pos = edge.position(visible.map_or(self.commits.len(), |rows| rows.len()))?;
        let source = |i| visible.map_or(i, |rows| rows[i]);
        if edge.extend {
            let anchor = self
                .anchor
                .into_iter()
                .chain(self.selected)
                .find(|i| visible.is_none_or(|rows| rows.binary_search(i).is_ok()))
                .unwrap_or_else(|| source(0));
            self.anchor = Some(anchor);
        }
        Some(source(pos))
    }

    pub(super) fn pick(&mut self, index: usize, toggle: bool, extend: bool) {
        self.range = extend;
        if !toggle {
            self.selection.clear();
        }
        let mut cursor = index;
        if extend {
            let anchor = *self.anchor.get_or_insert(index);
            if let Some(visible) = self.visible.as_ref() {
                self.selection
                    .extend(history::visible_commit_range(visible, anchor, index));
            } else {
                self.selection.extend(anchor.min(index)..=anchor.max(index));
            }
        } else if toggle && self.selection.len() > 1 && self.selection.remove(&index) {
            cursor = *self.selection.first().unwrap();
            self.anchor = Some(cursor);
        } else {
            self.selection.insert(index);
            self.anchor = Some(index);
        }
        self.selected = Some(cursor);
    }
}

impl history::LogHost for Inspector {
    fn log_drop(
        &mut self,
        source: usize,
        destination: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(log) = &self.log else { return };
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let Some(handle) = owner.read(cx).main_window else {
            return;
        };
        let _ = handle.update(cx, |_, w, cx| {
            owner.update(cx, |v, cx| {
                if v.overlay.is_none()
                    && v.active_worktree() == Some(&log.target)
                    && v.can_start_repo_op()
                {
                    w.activate_window();
                    v.open_graph_rewrite(
                        log.commits[source].oid.clone(),
                        log.commits[destination].oid.clone(),
                        source > destination,
                        w,
                        cx,
                    );
                }
            })
        });
    }

    fn auto_page(&mut self, direction: HistoryMove, cx: &mut Context<Self>) {
        if self.log.as_ref().is_some_and(|log| {
            log.visible.is_none()
                && log.paging.is_none()
                && !log.page_failed
                && log.window.can_move(direction)
        }) && !self.graph_state(cx).git_unavailable
        {
            self.page_log(direction, cx);
        }
    }

    fn log_page(&self) -> Option<&Arc<Vec<Commit>>> {
        self.log.as_ref().map(|log| &log.commits)
    }

    fn log_click(
        &mut self,
        source: usize,
        event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.modifiers();
        self.log_graph_focus.focus(window, cx);
        self.select_nodes(
            source,
            modifiers.control || modifiers.platform,
            modifiers.shift,
            cx,
        );
    }

    fn log_menu(
        &mut self,
        source: usize,
        branch: Option<String>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.log_graph_focus.focus(window, cx);
        if !self.log.as_ref().is_some_and(|log| {
            log.selection.contains(&source) && (branch.is_none() || log.selection.len() == 1)
        }) {
            self.select_commit(source, cx);
        }
        self.show_commit_menu(position, branch, cx);
    }

    fn show_hidden_refs(
        &mut self,
        event: &history::OpenHiddenRefs,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(log) = self.log.as_ref() else { return };
        let Some(commit) = event.commit(&log.commits) else {
            return;
        };
        let Some(hidden) = history::HiddenRefs::new(
            &log.target,
            commit,
            log.visible_refs(commit).take(event.end),
            event.skip,
        ) else {
            return;
        };
        self.log_graph_focus.focus(w, cx);
        if log.selection.len() != 1 || !log.selection.contains(&event.source) {
            self.select_commit(event.source, cx);
        }
        self.menu = Some(window_menu::Popup::for_hidden_refs(event.position, hidden));
        cx.notify();
    }
}

impl Inspector {
    #[cfg(all(test, windows))]
    pub(super) fn test_graph_step(
        &mut self,
        phase: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(log) = self.log.as_ref().filter(|l| l.path.is_none()) else {
            return false;
        };
        if !self.query.read(cx).text().is_empty() || log.commits.is_empty() || self.patch.is_none()
        {
            return false;
        }
        let key = match phase {
            49 => {
                assert_eq!(log.commits.len(), 3);
                assert!(log.refs.iter().any(|r| matches!(r,BranchTreeRow::RemoteBranch{ref_str,..} if ref_str=="refs/remotes/sample/topic")));
                self.select_nodes(1, true, false, cx);
                return true;
            }
            50 => {
                assert_eq!(log.selection.len(), 2);
                assert_eq!(self.labels.0, log.commits[1].oid);
                assert_eq!(self.labels.1, log.commits[0].oid);
                assert_eq!(log.files().len(), 1);
                assert!(!self.file_state(cx).unwrap().writable);
                w.activate_window();
                self.log_graph_focus.focus(w, cx);
                "menu"
            }
            51 => {
                assert!(self.menu.is_some());
                "escape"
            }
            52 => {
                assert!(self.menu.is_none());
                self.set_ref(Some("refs/heads/test"), false, cx);
                self.set_ref(Some("refs/remotes/sample/topic"), true, cx);
                return true;
            }
            53 => {
                assert_eq!(log.commits.len(), 2);
                assert!(log.commits.iter().any(|c| c.subject == "remote topic"));
                assert_eq!(log.selection.len(), 1);
                self.select_commit(0, cx);
                return true;
            }
            54 => "down",
            55 => {
                assert_eq!(log.selected, Some(1));
                "f5"
            }
            56 => {
                assert_eq!(log.commits.len(), 2);
                assert_eq!(
                    log.revision.as_deref(),
                    Some("refs/heads/test\nrefs/remotes/sample/topic")
                );
                assert_eq!(log.selected, Some(1));
                assert_eq!(self.find.read(cx).text(), "BASE");
                "shift-up"
            }
            57 => {
                assert!(log.range);
                assert_eq!(log.selection.len(), 2);
                "f5"
            }
            58 => {
                assert!(log.range);
                assert_eq!(log.selection.len(), 2);
                assert_eq!(log.selected, Some(0));
                assert_eq!(log.selected_file.as_ref().unwrap().oids.len(), 2);
                return true;
            }
            _ => return false,
        };
        w.defer(cx, move |w, cx| {
            assert!(
                w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx),
                "{key}"
            )
        });
        true
    }

    pub(super) fn step_commit(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_ref() else { return };
        let current = if log.visible.is_some() {
            log.filtered_position()
        } else {
            log.selected
        };
        let count = log.visible.as_ref().map_or(log.commits.len(), Vec::len);
        if let Some(next) = history::next_log_commit(current, count, delta, false)
            && Some(next) != current
        {
            self.select_nodes(
                log.visible.as_ref().map_or(next, |v| v[next]),
                false,
                extend,
                cx,
            );
        }
    }

    fn set_ref(&mut self, reference: Option<&str>, toggle: bool, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        if log.path.is_some() {
            return;
        }
        let revision = log.next_revision(reference, toggle);
        if log.stash_tree.focus.take().is_some() || log.revision != revision {
            log.stash_tree.jump = None;
            log.revision = revision;
            log.limit = 1000;
            let refresh_refs = log.refs.is_empty();
            self.load_log(refresh_refs, cx);
        }
    }

    pub(super) fn move_log_ref(
        &mut self,
        key: &crate::ui::list_keys::Move,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::list_keys::{self, Move};
        let Some(log) = self.log.as_ref() else { return };
        let name = |i: usize| match &log.refs[i] {
            BranchTreeRow::Folder { .. }
            | BranchTreeRow::Section { .. }
            | BranchTreeRow::Stash { .. } => None,
            BranchTreeRow::Head { .. } => Some(Some("HEAD")),
            BranchTreeRow::AllBranches { .. } => Some(None),
            BranchTreeRow::LocalBranch { ref_str, .. }
            | BranchTreeRow::RemoteBranch { ref_str, .. }
            | BranchTreeRow::Tag { ref_str, .. } => Some(Some(ref_str.as_str())),
        };
        let count = log.refs.len();
        let selectable = |i| name(i).is_some() || i >= log.stash_tree.branch_rows;
        let current = self
            .log_ref_cursor
            .filter(|&i| i < count && selectable(i))
            .or_else(|| (0..count).find(|&i| name(i).is_some_and(|r| log.ref_selected(r))));
        let Some(i) = key.selectable(
            current,
            count,
            list_keys::page(&self.log_refs_scroll),
            selectable,
        ) else {
            return;
        };
        self.log_ref_cursor = Some(i);
        self.log_refs_scroll
            .scroll_to_item(i, gpui::ScrollStrategy::Nearest);
        if matches!(key, Move::Open | Move::Toggle) {
            match &log.refs[i] {
                BranchTreeRow::Stash { entry, .. } => {
                    self.activate_stash(entry.clone(), *key == Move::Toggle, cx)
                }
                BranchTreeRow::Section { .. } => self.toggle_stash_section(i, cx),
                _ => {
                    let reference = name(i).flatten().map(str::to_owned);
                    self.set_ref(reference.as_deref(), *key == Move::Toggle, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn ref_panel(&self, log: &Log, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .overflow_hidden()
            .child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_color(rgb(theme().muted))
                    .child(elide(tr!(BRANCH_MENU_BRANCHES_TAGS))),
            )
            .child(
                uniform_list(
                    "log-refs",
                    log.refs.len(),
                    cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
                        let log = v.log.as_ref().unwrap();
                        range
                            .map(|i| {
                                let row = div()
                                    .flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .h(px(26.))
                                    .gap(px(4.))
                                    .px(px(8.));
                                let (label, name) = match &log.refs[i] {
                                    BranchTreeRow::Stash { entry, .. } => {
                                        return v.stash_row(row, log, i, entry, cx);
                                    }
                                    BranchTreeRow::Section {
                                        key,
                                        title,
                                        count,
                                        expanded,
                                        ..
                                    } if key == branches::STASH_SECTION => {
                                        return row
                                            .id("log-stashes")
                                            .role(Role::Button)
                                            .aria_expanded(*expanded)
                                            .selectable_button_feedback(false)
                                            .when(v.log_ref_cursor == Some(i), |s| {
                                                s.border_1().border_color(rgb(theme().brand))
                                            })
                                            .child(icon(
                                                if *expanded {
                                                    Icon::ChevronDown
                                                } else {
                                                    Icon::ChevronRight
                                                },
                                                theme().muted,
                                            ))
                                            .child(elide(format!("{title} ({count})")))
                                            .on_click(cx.listener(move |v, _, _, cx| {
                                                v.toggle_stash_section(i, cx)
                                            }))
                                            .into_any_element();
                                    }
                                    BranchTreeRow::Head { branch_label, .. } => {
                                        (format!("HEAD · {branch_label}"), Some("HEAD"))
                                    }
                                    BranchTreeRow::AllBranches { .. } => {
                                        (tr!(BRANCH_MENU_ALL_BRANCHES).to_owned(), None)
                                    }
                                    BranchTreeRow::Section { title, count, .. } => {
                                        return row
                                            .text_color(rgb(theme().muted))
                                            .child(elide(format!("{title} ({count})")))
                                            .into_any_element();
                                    }
                                    BranchTreeRow::Folder { label, .. } => {
                                        return row
                                            .text_color(rgb(theme().muted))
                                            .child(elide(label.clone()))
                                            .into_any_element();
                                    }
                                    BranchTreeRow::LocalBranch {
                                        full_name, ref_str, ..
                                    }
                                    | BranchTreeRow::RemoteBranch {
                                        full_name, ref_str, ..
                                    }
                                    | BranchTreeRow::Tag {
                                        full_name, ref_str, ..
                                    } => (full_name.clone(), Some(ref_str.as_str())),
                                };
                                let selected = log.ref_selected(name);
                                let focused = v.log_ref_cursor == Some(i);
                                let name = name.map(str::to_owned);
                                row.id(("log-ref", i))
                                    .role(Role::ListItem)
                                    .aria_selected(selected)
                                    .when(selected, |s| s.bg(rgb(theme().active)))
                                    .selectable_button_feedback(selected)
                                    .when(focused, |s| {
                                        s.border_1().border_color(rgb(theme().brand))
                                    })
                                    .when_some(name.clone(), |row, r| {
                                        row.child(
                                            div()
                                                .id(("log-ref-toggle", i))
                                                .py(px(4.))
                                                .child(admin::checkbox_mark(selected))
                                                .on_click(cx.listener(move |v, _, _, cx| {
                                                    cx.stop_propagation();
                                                    v.log_ref_cursor = Some(i);
                                                    v.set_ref(Some(&r), true, cx);
                                                })),
                                        )
                                    })
                                    .child(elide(label).flex_1())
                                    .on_click(cx.listener(move |v, e: &gpui::ClickEvent, _, cx| {
                                        v.log_ref_cursor = Some(i);
                                        let m = e.modifiers();
                                        v.set_ref(name.as_deref(), m.control || m.platform, cx);
                                    }))
                                    .into_any_element()
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scrollbar(&self.log_refs_scroll)
                .tab_index(0)
                .key_context("RowList RowOpen RowCheck")
                .on_action(cx.listener(Self::move_log_ref))
                .flex_1()
                .min_h_0(),
            )
    }

    pub(super) fn selection_summary(&self, log: &Log) -> Div {
        let count = log.selection.len();
        let mut summary = div()
            .px(px(8.))
            .py(px(4.))
            .child(tr_format!(LogCommitsSelected, count));
        if count == 2 {
            for &i in log.selection.iter().rev() {
                let c = &log.commits[i];
                summary = summary.child(
                    elide(format!("{} · {}", history::short_oid(&c.oid), c.subject))
                        .text_color(rgb(theme().muted)),
                );
            }
        }
        summary
    }

    pub(super) fn working_count(&self, cx: &App) -> Option<usize> {
        let log = self.log.as_ref()?;
        let owner = self.owner.upgrade()?;
        let view = owner.read(cx);
        (log.path.is_none()
            && view.active_worktree() == Some(&log.target)
            && view.overlay.is_none())
        .then(|| view.sidebar_badge_counts().commit_files)
    }

    pub(super) fn graph_state(&self, cx: &App) -> GraphState {
        let Some(log) = &self.log else {
            return GraphState::default();
        };
        let mut state = GraphState {
            count: log.selection.len(),
            ..Default::default()
        };
        if let Some(owner) = self.owner.upgrade() {
            let view = owner.read(cx);
            state.git_unavailable = !view.git_ready_for(&log.target.root);
            if view.overlay.is_none() && view.active_worktree() == Some(&log.target) {
                state.active = true;
                let branch_commits = log.selection.iter().all(|&index| {
                    log.commits
                        .get(index)
                        .is_some_and(|c| c.allows_commit_commands(view.allow_stash_commands))
                });
                state.write = branch_commits && view.daily_can_write();
                state.pick = branch_commits && view.can_start_cherry_pick();
                state.compare_base = state.count == 1
                    && view.compare_base.as_ref().is_some_and(|(id, oid)| {
                        *id == log.target.id
                            && self.selected_commit().is_some_and(|c| &c.oid != oid)
                    });
                state.undo = state.count == 1
                    && self.selected_commit().is_some_and(|c| {
                        !c.parents.is_empty()
                            && c.refs
                                .iter()
                                .any(|r| r.kind == git_history::CommitRefKind::Head)
                    });
                state.edit_author = self
                    .selected_commit()
                    .is_some_and(|c| c.stash.is_none() && c.parents.len() <= 1);
                state.batch_merge = state.count > 1
                    && log
                        .selection
                        .iter()
                        .any(|&i| log.commits[i].parents.len() > 1);
            }
        }
        state
    }

    pub(super) fn show_commit_menu(
        &mut self,
        position: Point<Pixels>,
        reference: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(log) = self.log.as_ref() else { return };
        let owner = self.owner.upgrade();
        let view = owner.as_ref().map(|o| o.read(cx));
        let Some(menu) = log.commit_popup(position, reference, self.graph_state(cx), view) else {
            return;
        };
        self.menu = Some(menu);
        cx.notify();
    }

    pub(super) fn run_graph_action(
        &self,
        item: Item,
        branch: Option<&branches::GraphBranch>,
        cx: &mut Context<Self>,
    ) {
        let Some(log) = &self.log else { return };
        let state = Availability {
            has_commit: self.selected_commit().is_some(),
            graph: self.graph_state(cx),
            ..Default::default()
        };
        if !item.enabled(state) {
            return;
        }
        if matches!(item, Item::CopyMessage | Item::CopyHash) {
            let text = log.clipboard_text(item);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            return;
        }
        if item == Item::LogAt {
            let Some(commit) = self.selected_commit() else {
                return;
            };
            let next = Log::new(log.target.clone(), None);
            let _ = self.owner.update(cx, |v, cx| {
                v.open_log_window(next, Some(commit.oid.clone()), 0, cx)
            });
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        if item == Item::LogSelectBase {
            if let Some(commit) = self.selected_commit() {
                owner.update(cx, |v, _| {
                    v.compare_base = Some((log.target.id, commit.oid.clone()))
                });
            }
            return;
        }
        let Some(handle) = owner.read(cx).main_window else {
            return;
        };
        let _ = handle.update(cx, |_, w, cx| {
            owner.update(cx, |v, cx| {
                if v.overlay.is_some() || v.active_worktree() != Some(&log.target) {
                    return;
                }
                if !matches!(item, Item::LogRef(commands::Command::CopyBranch, _)) {
                    w.activate_window();
                }
                if item == Item::LogWorking {
                    v.show_repo_view(Panel::Commit, cx);
                    return;
                }
                let Some(commit) = self.selected_commit() else {
                    return;
                };
                let oid = commit.oid.clone();
                match item {
                    Item::LogRef(action, _) => {
                        if let Some(target) = branch.filter(|b| b.oid == oid) {
                            target.run(action, v, w, cx);
                        }
                    }
                    Item::LogPick => v.open_batch_cherry_pick_dialog(log.oids(), w, cx),
                    Item::LogRevert => v.open_batch_revert_dialog(log.oids(), w, cx),
                    Item::LogCompare => {
                        let oids = log.oids();
                        v.open_compare_revisions_dialog(oids[1].clone(), oids[0].clone(), w, cx);
                    }
                    Item::LogCompareBase => {
                        if let Some((id, base)) = &v.compare_base
                            && *id == log.target.id
                            && *base != oid
                        {
                            v.open_compare_revisions_dialog(base.clone(), oid, w, cx);
                        }
                    }
                    Item::LogReset => v.open_reset_dialog(oid, w, cx),
                    Item::LogReuseMessage => v.reuse_graph_message(commit.clone(), w, cx),
                    Item::LogComments => v.open_commit_comments(oid, w, cx),
                    Item::LogAuthor => v.open_author(oid, w, cx),
                    Item::LogRebase => v.open_interactive_rebase_dialog(oid, w, cx),
                    Item::LogBranch => {
                        v.open_create_branch_at_dialog(oid, commit.subject.clone(), w, cx)
                    }
                    Item::LogTag => v.open_create_tag_dialog(oid, w, cx),
                    Item::LogUndo => match branch {
                        Some(target) if target.oid == oid => {
                            target.run(commands::Command::UndoLastCommit, v, w, cx)
                        }
                        Some(_) => {}
                        None => v.open_undo_commit_dialog(Some(oid), w, cx),
                    },
                    Item::LogPush => v.prepare_push_up_to(oid, commit.subject.clone(), w, cx),
                    _ => {}
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(ids: &[&str]) -> Log {
        let target = WorktreeTarget {
            id: githalo::worktree::WorktreeId::new(1).unwrap(),
            root: PathBuf::new(),
            path_revision: 0,
        };
        let mut log = Log::new(target, None);
        log.commits = Arc::new(
            ids.iter()
                .map(|id| Commit {
                    oid: id.to_string(),
                    parents: Vec::new(),
                    author: String::new(),
                    author_email: String::new(),
                    gravatar: None,
                    subject: String::new(),
                    date: String::new(),
                    timestamp: None,
                    refs: Vec::new(),
                    is_unpushed: false,
                    stash: None,
                })
                .collect(),
        );
        log
    }

    #[test]
    fn graph_edges_preserve_visible_anchor_and_exclude_filtered_commits() {
        let mut log = fixture(&["a", "b", "c", "d", "e", "f"]);
        log.visible = Some(vec![1, 3, 5]);
        log.pick(3, false, false);
        for (end, expected) in [(true, [3, 5]), (false, [1, 3])] {
            let edge = LogEdge { end, extend: true };
            let target = log.edge_target(&edge).unwrap();
            log.pick(target, false, true);
            assert_eq!(log.selection, expected.into());
            assert_eq!(log.anchor, Some(3));
        }
        log.visible = Some(vec![]);
        assert_eq!(
            log.edge_target(&LogEdge {
                end: true,
                extend: true
            }),
            None
        );
    }

    #[test]
    fn branch_checkboxes_replace_a_commit_endpoint_and_toggle_only_named_refs() {
        let mut log = fixture(&[]);
        log.revision = Some("a".repeat(40));
        let local = "refs/heads/main";
        let remote = "refs/remotes/origin/main";
        log.revision = log.next_revision(Some(remote), true);
        assert_eq!(log.revision.as_deref(), Some(remote));
        log.revision = log.next_revision(Some(local), true);
        assert_eq!(
            log.revision.as_deref(),
            Some("refs/heads/main\nrefs/remotes/origin/main")
        );
        assert_eq!(
            log.next_revision(Some(local), true).as_deref(),
            Some(remote)
        );
        assert_eq!(
            log.next_revision(Some(local), false).as_deref(),
            Some(local)
        );
        assert_eq!(log.next_revision(None, false), None);
    }

    #[test]
    fn detached_log_reuses_stashes_only_on_pages_with_their_base() {
        use branches::test_git as git;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "--initial-branch=main"]);
        git(root, &["config", "user.name", "UI Test"]);
        git(root, &["config", "user.email", "ui@example.test"]);
        git(root, &["commit", "--allow-empty", "-m", "parent"]);
        git(root, &["commit", "--allow-empty", "-m", "tip"]);
        std::fs::write(root.join("note"), "new").unwrap();
        git(root, &["stash", "push", "-u", "-m", "snapshot"]);
        let mut log = fixture(&[]);
        log.target.root = root.canonicalize().unwrap();
        log.stashes = Arc::new(StashGraph::read(&read_stashes(&log.target).unwrap()).unwrap());
        let commits = git_history::recent(root).unwrap();
        log.set_page(Default::default(), commits[1..].to_vec());
        assert!(Arc::ptr_eq(&log.branch_page, &log.commits));
        log.set_page(Default::default(), commits);
        assert_eq!(log.branch_page.len(), 2);
        assert_eq!(log.commits.len(), 5);
        assert!(log.commits[..3].iter().all(|c| c.stash.is_some()));
        assert!(
            log.commits[..3]
                .iter()
                .all(|c| !c.allows_commit_commands(false))
        );
        assert!(log.commits.iter().all(|c| c.allows_commit_commands(true)));
        assert!(log.commits[3].allows_commit_commands(false));
        assert_eq!(log.commits[3].subject, "tip");
    }

    fn shared_tip() -> Log {
        use git_history::CommitRefKind::*;
        let mut log = fixture(&["tip"]);
        Arc::make_mut(&mut log.commits)[0].refs = [
            (Head, "develop"),
            (LocalBranch, "main"),
            (RemoteBranch, "origin/main"),
            (Tag, "main"),
        ]
        .into_iter()
        .map(|(kind, name)| git_history::CommitRef {
            kind,
            name: name.into(),
        })
        .collect();
        log
    }

    #[test]
    fn overflow_in_both_windows_rejects_deleted_or_moved_branches_before_refresh() {
        use crate::ui::overlay::MenuKind;
        use branches::test_git as git;
        use commands::Command::{BranchLog, UndoLastCommit};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "--initial-branch=main"]);
        git(root, &["config", "user.name", "UI Test"]);
        git(root, &["config", "user.email", "ui@example.test"]);
        git(root, &["commit", "--allow-empty", "-m", "parent"]);
        git(root, &["commit", "--allow-empty", "-m", "tip"]);
        let local = "refs/heads/origin/topic";
        let remote = "refs/remotes/origin/topic";
        for reference in [local, remote] {
            git(root, &["update-ref", reference, "HEAD"]);
        }
        let mut log = fixture(&[]);
        log.target.root = root.canonicalize().unwrap();
        log.commits = Arc::new(git_history::recent(root).unwrap());
        log.pick(0, false, false);
        let commit = &log.commits[0];
        assert_eq!(commit.refs[0].name, "main");
        let hidden =
            history::HiddenRefs::new(&log.target, commit, log.visible_refs(commit), 1).unwrap();
        let overflow = window_menu::Popup::for_hidden_refs(Default::default(), hidden.clone());
        let graph = GraphState {
            active: true,
            count: 1,
            ..Default::default()
        };
        let visible = branches::GraphBranch::new(
            log.target.clone(),
            commit.oid.clone(),
            "refs/heads/main".into(),
        );
        assert!(visible.clone().verified(UndoLastCommit).is_some());

        for (index, reference) in [local, remote].into_iter().enumerate() {
            let Some(MenuKind::GraphBranch(main)) = hidden.menu(index) else {
                panic!("expected a branch menu");
            };
            let (position, choice) = log.hidden_menu_target(&overflow, index).unwrap();
            let detached = log.commit_popup(position, choice, graph, None).unwrap();
            detached.assert_branch_actions(&log.target, &commit.oid, reference, false);
            assert_eq!(
                main,
                *detached.branch_for(Item::LogRef(BranchLog, false)).unwrap()
            );
            assert!(main.clone().verified(BranchLog).is_some());

            // Leave both windows and the other identically named branch untouched.
            for change in [
                ["update-ref", reference, "HEAD^"],
                ["update-ref", "-d", reference],
            ] {
                git(root, &change);
                for &command in main.commands() {
                    let other = detached.branch_for(Item::LogRef(command, false)).unwrap();
                    for target in [&main, other] {
                        assert!(
                            target.clone().verified(command).is_none(),
                            "{reference} {command:?}"
                        );
                    }
                }
                assert!(visible.clone().verified(BranchLog).is_some());
                git(root, &["update-ref", reference, "HEAD"]);
            }
            // Neither a child ref nor a symbolic alias at the same OID is the original branch.
            let child = format!("{reference}/child");
            git(root, &["update-ref", "-d", reference]);
            git(root, &["update-ref", &child, "HEAD"]);
            assert!(main.clone().verified(BranchLog).is_none());
            git(root, &["update-ref", "-d", &child]);
            git(root, &["symbolic-ref", reference, "refs/heads/main"]);
            assert!(main.verified(BranchLog).is_none());
            git(root, &["update-ref", "--no-deref", reference, "HEAD"]);
        }
        git(root, &["switch", "origin/topic"]);
        assert!(visible.clone().verified(BranchLog).is_some());
        assert!(visible.verified(UndoLastCommit).is_none());
    }

    #[test]
    fn overflow_actions_keep_the_chosen_ref_when_labels_on_the_same_commit_reorder() {
        let mut log = shared_tip();
        log.pick(0, false, false);
        let commit = &mut Arc::make_mut(&mut log.commits)[0];
        commit.parents.push("parent".into());
        commit.refs.insert(
            2,
            git_history::CommitRef {
                kind: git_history::CommitRefKind::LocalBranch,
                name: "origin/main".into(),
            },
        );
        let commit = &log.commits[0];
        let hidden =
            history::HiddenRefs::new(&log.target, commit, log.visible_refs(commit), 1).unwrap();
        let overflow = window_menu::Popup::for_hidden_refs(Default::default(), hidden);
        let graph = GraphState {
            count: 1,
            active: true,
            undo: true,
            pick: true,
            write: true,
            ..Default::default()
        };
        // HEAD stays visible. The same label occurs in two different namespaces.
        Arc::make_mut(&mut log.commits)[0].refs[1..].reverse();
        for (index, reference) in [
            "refs/heads/main",
            "refs/heads/origin/main",
            "refs/remotes/origin/main",
        ]
        .into_iter()
        .enumerate()
        {
            let (position, choice) = log.hidden_menu_target(&overflow, index).unwrap();
            let menu = log.commit_popup(position, choice, graph, None).unwrap();
            menu.assert_branch_actions(&log.target, "tip", reference, false);
        }
        let head = log
            .commit_popup(
                Default::default(),
                Some("refs/heads/develop".into()),
                graph,
                None,
            )
            .unwrap();
        head.assert_branch_actions(&log.target, "tip", "refs/heads/develop", true);
        log.revision = Some("refs/heads/develop\nrefs/heads/origin/main".into());
        assert!(log.hidden_menu_target(&overflow, 2).is_none());
        assert!(log.hidden_menu_target(&overflow, 1).is_some());
    }

    #[test]
    fn overflow_skips_visible_badges_after_filtering_and_keeps_the_clicked_target() {
        let mut log = shared_tip();
        log.revision = Some("refs/heads/main\nrefs/remotes/origin/main\nrefs/tags/main".into());
        let commit = &log.commits[0];
        let hidden =
            history::HiddenRefs::new(&log.target, commit, log.visible_refs(commit), 1).unwrap();
        assert_eq!(hidden.len(), 2);
        let position = gpui::point(px(150.), px(35.));
        let popup = window_menu::Popup::for_hidden_refs(position, hidden);
        let (anchor, remote) = popup.hidden_choice(0, &log.target, &commit.oid).unwrap();
        assert_eq!(anchor, position);
        assert_eq!(
            branches::GraphBranch::reference(remote).as_deref(),
            Some("refs/remotes/origin/main")
        );
        let (_, tag) = popup.hidden_choice(1, &log.target, &commit.oid).unwrap();
        assert_eq!(tag.kind, git_history::CommitRefKind::Tag);
        assert!(popup.hidden_choice(2, &log.target, &commit.oid).is_none());
        assert!(popup.hidden_choice(0, &log.target, "another").is_none());
        let mut moved = log.target.clone();
        moved.path_revision += 1;
        assert!(popup.hidden_choice(0, &moved, &commit.oid).is_none());
    }

    #[test]
    fn unchecking_last_branch_selects_all_branches_and_restores_every_label() {
        let mut log = shared_tip();
        let main = Some("refs/heads/main");
        log.revision = log.next_revision(main, true);
        assert!(log.ref_selected(main));
        assert!(!log.ref_selected(None));
        assert_eq!(log.visible_refs(&log.commits[0]).count(), 1);

        log.revision = log.next_revision(main, true);
        assert!(log.ref_selected(None));
        assert!(!log.ref_selected(main));
        assert!(!log.ref_selected(Some("HEAD")));
        let tip = &log.commits[0];
        assert!(log.visible_refs(tip).eq(&tip.refs));
    }

    #[test]
    fn shared_tip_shows_only_checked_branch_and_tag_labels() {
        use git_history::CommitRefKind::*;
        let mut log = shared_tip();
        let kinds = |l: &Log| {
            l.visible_refs(&l.commits[0])
                .map(|r| r.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(&log), [Head, LocalBranch, RemoteBranch, Tag]);
        log.revision = Some("refs/heads/main".into());
        assert_eq!(kinds(&log), [LocalBranch]);
        log.revision = Some("refs/remotes/origin/main\nrefs/tags/main".into());
        assert_eq!(kinds(&log), [RemoteBranch, Tag]);
        for head in ["HEAD", "refs/heads/develop"] {
            log.revision = Some(head.into());
            assert_eq!(kinds(&log), [Head]);
        }
        log.revision = Some("refs/heads/another".into());
        assert!(kinds(&log).is_empty());
        assert_eq!(log.commits[0].refs.len(), 4);
    }

    #[test]
    fn unchecking_a_branch_removes_only_its_label_from_a_shared_commit() {
        let mut log = fixture(&["shared"]);
        Arc::make_mut(&mut log.commits)[0].refs = ["main", "topic", "topic-fix"]
            .into_iter()
            .map(|name| git_history::CommitRef {
                kind: git_history::CommitRefKind::LocalBranch,
                name: name.into(),
            })
            .collect();
        let toggle = |log: &mut Log, name: &str| {
            log.revision = log.next_revision(Some(name), true);
        };
        let labels = |log: &Log| {
            log.visible_refs(&log.commits[0])
                .map(|r| r.name.clone())
                .collect::<Vec<_>>()
        };
        toggle(&mut log, "refs/heads/main");
        toggle(&mut log, "refs/heads/topic");
        toggle(&mut log, "refs/heads/topic-fix");
        assert_eq!(labels(&log), ["main", "topic", "topic-fix"]);
        toggle(&mut log, "refs/heads/topic");
        assert_eq!(labels(&log), ["main", "topic-fix"]);
        toggle(&mut log, "refs/heads/topic-fix");
        assert_eq!(labels(&log), ["main"]);
        toggle(&mut log, "refs/heads/topic");
        assert_eq!(labels(&log), ["main", "topic"]);
    }

    #[test]
    fn copy_hash_keeps_full_ids_in_graph_order() {
        let tip = "a".repeat(40);
        let parent = "b".repeat(40);
        let mut log = fixture(&[&tip, &parent]);
        log.pick(1, false, false);
        assert_eq!(log.clipboard_text(Item::CopyHash), parent);
        log.pick(0, true, false);
        assert_eq!(
            log.clipboard_text(Item::CopyHash),
            format!("{tip}\n{parent}")
        );
    }

    #[test]
    fn pair_uses_graph_order_and_shift_skips_filtered_rows() {
        let mut log = fixture(&["a", "b", "c", "d"]);
        log.pick(3, false, false);
        log.pick(0, true, false);
        assert_eq!(log.oids(), ["a", "d"]);
        assert!(!log.range);
        log.visible = Some(vec![0, 2, 3]);
        log.pick(3, false, true);
        assert_eq!(log.oids(), ["a", "c", "d"]);
        assert!(log.range);
        log.pick(2, true, false);
        assert_eq!(log.oids(), ["a", "d"]);
        assert!(!log.range);
    }

    #[test]
    fn refresh_tracks_oids_and_drops_incomplete_batch() {
        let mut log = fixture(&["a", "b", "c"]);
        log.pick(0, false, false);
        log.pick(2, false, true);
        let mark = log.bookmark();
        let mut refreshed = fixture(&["new", "a", "b", "c"]);
        assert!(refreshed.restore_selection(&mark));
        assert_eq!((refreshed.selected, refreshed.anchor), (Some(3), Some(1)));
        assert_eq!(refreshed.oids(), ["a", "b", "c"]);
        let mut partial = fixture(&["a", "c"]);
        assert!(!partial.restore_selection(&mark));
        assert_eq!(partial.oids(), ["c"]);
        assert!(!partial.range);
    }
}
