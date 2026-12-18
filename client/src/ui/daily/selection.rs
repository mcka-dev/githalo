use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Gesture {
    Single,
    Toggle,
    Range,
    AddRange,
    All,
}

impl Gesture {
    pub(super) fn click(shift: bool, toggle: bool) -> Self {
        match (shift, toggle) {
            (false, false) => Self::Single,
            (false, true) => Self::Toggle,
            (true, false) => Self::Range,
            (true, true) => Self::AddRange,
        }
    }
}

fn file(rows: &[CommitTreeRow], index: usize) -> Option<&MergedChange> {
    match rows.get(index)? {
        CommitTreeRow::File { entry, .. } => Some(entry),
        _ => None,
    }
}

// Indices are in display order. Check marks can change without changing this order.
pub(in crate::ui) struct WorkingSelection {
    snapshot: Weak<ChangesSnapshot>,
    rows: Rc<Vec<CommitTreeRow>>,
    indices: Vec<usize>,
    anchor: usize,
    lead: usize,
    split: bool,
    grouped: bool,
    collapsed: u64,
    pub(in crate::ui) clean: bool,
    pub(in crate::ui) untracked: bool,
    pub(in crate::ui) stage: bool,
    pub(in crate::ui) unstage: bool,
}

impl WorkingSelection {
    fn new(
        snapshot: &Arc<ChangesSnapshot>,
        rows: Rc<Vec<CommitTreeRow>>,
        split: bool,
        grouped: bool,
        collapsed: u64,
    ) -> Self {
        Self {
            snapshot: Arc::downgrade(snapshot),
            rows,
            indices: Vec::new(),
            anchor: 0,
            lead: 0,
            split,
            grouped,
            collapsed,
            clean: true,
            untracked: true,
            stage: false,
            unstage: false,
        }
    }

    pub(in crate::ui) fn len(&self) -> usize {
        self.indices.len()
    }

    pub(super) fn contains(&self, index: usize) -> bool {
        self.indices.binary_search(&index).is_ok()
    }

    pub(in crate::ui) fn matches_snapshot(&self, snapshot: &Arc<ChangesSnapshot>) -> bool {
        self.snapshot.as_ptr() == Arc::as_ptr(snapshot)
    }

    pub(in crate::ui) fn entries(&self) -> impl Iterator<Item = (DiffSide, &Path)> {
        self.indices
            .iter()
            .filter_map(|&i| file(&self.rows, i))
            .map(|entry| (entry.preferred_side, entry.path.as_path()))
    }

    pub(in crate::ui) fn path_at(&self, index: usize) -> Option<&Path> {
        Some(&file(&self.rows, *self.indices.get(index)?)?.path)
    }

    pub(in crate::ui) fn commit_scope(&self) -> CommitScope {
        let mut include_full = Vec::new();
        let mut include_staged_only = Vec::new();
        for (side, path) in self.entries() {
            match side {
                DiffSide::Staged => include_staged_only.push(path.to_owned()),
                DiffSide::Unstaged => include_full.push(path.to_owned()),
            }
        }
        CommitScope::CheckedPaths {
            include_full,
            include_staged_only,
        }
    }

    pub(in crate::ui) fn paths(&self) -> Vec<PathBuf> {
        self.entries().map(|(_, p)| p.to_owned()).collect()
    }

    pub(in crate::ui) fn index_paths(&self, stage: bool) -> Vec<PathBuf> {
        self.indices
            .iter()
            .filter_map(|&i| file(&self.rows, i))
            .filter(|entry| {
                !matches!(entry.display_kind, ChangeKind::Conflicted(_))
                    && if stage {
                        entry.preferred_side == DiffSide::Unstaged
                    } else {
                        entry.has_staged
                    }
            })
            .map(|entry| entry.path.clone())
            .collect()
    }

    pub(in crate::ui) fn rollback_targets(
        &self,
        snapshot: &ChangesSnapshot,
    ) -> Vec<(DiffSide, FileChange)> {
        let selected: BTreeMap<_, _> = self.entries().map(|(side, path)| (path, side)).collect();
        let mut targets = Vec::with_capacity(self.len());
        for (side, files) in [
            (DiffSide::Staged, &snapshot.staged),
            (DiffSide::Unstaged, &snapshot.unstaged),
        ] {
            for f in files {
                if selected.get(f.path.as_path()) == Some(&side) {
                    targets.push((side, f.clone()));
                }
            }
        }
        targets
    }

    fn update(
        mut self,
        previous: Option<&Self>,
        current: Option<usize>,
        index: usize,
        gesture: Gesture,
    ) -> Option<Self> {
        let side = file(&self.rows, index)?.preferred_side;
        let eligible = |i: &usize| {
            file(&self.rows, *i).is_some_and(|e| !self.split || e.preferred_side == side)
        };
        let current = current.filter(eligible);
        let previous = previous.filter(|s| Some(s.lead) == current);
        let anchor = previous.map(|s| s.anchor).or(current).unwrap_or(index);
        self.anchor = if matches!(gesture, Gesture::Range | Gesture::AddRange) {
            anchor
        } else {
            index
        };
        self.lead = index;
        match gesture {
            Gesture::All => self.indices = (0..self.rows.len()).filter(eligible).collect(),
            Gesture::Single => self.indices.push(index),
            Gesture::Range => {
                self.indices = (anchor.min(index)..=anchor.max(index))
                    .filter(eligible)
                    .collect()
            }
            Gesture::Toggle | Gesture::AddRange => {
                if let Some(old) = previous {
                    self.indices.clone_from(&old.indices);
                } else {
                    self.indices.extend(current);
                }
                if gesture == Gesture::AddRange {
                    self.indices
                        .extend((anchor.min(index)..=anchor.max(index)).filter(eligible));
                    self.indices.sort_unstable();
                    self.indices.dedup();
                } else {
                    match self.indices.binary_search(&index) {
                        Ok(pos) => {
                            self.indices.remove(pos);
                            self.lead = *self.indices.get(pos).or_else(|| self.indices.last())?;
                            self.anchor = self.lead;
                        }
                        Err(pos) => self.indices.insert(pos, index),
                    }
                }
            }
        }
        for &i in &self.indices {
            let entry = file(&self.rows, i)?;
            self.untracked &= entry.is_untracked;
            if matches!(entry.display_kind, ChangeKind::Conflicted(_)) {
                self.clean = false;
            } else {
                self.stage |= entry.preferred_side == DiffSide::Unstaged;
                self.unstage |= entry.has_staged;
            }
        }
        Some(self)
    }
}

impl DesktopView {
    pub(super) fn working_group_menu(
        &self,
        group: &Rc<WorkingSelection>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use crate::ui::commands::Command::*;
        let mut items = self.workflow_items(
            &[
                &[Stage, Unstage, Commit],
                &[Shelve, Discard, Ignore],
                &[CopyName, CopyPath, CopyRelative, Root],
            ],
            cx,
        );
        if !group.split && group.clean && self.files_ready() {
            items.push(menu_rule());
            for (id, label, state) in [
                (
                    "selection-include",
                    tr!(COMMIT_INCLUDE_ALL_COMMIT),
                    CheckState::Unchecked,
                ),
                (
                    "selection-exclude",
                    tr!(COMMIT_EXCLUDE_ALL_COMMIT),
                    CheckState::Checked,
                ),
            ] {
                let expected = Rc::clone(group);
                items.push(menu_item(id, label, None, cx, move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if v.files_ready()
                        && v.working_group().is_some_and(|g| Rc::ptr_eq(g, &expected))
                        && let Some(snap) = v.workspace.daily.changes.clone()
                    {
                        v.toggle_merged_inclusion(&snap, &expected.paths(), state, cx);
                    }
                }));
            }
        }
        items
    }

    pub(in crate::ui) fn selection_cleared(&self, snapshot: &Arc<ChangesSnapshot>) -> bool {
        self.daily_ui
            .cleared_selection
            .as_ref()
            .is_some_and(|s| s.as_ptr() == Arc::as_ptr(snapshot))
    }

    pub(in crate::ui) fn clear_working_group(&mut self, cx: &mut Context<Self>) {
        self.daily_ui.file_selection = None;
        cx.notify();
    }

    pub(in crate::ui) fn files_ready(&self) -> bool {
        let d = &self.workspace.daily;
        self.working_patch_available()
            && !d.changes_loading
            && !d.awaiting_validation()
            && d.changes
                .as_ref()
                .is_some_and(|s| Some(&s.worktree) == self.active_worktree())
    }

    pub(super) fn current_file_selection(&self) -> Option<&Rc<WorkingSelection>> {
        let group = self.daily_ui.file_selection.as_ref()?;
        let d = &self.workspace.daily;
        let (side, path) = d.selection.as_ref()?;
        let lead = file(&group.rows, group.lead)?;
        (self.working_patch_available()
            && group.matches_snapshot(d.changes.as_ref()?)
            && group.split == self.commit_staging_view
            && group.grouped == self.commit_group_by_dir
            && group.collapsed == self.daily_ui.collapsed_version
            && *side == lead.preferred_side
            && *path == lead.path)
            .then_some(group)
    }

    pub(in crate::ui) fn working_group(&self) -> Option<&Rc<WorkingSelection>> {
        self.current_file_selection().filter(|g| g.len() > 1)
    }

    pub(in crate::ui) fn select_all_working(&mut self, cx: &mut Context<Self>) {
        if self.overlay.is_some() || !self.files_ready() {
            return;
        }
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return;
        };
        let (rows, _) = self.cached_commit_tree(&snapshot, cx);
        let side = self.workspace.daily.selection.as_ref().map(|(s, _)| *s);
        let index = self.working_lead(&rows).or_else(|| {
            (0..rows.len()).find(|&i| {
                file(&rows, i).is_some_and(|e| {
                    !self.commit_staging_view || side.is_none_or(|s| s == e.preferred_side)
                })
            })
        });
        if let Some(index) = index {
            self.select_working_row(&snapshot, index, Gesture::All, cx);
        }
    }

    pub(super) fn working_lead(&self, rows: &[CommitTreeRow]) -> Option<usize> {
        if let Some(group) = self.current_file_selection() {
            return Some(group.lead);
        }
        let (side, path) = self.workspace.daily.selection.as_ref()?;
        rows.iter().position(|row| {
            matches!(row, CommitTreeRow::File { entry, .. }
            if *path == entry.path && (!self.commit_staging_view || *side == entry.preferred_side))
        })
    }

    pub(super) fn select_working_row(
        &mut self,
        snapshot: &Arc<ChangesSnapshot>,
        index: usize,
        gesture: Gesture,
        cx: &mut Context<Self>,
    ) {
        if !self.files_ready()
            || !self
                .workspace
                .daily
                .changes
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, snapshot))
        {
            return;
        }
        let (rows, _) = self.cached_commit_tree(snapshot, cx);
        if self.daily_ui.tree_cache.borrow().build.is_some() || file(&rows, index).is_none() {
            return;
        }
        let current = if gesture == Gesture::Single {
            None
        } else {
            self.working_lead(&rows)
        };
        let group = WorkingSelection::new(
            snapshot,
            rows,
            self.commit_staging_view,
            self.commit_group_by_dir,
            self.daily_ui.collapsed_version,
        )
        .update(
            self.current_file_selection().map(Rc::as_ref),
            current,
            index,
            gesture,
        );
        let Some(group) = group else {
            self.daily_ui.cleared_selection = Some(Arc::downgrade(snapshot));
            self.daily_ui.file_selection = None;
            self.dispatch(Action::Daily(DailyAction::CloseChange), cx);
            return;
        };
        let Some(entry) = file(&group.rows, group.lead) else {
            return;
        };
        if !self
            .workspace
            .daily
            .selection
            .as_ref()
            .is_some_and(|(s, p)| *s == entry.preferred_side && *p == entry.path)
        {
            self.dispatch_daily(
                DailyAction::OpenChange {
                    snapshot: snapshot.clone(),
                    side: entry.preferred_side,
                    path: entry.path.clone(),
                },
                cx,
            );
        }
        self.daily_ui.cleared_selection = None;
        self.daily_ui.file_selection = Some(Rc::new(group));
        self.show_working_patch(true, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{init_test_repo, run_test_git};
    use super::*;

    #[test]
    fn gestures_follow_visible_files_and_keep_the_range_anchor() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        std::fs::create_dir(root.join("docs")).unwrap();
        for path in ["a", "b", "c", "docs/d", "docs/e"] {
            std::fs::write(root.join(path), "index\n").unwrap();
        }
        run_test_git(root, &["add", "a", "b"]);
        std::fs::write(root.join("a"), "local\n").unwrap();
        let snap = Arc::new(staging::changes(&target).unwrap());
        let (rows, _) = build_commit_tree_rows(&snap, true, true, &HashSet::new(), None);
        let rows = Rc::new(rows);
        let files: Vec<_> = (0..rows.len())
            .filter(|&i| file(&rows, i).is_some())
            .collect();
        let [first, second, third, fourth, staged, other] = files[..] else {
            panic!("unexpected tree")
        };
        let select = |previous: Option<&WorkingSelection>, index, gesture| {
            WorkingSelection::new(&snap, rows.clone(), true, true, 0).update(
                previous,
                previous.map(|s| s.lead),
                index,
                gesture,
            )
        };
        let one = select(None, first, Gesture::Single).unwrap();
        assert!(select(Some(&one), first, Gesture::Toggle).is_none());
        let pair = select(Some(&one), fourth, Gesture::Toggle).unwrap();
        assert_eq!(pair.indices, [first, fourth]);
        let extended = select(Some(&pair), third, Gesture::AddRange).unwrap();
        assert_eq!(extended.indices, [first, third, fourth]);
        let range = select(Some(&extended), second, Gesture::Range).unwrap();
        assert_eq!(range.indices, [second, third, fourth]);
        let back = select(Some(&range), third, Gesture::Range).unwrap();
        assert_eq!(back.indices, [third, fourth]);
        let all = select(Some(&back), third, Gesture::All).unwrap();
        assert_eq!(all.indices, [first, second, third, fourth]);
        assert!(all.stage && !all.unstage && !all.untracked);
        let switched = select(Some(&all), staged, Gesture::Toggle).unwrap();
        assert_eq!(switched.indices, [staged]);
        let both = select(Some(&switched), other, Gesture::Range).unwrap();
        assert!(both.unstage && !both.stage);
        assert!(
            both.rollback_targets(&snap)
                .iter()
                .all(|(side, _)| *side == DiffSide::Staged)
        );
        assert!(!both.matches_snapshot(&Arc::new((*snap).clone())));
        let key = rows
            .iter()
            .find_map(|r| match r {
                CommitTreeRow::Directory { collapse_key, .. } => Some(collapse_key.clone()),
                _ => None,
            })
            .unwrap();
        let (visible, _) = build_commit_tree_rows(&snap, true, true, &HashSet::from([key]), None);
        let first = (0..visible.len())
            .find(|&i| file(&visible, i).is_some())
            .unwrap();
        let visible = WorkingSelection::new(&snap, Rc::new(visible), true, true, 1)
            .update(None, None, first, Gesture::All)
            .unwrap();
        assert_eq!(visible.len(), 2);
        assert!(visible.entries().all(|(_, p)| !p.starts_with("docs")));
    }

    #[test]
    fn merged_selection_targets_only_matching_index_and_worktree_paths() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        for path in ["partial", "staged", "outside", "new"] {
            std::fs::write(root.join(path), "index\n").unwrap();
        }
        run_test_git(root, &["add", "partial", "staged", "outside"]);
        std::fs::write(root.join("partial"), "local\n").unwrap();
        let snap = Arc::new(staging::changes(&target).unwrap());
        let (rows, _) = build_commit_tree_rows(&snap, false, false, &HashSet::new(), None);
        let rows = Rc::new(rows);
        let mut group: Option<WorkingSelection> = None;
        for path in ["partial", "staged", "new"] {
            let i = (0..rows.len())
                .find(|&i| file(&rows, i).is_some_and(|e| e.path == Path::new(path)))
                .unwrap();
            group = WorkingSelection::new(&snap, rows.clone(), false, false, 0).update(
                group.as_ref(),
                group.as_ref().map(|g| g.lead),
                i,
                Gesture::Toggle,
            );
        }
        let group = group.unwrap();
        assert!(group.stage && group.unstage && !group.untracked);
        assert_eq!(
            group.index_paths(true),
            [PathBuf::from("partial"), PathBuf::from("new")]
        );
        assert_eq!(
            group.index_paths(false),
            [PathBuf::from("partial"), PathBuf::from("staged")]
        );
        let CommitScope::CheckedPaths {
            include_full,
            include_staged_only,
        } = group.commit_scope()
        else {
            panic!("wrong scope")
        };
        assert_eq!(include_full, group.index_paths(true));
        assert_eq!(include_staged_only, [PathBuf::from("staged")]);
        assert_eq!(
            staging::batch_unstage_paths(&target, &snap, &group.index_paths(false)).unwrap(),
            2
        );
        let next = staging::changes(&target).unwrap();
        assert_eq!(next.staged.len(), 1);
        assert_eq!(next.staged[0].path, Path::new("outside"));
        assert_eq!(
            staging::batch_stage_paths(&target, &next, &include_full).unwrap(),
            2
        );
        let after = staging::changes(&target).unwrap();
        assert_eq!(after.unstaged.len(), 1);
        assert_eq!(after.unstaged[0].path, Path::new("staged"));
        assert_eq!(after.staged.len(), 3);
    }
}
