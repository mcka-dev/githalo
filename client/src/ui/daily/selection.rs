use super::*;
use githalo::staging::ConflictSelection;
use std::cell::OnceCell;

fn file(rows: &[CommitTreeRow], index: usize) -> Option<&MergedChange> {
    match rows.get(index)? {
        CommitTreeRow::File { entry, .. } => Some(entry),
        _ => None,
    }
}

fn span(rows: &[CommitTreeRow], index: usize) -> Option<Range<usize>> {
    match rows.get(index)? {
        CommitTreeRow::File { .. } => Some(index..index + 1),
        CommitTreeRow::Directory { end, .. } => Some(index + 1..*end),
        CommitTreeRow::Group { .. } => None,
    }
}

// File indices refer to the full tree. Folding and check marks do not change this order.
pub(in crate::ui) struct WorkingSelection {
    snapshot: Weak<ChangesSnapshot>,
    rows: Arc<Vec<CommitTreeRow>>,
    indices: Vec<usize>,
    anchor: usize,
    // The tree cursor can be a folder while the diff lead must be a file.
    pub(super) cursor: usize,
    lead: usize,
    split: bool,
    grouped: bool,
    pub(in crate::ui) clean: bool,
    pub(in crate::ui) untracked: bool,
    pub(in crate::ui) tracked: bool,
    pub(in crate::ui) deletable: bool,
    stage: bool,
    unstage: bool,
    conflicts: OnceCell<Arc<ConflictSelection>>,
}

#[derive(Default)]
pub(super) struct FolderSelection {
    pub count: usize,
    pub cursor: bool,
    pub in_group: bool,
}

impl FolderSelection {
    pub(super) fn highlighted(&self) -> bool {
        self.cursor || self.in_group
    }
}

impl WorkingSelection {
    fn new(
        snapshot: &Arc<ChangesSnapshot>,
        rows: Arc<Vec<CommitTreeRow>>,
        split: bool,
        grouped: bool,
    ) -> Self {
        Self {
            snapshot: Arc::downgrade(snapshot),
            rows,
            indices: Vec::new(),
            anchor: 0,
            cursor: 0,
            lead: 0,
            split,
            grouped,
            clean: true,
            untracked: true,
            tracked: true,
            deletable: true,
            stage: true,
            unstage: true,
            conflicts: OnceCell::new(),
        }
    }

    pub(in crate::ui) fn len(&self) -> usize {
        self.indices.len()
    }

    fn is_group(&self) -> bool {
        self.len() > 1
            || matches!(self.rows[self.anchor], CommitTreeRow::Directory { .. })
            || matches!(self.rows[self.cursor], CommitTreeRow::Directory { .. })
    }

    pub(super) fn contains(&self, index: usize) -> bool {
        self.indices.binary_search(&index).is_ok()
    }

    pub(super) fn folder(
        &self,
        index: usize,
        end: usize,
        file_count: usize,
        expanded: bool,
    ) -> FolderSelection {
        let children = index + 1..end;
        let count = self.count_in(children.clone());
        FolderSelection {
            count,
            cursor: self.cursor == index || (!expanded && children.contains(&self.cursor)),
            // A single file does not select its open parent, even if it is the only child.
            in_group: count == file_count && self.is_group(),
        }
    }

    pub(super) fn count_in(&self, range: Range<usize>) -> usize {
        self.indices.partition_point(|&i| i < range.end)
            - self.indices.partition_point(|&i| i < range.start)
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

    pub(in crate::ui) fn conflicts(&self) -> Option<&Arc<ConflictSelection>> {
        self.conflicts.get()
    }

    pub(in crate::ui) fn can_discard(&self) -> bool {
        self.clean || self.conflicts().is_some_and(|c| c.can_discard())
    }

    pub(in crate::ui) fn can_index(&self, stage: bool) -> bool {
        if stage {
            self.stage && (self.clean || self.conflicts().is_some_and(|c| c.can_stage()))
        } else {
            self.unstage && self.clean
        }
    }

    pub(in crate::ui) fn index_paths(&self, stage: bool) -> Vec<PathBuf> {
        if self.can_index(stage) {
            self.paths()
        } else {
            Vec::new()
        }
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
        let target = span(&self.rows, index)?;
        let first = target.clone().find(|&i| file(&self.rows, i).is_some())?;
        let side = file(&self.rows, first)?.preferred_side;
        let eligible = |i: &usize| {
            file(&self.rows, *i).is_some_and(|e| !self.split || e.preferred_side == side)
        };
        let current = current.filter(eligible);
        let previous = previous.filter(|s| Some(s.lead) == current);
        let extend = matches!(gesture, Gesture::Range | Gesture::AddRange);
        self.anchor = if extend {
            previous.map(|s| s.anchor).or(current).unwrap_or(index)
        } else {
            index
        };
        self.cursor = index;
        self.lead = current.filter(|i| target.contains(i)).unwrap_or(first);
        let range = if gesture == Gesture::All {
            0..self.rows.len()
        } else if extend {
            let from = span(&self.rows, self.anchor)?;
            from.start.min(target.start)..from.end.max(target.end)
        } else {
            target
        };

        if matches!(gesture, Gesture::Toggle | Gesture::AddRange) {
            // Replace the overlapping slice so a folder and its children never duplicate paths.
            let old = previous.map_or(current.as_slice(), |s| s.indices.as_slice());
            let start = old.partition_point(|&i| i < range.start);
            let end = old.partition_point(|&i| i < range.end);
            let count = match &self.rows[index] {
                CommitTreeRow::Directory { file_count, .. } => *file_count,
                _ => 1,
            };
            let remove = gesture == Gesture::Toggle && end - start == count;
            self.indices.extend_from_slice(&old[..start]);
            if !remove {
                self.indices.extend(range.filter(eligible));
            }
            self.indices.extend_from_slice(&old[end..]);
            if remove {
                self.lead = *self.indices.get(start).or_else(|| self.indices.last())?;
                self.anchor = self.lead;
                self.cursor = self.lead;
            }
        } else {
            self.indices.extend(range.filter(eligible));
        }
        let snapshot = self.snapshot.upgrade()?;
        for &i in &self.indices {
            let entry = file(&self.rows, i)?;
            self.deletable &= snapshot.can_delete_entry(&entry.path, &entry.display_kind);
            self.untracked &= entry.is_untracked;
            self.tracked &= !entry.is_untracked && entry.display_kind != ChangeKind::Deleted;
            self.clean &= !matches!(entry.display_kind, ChangeKind::Conflicted(_));
            self.stage &= entry.preferred_side == DiffSide::Unstaged;
            self.unstage &= entry.has_staged;
        }
        // A partially staged file also appears in the opposite list in split mode.
        if self.split && self.clean && self.is_group() {
            let other = if side == DiffSide::Staged {
                &snapshot.unstaged
            } else {
                &snapshot.staged
            };
            if other.len() >= self.len() {
                let selected: HashSet<_> = self.entries().map(|(_, p)| p).collect();
                if other
                    .iter()
                    .filter(|f| selected.contains(f.path.as_path()))
                    .count()
                    == self.len()
                {
                    self.stage = true;
                    self.unstage = true;
                }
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
                &[StashSelection, Shelve, Discard, Ignore],
                &[SetExec, UnsetExec, Assume, Skip, Remove, Delete],
                &[CopyName, CopyPath, CopyRelative, Root],
            ],
            cx,
        );
        if group.clean && self.files_ready() {
            self.append_lfs_items(&mut items, None, cx);
        }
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
            && *side == lead.preferred_side
            && *path == lead.path)
            .then_some(group)
    }

    pub(in crate::ui) fn working_group(&self) -> Option<&Rc<WorkingSelection>> {
        self.current_file_selection().filter(|g| g.is_group())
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

    pub(super) fn working_cursor_position(
        &self,
        rows: &[CommitTreeRow],
        visible: &[usize],
    ) -> Option<usize> {
        let row = self
            .current_file_selection()
            .map(|g| g.cursor)
            .or_else(|| self.working_lead(rows))?;
        visible.partition_point(|&i| i <= row).checked_sub(1)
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
        if span(&rows, index).is_none() {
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
        let group = Rc::new(group);
        if !group.clean && group.is_group() {
            let paths = group.paths();
            let snapshot = snapshot.clone();
            let expected = Rc::downgrade(&group);
            let task =
                cx.background_spawn(async move { ConflictSelection::prepare(snapshot, paths) });
            cx.spawn(async move |view, cx| {
                if let Ok(preview) = task.await {
                    let _ = view.update(cx, |view, cx| {
                        if let Some(group) = view
                            .working_group()
                            .filter(|g| Rc::as_ptr(g) == expected.as_ptr())
                        {
                            let _ = group.conflicts.set(Arc::new(preview));
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        self.daily_ui.file_selection = Some(group);
        self.show_working_patch(true, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{init_test_repo, run_test_git};
    use super::*;

    #[test]
    fn delete_working_pair_with_nested_folder_is_available_in_both_views() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        std::fs::write(root.join("new2.txt"), "base\n").unwrap();
        run_test_git(root, &["add", "new2.txt"]);
        run_test_git(root, &["commit", "-qm", "base"]);
        std::fs::write(root.join("new2.txt"), "stash\n").unwrap();
        run_test_git(root, &["stash", "push"]);
        std::fs::write(root.join("new2.txt"), "ours\n").unwrap();
        run_test_git(root, &["commit", "-qam", "ours"]);
        let apply = std::process::Command::new("git")
            .current_dir(root)
            .args(["stash", "apply"])
            .output()
            .unwrap();
        assert!(!apply.status.success());
        run_test_git(root, &["init", "-q", "submodule2"]);
        let snap = Arc::new(staging::changes(&target).unwrap());
        for split in [true, false] {
            let (rows, _) =
                build_commit_tree_rows(&snap, split, false, None, &WorkingFilter::default());
            let index = (0..rows.len()).find(|&i| file(&rows, i).is_some()).unwrap();
            let pair = WorkingSelection::new(&snap, Arc::new(rows), split, false)
                .update(None, None, index, Gesture::All)
                .unwrap();
            assert_eq!(pair.len(), 2);
            assert!(!pair.clean && pair.deletable);
            let preview = ConflictSelection::prepare(snap.clone(), pair.paths()).unwrap();
            pair.conflicts.set(Arc::new(preview)).unwrap();
            assert!(!pair.can_discard() && !pair.can_index(true) && !pair.can_index(false));
            assert_eq!(
                pair.entries()
                    .filter(|(_, p)| snap.is_untracked_directory(p))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn gestures_include_collapsed_files_and_keep_the_range_anchor() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        std::fs::create_dir(root.join("docs")).unwrap();
        for path in ["a", "b", "c", "docs/d", "docs/e"] {
            std::fs::write(root.join(path), "index\n").unwrap();
        }
        run_test_git(root, &["add", "a", "b"]);
        std::fs::write(root.join("a"), "local\n").unwrap();
        let snap = Arc::new(staging::changes(&target).unwrap());
        let (rows, _) = build_commit_tree_rows(&snap, true, true, None, &WorkingFilter::default());
        let rows = Arc::new(rows);
        let files: Vec<_> = (0..rows.len())
            .filter(|&i| file(&rows, i).is_some())
            .collect();
        let [first, second, third, fourth, staged, other] = files[..] else {
            panic!("unexpected tree")
        };
        let select = |previous: Option<&WorkingSelection>, index, gesture| {
            WorkingSelection::new(&snap, rows.clone(), true, true).update(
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
        assert!(pair.deletable);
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
        let visible = visible_rows(&rows, &HashSet::from([key]));
        assert!(!visible.contains(&first) && !visible.contains(&second));
        let all = select(None, third, Gesture::All).unwrap();
        assert_eq!(all.indices, [first, second, third, fourth]);
        assert_eq!(all.index_paths(true).len(), 4);
        assert!(all.index_paths(false).is_empty());
    }

    #[test]
    fn arrows_visit_expanded_docs_and_smartgit_in_both_directions() {
        use crate::ui::list_keys::Move;
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        let paths = [
            "client/src/ui/a.rs",
            "docs/smartgit/a.png",
            "docs/smartgit/b.png",
            "docs/readme.md",
        ];
        for path in paths {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), "index\n").unwrap();
        }
        run_test_git(root, &["add", "-A"]);
        for path in paths {
            std::fs::write(root.join(path), "working\n").unwrap();
        }
        let snap = Arc::new(staging::changes(&target).unwrap());
        for split in [true, false] {
            let (rows, _) =
                build_commit_tree_rows(&snap, split, true, None, &WorkingFilter::default());
            let rows = Arc::new(rows);
            let folded = rows
                .iter()
                .filter_map(|row| match row {
                    CommitTreeRow::Directory {
                        collapse_key,
                        display_name,
                        ..
                    } if display_name == "client/src/ui" => Some(collapse_key.clone()),
                    _ => None,
                })
                .collect();
            let visible = visible_rows(&rows, &folded);
            let step = |at, key, scope| {
                working_row_target(&rows, &visible, Some(at), key, 3, scope).unwrap()
            };
            let all = 0..visible.len();
            let sections = if split {
                visible_file_lists(&rows, &visible).to_vec()
            } else {
                vec![all.clone()]
            };
            for section in sections {
                // Header, closed client/src/ui, docs, smartgit, a.png, b.png, readme.md.
                assert_eq!(section.len(), 7);
                let start = section.start;
                let mut pos = start + 4;
                for (key, offset, expected) in [
                    (Move::Up, 3, &paths[1..3]),
                    (Move::Up, 2, &paths[1..]),
                    (Move::Up, 1, &paths[..1]),
                    (Move::Down, 2, &paths[1..]),
                    (Move::Down, 3, &paths[1..3]),
                    (Move::Down, 4, &paths[1..2]),
                    (Move::Down, 5, &paths[2..3]),
                    (Move::Down, 6, &paths[3..]),
                ] {
                    pos = step(pos, key, all.clone());
                    assert_eq!(pos, start + offset);
                    let selection = WorkingSelection::new(&snap, rows.clone(), split, true)
                        .update(None, None, visible[pos], Gesture::Single)
                        .unwrap();
                    assert_eq!(selection.cursor, visible[pos]);
                    for folder in 1..=3 {
                        let index = visible[start + folder];
                        let CommitTreeRow::Directory {
                            end, file_count, ..
                        } = &rows[index]
                        else {
                            panic!("expected folder at {index}");
                        };
                        let state = selection.folder(index, *end, *file_count, folder != 1);
                        assert_eq!(state.cursor, folder == offset);
                        assert_eq!(
                            state.highlighted(),
                            folder == offset || (offset == 2 && folder == 3),
                            "{key:?} to row {offset}, folder {folder}"
                        );
                    }
                    assert_eq!(
                        selection.paths(),
                        expected.iter().map(PathBuf::from).collect::<Vec<_>>()
                    );
                    assert_eq!(
                        file(&rows, selection.lead).unwrap().path,
                        Path::new(expected[0])
                    );
                    if split {
                        assert!(
                            selection
                                .entries()
                                .all(|(side, _)| (side == DiffSide::Staged) == (start != 0))
                        );
                    }
                }
                assert_eq!(step(pos, Move::Down, section.clone()), pos);
                assert_eq!(step(start + 1, Move::Up, section), start + 1);
            }
            if split {
                assert_eq!(step(6, Move::Down, all.clone()), 8);
                assert_eq!(step(8, Move::Up, all), 6);
            }
        }
    }

    #[test]
    fn folders_toggle_recursively_and_ranges_keep_unique_paths() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::create_dir(root.join("src2")).unwrap();
        for path in ["src/nested/a", "src/nested/b", "src/c", "src2/d", "z"] {
            std::fs::write(root.join(path), "local\n").unwrap();
        }
        let snap = Arc::new(staging::changes(&target).unwrap());
        let (rows, _) = build_commit_tree_rows(&snap, true, true, None, &WorkingFilter::default());
        let rows = Arc::new(rows);
        let folder = |name| {
            rows.iter()
                .position(|row| {
                    matches!(row,
                        CommitTreeRow::Directory { display_name, .. } if display_name == name
                    )
                })
                .unwrap()
        };
        let src = folder("src");
        let nested = folder("nested");
        let root_file = rows
            .iter()
            .position(|row| {
                matches!(row,
                    CommitTreeRow::File { entry, .. } if entry.path == Path::new("z")
                )
            })
            .unwrap();
        let select = |previous: Option<&WorkingSelection>, index, gesture| {
            WorkingSelection::new(&snap, rows.clone(), true, true).update(
                previous,
                previous.map(|s| s.lead),
                index,
                gesture,
            )
        };
        let single = select(None, src, Gesture::Single).unwrap();
        let visible = visible_rows(&rows, &HashSet::new());
        let folder = |index| working_folder_at(&rows, &visible, index).map(|(pos, _)| pos);
        assert_eq!(folder(single.cursor), Some(src));
        assert_eq!(folder(single.lead), Some(nested));
        assert_eq!(folder(root_file), None);
        assert_eq!(single.len(), 3);
        assert!(single.entries().all(|(_, p)| p.starts_with("src")));
        let mixed = select(Some(&single), root_file, Gesture::Toggle).unwrap();
        assert_eq!(mixed.len(), 4);
        let partial = select(Some(&mixed), nested, Gesture::Toggle).unwrap();
        assert_eq!(
            partial.paths(),
            [PathBuf::from("src/c"), PathBuf::from("z")]
        );
        assert_eq!(partial.count_in(span(&rows, src).unwrap()), 1);
        let full = select(Some(&partial), src, Gesture::Toggle).unwrap();
        assert_eq!(full.indices, mixed.indices);
        let only_root = select(Some(&full), src, Gesture::Toggle).unwrap();
        assert_eq!(only_root.cursor, root_file);
        assert_eq!(only_root.indices, [root_file]);
        assert!(select(Some(&single), src, Gesture::Toggle).is_none());
        let range = select(Some(&single), root_file, Gesture::Range).unwrap();
        assert_eq!(range.len(), 5);
        let reverse = select(Some(&only_root), src, Gesture::Range).unwrap();
        assert_eq!(reverse.cursor, src);
        assert_eq!(reverse.indices, range.indices);
        let added = select(Some(&mixed), nested, Gesture::AddRange).unwrap();
        assert_eq!(added.indices, range.indices);

        let collapsed = HashSet::from([
            "d:g:unstaged:src".to_owned(),
            "d:g:unstaged:src/nested".to_owned(),
        ]);
        let visible = visible_rows(&rows, &collapsed);
        assert!(visible.contains(&src) && !visible.contains(&nested));
        assert_eq!(visible_file_lists(&rows, &visible), [0..5, 5..6]);
        assert_eq!(mixed.rollback_targets(&snap).len(), 4);
        let files = mixed.index_paths(true);
        assert_eq!(
            staging::batch_stage_paths(&target, &snap, &files).unwrap(),
            4
        );
        let next = staging::changes(&target).unwrap();
        assert_eq!(next.unstaged.len(), 1);
        assert_eq!(next.unstaged[0].path, Path::new("src2/d"));
        assert_eq!(
            staging::batch_unstage_paths(&target, &next, &files).unwrap(),
            4
        );
    }

    #[test]
    fn large_batch_index_selection_includes_folded_paths_only_on_the_active_side() {
        let (_dir, target) = init_test_repo();
        let mut snap = staging::changes(&target).unwrap();
        let files = |prefix| {
            (0..10_000)
                .map(move |i| FileChange {
                    path: format!("{prefix}/group-{:03}/item-{i:05}.txt", i / 100).into(),
                    previous_path: None,
                    kind: ChangeKind::Modified,
                })
                .collect()
        };
        snap.unstaged = files("working");
        snap.staged = files("index");
        let snap = Arc::new(snap);
        let (rows, _) = build_commit_tree_rows(&snap, true, true, None, &WorkingFilter::default());
        let rows = Arc::new(rows);
        let collapsed = rows
            .iter()
            .filter_map(|row| match row {
                CommitTreeRow::Directory { collapse_key, .. } => Some(collapse_key.clone()),
                _ => None,
            })
            .collect();
        let visible = visible_rows(&rows, &collapsed);
        assert_eq!(visible.len(), 4);
        for (cursor, stage, expected) in [
            (visible[1], true, &snap.unstaged),
            (visible[3], false, &snap.staged),
        ] {
            for gesture in [Gesture::Single, Gesture::All] {
                let selection = WorkingSelection::new(&snap, rows.clone(), true, true)
                    .update(None, None, cursor, gesture)
                    .unwrap();
                assert!(
                    selection
                        .index_paths(stage)
                        .iter()
                        .eq(expected.iter().map(|f| &f.path))
                );
                assert!(!selection.can_index(!stage));
            }
        }
    }

    #[test]
    fn select_all_includes_entire_collapsed_sections_in_tree_and_flat_views() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        std::fs::create_dir(root.join("dir")).unwrap();
        for name in ["dir/partial", "dir/staged", "dir/untracked"] {
            std::fs::write(root.join(name), "first\n").unwrap();
        }
        run_test_git(root, &["add", "dir/partial", "dir/staged"]);
        std::fs::write(root.join("dir/partial"), "second\n").unwrap();
        let snap = Arc::new(staging::changes(&target).unwrap());
        for split in [true, false] {
            for grouped in [true, false] {
                let (rows, _) =
                    build_commit_tree_rows(&snap, split, grouped, None, &WorkingFilter::default());
                let rows = Arc::new(rows);
                let collapsed = rows
                    .iter()
                    .filter_map(|row| match row {
                        CommitTreeRow::Group { collapse_key, .. } => Some(collapse_key.clone()),
                        _ => None,
                    })
                    .collect();
                let visible = visible_rows(&rows, &collapsed);
                assert_eq!(visible.len(), 2);
                for side in [DiffSide::Staged, DiffSide::Unstaged] {
                    let lead = (0..rows.len())
                        .find(|&i| file(&rows, i).is_some_and(|e| e.preferred_side == side))
                        .unwrap();
                    let all = WorkingSelection::new(&snap, rows.clone(), split, grouped)
                        .update(None, None, lead, Gesture::All)
                        .unwrap();
                    assert_eq!(all.len(), if split { 2 } else { 3 });
                    assert_eq!(
                        all.paths().into_iter().collect::<HashSet<_>>().len(),
                        all.len()
                    );
                    if split {
                        assert!(all.entries().all(|(s, _)| s == side));
                    }
                }
            }
        }
    }

    #[test]
    fn filtered_selection_includes_folded_matches_and_preserves_index_counts() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        for path in [
            "src/nested/Тест.rs",
            "src/lib.rs",
            "src/new.md",
            "other.rs",
            "staged",
        ] {
            std::fs::write(root.join(path), "text\n").unwrap();
        }
        run_test_git(root, &["add", "staged"]);
        let snap = Arc::new(staging::changes(&target).unwrap());
        let filter = WorkingFilter {
            path: "src/".into(),
            kind: Some(ChangeKind::Untracked),
        };
        for grouped in [false, true] {
            for split in [false, true] {
                let (rows, stats) = build_commit_tree_rows(&snap, split, grouped, None, &filter);
                assert_eq!(stats.checked_count, 1);
                let lead = (0..rows.len()).find(|&i| file(&rows, i).is_some()).unwrap();
                let selection = WorkingSelection::new(&snap, Arc::new(rows), split, grouped)
                    .update(None, None, lead, Gesture::All)
                    .unwrap();
                assert_eq!(selection.len(), 3);
                assert!(
                    selection
                        .index_paths(true)
                        .iter()
                        .all(|p| p.starts_with("src"))
                );
                assert!(selection.index_paths(false).is_empty());
            }
        }
        let filter = WorkingFilter {
            path: "тест.rs".into(),
            kind: None,
        };
        let (rows, _) = build_commit_tree_rows(&snap, false, false, None, &filter);
        assert_eq!(
            file(&rows, 1).unwrap().path,
            Path::new("src/nested/Тест.rs")
        );
        let filter = WorkingFilter {
            path: "src/".into(),
            kind: Some(ChangeKind::Modified),
        };
        let (rows, stats) = build_commit_tree_rows(&snap, false, true, None, &filter);
        assert!(rows.is_empty());
        assert_eq!(stats.checked_count, 1);
    }

    #[test]
    fn group_commands_follow_conflict_markers_and_missing_files_in_both_views() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        for text in ["base", "stash", "ours"] {
            for name in ["a", "b"] {
                std::fs::write(root.join(name), text).unwrap();
            }
            run_test_git(root, &["add", "-A"]);
            if text == "stash" {
                run_test_git(root, &["stash", "push"]);
            } else {
                run_test_git(root, &["commit", "-qm", text]);
            }
        }
        assert!(
            !std::process::Command::new("git")
                .current_dir(root)
                .args(["stash", "apply"])
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::remove_file(root.join("b")).unwrap();
        for resolved in [false, true] {
            if resolved {
                std::fs::write(root.join("a"), "merged").unwrap();
            }
            let snap = Arc::new(staging::changes(&target).unwrap());
            for split in [true, false] {
                let (rows, _) =
                    build_commit_tree_rows(&snap, split, false, None, &WorkingFilter::default());
                let lead = (0..rows.len()).find(|&i| file(&rows, i).is_some()).unwrap();
                let group = WorkingSelection::new(&snap, Arc::new(rows), split, false)
                    .update(None, None, lead, Gesture::All)
                    .unwrap();
                assert_eq!(group.len(), 2);
                assert!(!group.can_discard() && !group.can_index(true));
                let preview = ConflictSelection::prepare(snap.clone(), group.paths()).unwrap();
                group.conflicts.set(Arc::new(preview)).unwrap();
                assert!(group.can_discard());
                assert_eq!(group.can_index(true), resolved);
                assert!(!group.can_index(false));
            }
        }
    }

    #[test]
    fn partially_staged_pair_supports_both_index_commands_in_both_views() {
        let (_dir, target) = init_test_repo();
        for name in ["a", "b"] {
            std::fs::write(target.root.join(name), "first").unwrap();
        }
        run_test_git(&target.root, &["add", "a", "b"]);
        for name in ["a", "b"] {
            std::fs::write(target.root.join(name), "second").unwrap();
        }
        let snap = Arc::new(staging::changes(&target).unwrap());
        for split in [true, false] {
            let (rows, _) =
                build_commit_tree_rows(&snap, split, false, None, &WorkingFilter::default());
            let rows = Arc::new(rows);
            for lead in (0..rows.len()).filter(|&i| file(&rows, i).is_some()) {
                let group = WorkingSelection::new(&snap, rows.clone(), split, false)
                    .update(None, None, lead, Gesture::All)
                    .unwrap();
                assert_eq!(group.index_paths(true).len(), 2);
                assert_eq!(group.index_paths(false), group.index_paths(true));
            }
        }
    }

    #[test]
    fn merged_selection_requires_every_path_to_support_the_index_command() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        for path in ["partial", "staged", "outside", "new"] {
            std::fs::write(root.join(path), "index\n").unwrap();
        }
        run_test_git(root, &["add", "partial", "staged", "outside"]);
        std::fs::write(root.join("partial"), "local\n").unwrap();
        let snap = Arc::new(staging::changes(&target).unwrap());
        let (rows, _) =
            build_commit_tree_rows(&snap, false, false, None, &WorkingFilter::default());
        let rows = Arc::new(rows);
        let select = |paths: &[&str]| {
            let mut group: Option<WorkingSelection> = None;
            for &path in paths {
                let i = (0..rows.len())
                    .find(|&i| file(&rows, i).is_some_and(|e| e.path == Path::new(path)))
                    .unwrap();
                group = WorkingSelection::new(&snap, rows.clone(), false, false).update(
                    group.as_ref(),
                    group.as_ref().map(|g| g.lead),
                    i,
                    Gesture::Toggle,
                );
            }
            group.unwrap()
        };
        let group = select(&["partial", "staged", "new"]);
        assert!(!group.can_index(true) && !group.can_index(false));
        assert!(group.index_paths(true).is_empty() && group.index_paths(false).is_empty());
        assert!(group.deletable);
        let stage = select(&["partial", "new"]);
        let unstage = select(&["partial", "staged"]);
        assert!(stage.can_index(true) && !stage.can_index(false));
        assert!(unstage.can_index(false) && !unstage.can_index(true));
        assert_eq!(
            stage.index_paths(true),
            [PathBuf::from("partial"), PathBuf::from("new")]
        );
        assert_eq!(
            unstage.index_paths(false),
            [PathBuf::from("partial"), PathBuf::from("staged")]
        );
        let CommitScope::CheckedPaths {
            include_full,
            include_staged_only,
        } = group.commit_scope()
        else {
            panic!("wrong scope")
        };
        assert_eq!(include_full, stage.index_paths(true));
        assert_eq!(include_staged_only, [PathBuf::from("staged")]);
        assert_eq!(
            staging::batch_unstage_paths(&target, &snap, &unstage.index_paths(false)).unwrap(),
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
