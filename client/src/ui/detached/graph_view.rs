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

impl Log {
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
    }

    pub(super) fn oids(&self) -> Vec<String> {
        self.selection
            .iter()
            .map(|&i| self.commits[i].oid.clone())
            .collect()
    }

    pub(super) fn pick(&mut self, index: usize, toggle: bool, extend: bool) {
        self.range = extend;
        if !toggle {
            self.selection.clear();
        }
        let mut cursor = index;
        if extend {
            let anchor = *self.anchor.get_or_insert(index);
            let range = anchor.min(index)..=anchor.max(index);
            if let Some(visible) = self.visible.as_ref() {
                self.selection
                    .extend(visible.iter().copied().filter(|i| range.contains(i)));
            } else {
                self.selection.extend(range);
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
                "shift-f10"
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

    pub(super) fn step_commit(&mut self, forward: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_ref() else { return };
        let Some(i) = log.filtered_position().or(log.selected) else {
            return;
        };
        let next = if forward { i + 1 } else { i.saturating_sub(1) };
        if next != i && next < log.visible.as_ref().map_or(log.commits.len(), Vec::len) {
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
        let revision = match reference {
            Some(name) if toggle => git_history::toggle_log_ref(log.revision.as_deref(), name),
            other => other.map(str::to_owned),
        };
        if log.revision != revision {
            log.revision = revision;
            log.limit = 1000;
            let refresh_refs = log.refs.is_empty();
            self.load_log(refresh_refs, cx);
        }
    }

    pub(super) fn ref_panel(&self, log: &Log, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .w(gpui::relative(0.20))
            .min_w_0()
            .border_r_1()
            .border_color(rgb(theme().border))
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
                                    .items_center()
                                    .h(px(26.))
                                    .gap(px(4.))
                                    .px(px(8.));
                                let (label, name) = match &log.refs[i] {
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
                                let selected = match name {
                                    Some(r) => log
                                        .revision
                                        .as_ref()
                                        .is_some_and(|s| s.lines().any(|line| line == r)),
                                    None => log.revision.is_none(),
                                };
                                let name = name.map(str::to_owned);
                                row.id(("log-ref", i))
                                    .role(Role::ListItem)
                                    .aria_selected(selected)
                                    .when(selected, |s| s.bg(rgb(theme().active)))
                                    .selectable_button_feedback(selected)
                                    .when_some(name.clone(), |row, r| {
                                        row.child(
                                            div()
                                                .id(("log-ref-toggle", i))
                                                .py(px(4.))
                                                .child(admin::checkbox_mark(selected))
                                                .on_click(cx.listener(move |v, _, w, cx| {
                                                    cx.stop_propagation();
                                                    v.log_graph_focus.focus(w, cx);
                                                    v.set_ref(Some(&r), true, cx);
                                                })),
                                        )
                                    })
                                    .child(elide(label))
                                    .on_click(cx.listener(move |v, e: &gpui::ClickEvent, w, cx| {
                                        v.log_graph_focus.focus(w, cx);
                                        let m = e.modifiers();
                                        v.set_ref(name.as_deref(), m.control || m.platform, cx);
                                    }))
                                    .into_any_element()
                            })
                            .collect::<Vec<_>>()
                    }),
                )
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
            if view.overlay.is_none() && view.active_worktree() == Some(&log.target) {
                state.active = true;
                state.write = view.daily_can_write();
                state.pick = view.can_start_cherry_pick();
                state.undo = state.count == 1
                    && self.selected_commit().is_some_and(|c| {
                        !c.parents.is_empty()
                            && c.refs
                                .iter()
                                .any(|r| r.kind == git_history::CommitRefKind::Head)
                    });
                state.batch_merge = state.count > 1
                    && log
                        .selection
                        .iter()
                        .any(|&i| log.commits[i].parents.len() > 1);
            }
        }
        state
    }

    pub(super) fn show_commit_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.selected_commit().is_none() {
            return;
        }
        self.popup = None;
        self.menu = Some(window_menu::Popup::for_log_commit(
            position,
            Availability {
                has_commit: true,
                graph: self.graph_state(cx),
                ..Default::default()
            },
        ));
        cx.notify();
    }

    pub(super) fn run_commit_action(&self, item: Item, cx: &mut Context<Self>) {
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
            let text = log
                .selection
                .iter()
                .map(|&i| {
                    let c = &log.commits[i];
                    if item == Item::CopyHash {
                        c.oid.as_str()
                    } else {
                        c.subject.as_str()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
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
        let Some(handle) = owner.read(cx).main_window else {
            return;
        };
        let _ = handle.update(cx, |_, w, cx| {
            owner.update(cx, |v, cx| {
                if v.overlay.is_some() || v.active_worktree() != Some(&log.target) {
                    return;
                }
                w.activate_window();
                if item == Item::LogWorking {
                    v.show_repo_view(Panel::Commit, cx);
                    return;
                }
                let Some(commit) = self.selected_commit() else {
                    return;
                };
                let oid = commit.oid.clone();
                match item {
                    Item::LogPick => v.open_batch_cherry_pick_dialog(log.oids(), w, cx),
                    Item::LogRevert => v.open_batch_revert_dialog(log.oids(), w, cx),
                    Item::LogCompare => {
                        let oids = log.oids();
                        v.open_compare_revisions_dialog(oids[1].clone(), oids[0].clone(), w, cx);
                    }
                    Item::LogReset => v.open_reset_dialog(oid, w, cx),
                    Item::LogRebase => v.open_interactive_rebase_dialog(oid, w, cx),
                    Item::LogBranch => {
                        v.open_create_branch_at_dialog(oid, commit.subject.clone(), w, cx)
                    }
                    Item::LogTag => v.open_create_tag_dialog(oid, w, cx),
                    Item::LogUndo => v.open_undo_commit_dialog(Some(oid), w, cx),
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
                    gravatar: None,
                    subject: String::new(),
                    date: String::new(),
                    timestamp: None,
                    refs: Vec::new(),
                    is_unpushed: false,
                })
                .collect(),
        );
        log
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
