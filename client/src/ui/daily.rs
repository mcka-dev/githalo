use super::panes;
use githalo::i18n::{DEFAULT_COMMIT_DRAFT_HEIGHT, msg};
use githalo::tr;
use githalo::tr_format;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use githalo::branch_ops::RemoteOperation;
use githalo::diff_apply;
use githalo::staging::{
    self, ChangeDiff, ChangeKind, ChangesSnapshot, CommitOptions, CommitScope, DiffSide, FileChange,
};
use githalo::workspace::{Action, DailyAction, Panel, ReviewKind, WorktreeId};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, ListHorizontalSizingBehavior,
    MouseButton, Pixels, Point, Role, ScrollStrategy, Stateful, Toggled, UniformListScrollHandle,
    Window, div, prelude::*, px, rems, rgb, uniform_list,
};

use super::FullscreenDiffSource;
use super::commands::{Availability, Command};
use super::components::*;
use super::file_icons::{file_type_icon, folder_type_icon};
use super::history::{
    DiffActionTone, DiffBlockActions, DiffBlockKind, DiffRulerMode, ParsedPatch,
    SplitActionColumns, SplitDiffRow, UnifiedGutter, attach_diff_selection_handlers,
    attach_split_hscroll_handlers, diff_overview_ruler, split_column_header_with_center,
    split_horizontal_scrollbar_with_center,
};

mod columns;
mod conflicts;
mod line_counts;
#[cfg(all(test, windows))]
mod native_test;
pub(super) use conflicts::ConflictConfirmation;
mod selection;
use super::list_keys::Gesture;
pub(super) use selection::WorkingSelection;

const MAX_WORKING_UNDO_STEPS: usize = 20;
const MAX_WORKING_UNDO_BYTES: usize = 5 * 1024 * 1024;

fn working_unstaged_revert_tooltip(kind: DiffBlockKind) -> String {
    let mod_key = if cfg!(target_os = "macos") {
        "⌥"
    } else {
        "Ctrl"
    };
    match kind {
        DiffBlockKind::Modified => {
            tr_format!(CommitRevertBlockIndexHoldAppend, mod_key)
        }
        DiffBlockKind::Added => tr!(COMMIT_REVERT_ADDED_LINES_INDEX).to_owned(),
        DiffBlockKind::Removed => tr!(COMMIT_RESTORE_DELETED_LINES_INDEX).to_owned(),
    }
}

fn working_unstaged_stage_tooltip(_kind: DiffBlockKind) -> String {
    tr!(COMMIT_STAGE_DIFF_BLOCK).to_owned()
}

fn working_staged_unstage_tooltip(_kind: DiffBlockKind) -> String {
    tr!(COMMIT_UNSTAGE_DIFF_BLOCK_RESTORE_INDEX_HEAD).to_owned()
}

fn working_empty_tooltip(_kind: DiffBlockKind) -> String {
    String::new()
}
use super::operations::ReviewDialog;
use super::overlay::{Dialog, MenuKind, Overlay, menu_item, menu_rule};
use super::{CommitAndPushNow, CommitNow, DesktopView, TextField, text_field};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CheckState {
    Unchecked,
    Partial,
    Checked,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum CommitGroupKind {
    Changes,
    Unversioned,
    Staged,
    Unstaged,
}

impl CommitGroupKind {
    fn key(self) -> &'static str {
        match self {
            Self::Changes => "g:changes",
            Self::Unversioned => "g:unversioned",
            Self::Staged => "g:staged",
            Self::Unstaged => "g:unstaged",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Changes => tr!(COMMIT_CHANGES),
            Self::Unversioned => tr!(COMMIT_UNVERSIONED_FILES),
            Self::Staged => tr!(COMMON_STAGED),
            Self::Unstaged => tr!(COMMON_UNSTAGED),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PathInclusion {
    IncludeAll,
    Exclude,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct CommitTreeStats {
    checked_count: usize,
    partial_count: usize,
    checked_non_conflicted_count: usize,
}

fn commit_button_label(amend: bool, staged: bool, count: usize) -> String {
    if amend {
        return tr!(COMMIT_AMEND_COMMIT).to_owned();
    }
    let scope = if staged {
        tr!(COMMIT_STAGED)
    } else {
        tr!(COMMIT_CHECKED)
    };
    if count == 0 {
        scope.to_owned()
    } else {
        format!("{scope} ({count})")
    }
}

pub(super) fn skipped_checks_notice() -> Div {
    let label = tr!(COMMIT_SKIPPING_PRE_COMMIT_COMMIT_MSG_CHECKS);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .px(px(7.))
        .py(px(4.))
        .rounded(px(5.))
        .bg(rgb(theme().warn_bg))
        .text_color(rgb(theme().warning))
        .text_size(px(11.))
        .child(
            elide(label)
                .id("skipped-commit-checks")
                .flex_1()
                .tooltip(tooltip(label.to_owned())),
        )
}

// Checking a hunk targets the stage/unstage action. The main commit action
// remains scoped to the index or the file selection in the merged list.
fn hunk_scope_hint(side: DiffSide, staged: bool, inclusion: Option<PathInclusion>) -> &'static str {
    match (staged, inclusion, side) {
        (false, Some(PathInclusion::IncludeAll), _) => {
            tr!(COMMIT_WHOLE_FILE_INCLUDED)
        }
        (false, Some(PathInclusion::Exclude), _) => tr!(COMMIT_FILE_UNCHECKED_EXCLUDED_COMMIT),
        (_, _, DiffSide::Unstaged) => tr!(COMMIT_SELECTED_HUNKS_ARE_UNSTAGED_EXCLUDED),
        (_, _, DiffSide::Staged) => tr!(COMMIT_ALL_STAGED_HUNKS_FILE_ARE_INCLUDED),
    }
}

fn effective_merged_check_state(
    has_staged: bool,
    has_unstaged: bool,
    override_state: Option<PathInclusion>,
) -> CheckState {
    match override_state {
        Some(PathInclusion::IncludeAll) => CheckState::Checked,
        Some(PathInclusion::Exclude) => CheckState::Unchecked,
        None => match (has_staged, has_unstaged) {
            (true, false) => CheckState::Checked,
            (true, true) => CheckState::Partial,
            (false, _) => CheckState::Unchecked,
        },
    }
}

#[derive(Clone, Debug)]
struct MergedChange {
    path: PathBuf,
    previous_path: Option<PathBuf>,
    state: CheckState,
    display_kind: ChangeKind,
    is_untracked: bool,
    preferred_side: DiffSide,
    has_staged: bool,
}

impl MergedChange {
    fn from_pair(
        staged: Option<FileChange>,
        unstaged: Option<FileChange>,
        override_state: Option<PathInclusion>,
    ) -> Option<Self> {
        let primary = unstaged.as_ref().or(staged.as_ref())?;
        let path = primary.path.clone();
        let previous_path = staged
            .as_ref()
            .and_then(|f| f.previous_path.clone())
            .or_else(|| unstaged.as_ref().and_then(|f| f.previous_path.clone()));
        let is_untracked = staged.is_none()
            && unstaged
                .as_ref()
                .is_some_and(|f| matches!(f.kind, ChangeKind::Untracked));
        let is_conflicted = staged
            .as_ref()
            .is_some_and(|s| matches!(s.kind, ChangeKind::Conflicted(_)))
            || unstaged
                .as_ref()
                .is_some_and(|u| matches!(u.kind, ChangeKind::Conflicted(_)));
        let state = if is_conflicted {
            CheckState::Unchecked
        } else {
            effective_merged_check_state(staged.is_some(), unstaged.is_some(), override_state)
        };
        let display_kind = match (&staged, &unstaged) {
            (_, Some(u)) if matches!(u.kind, ChangeKind::Conflicted(_)) => u.kind.clone(),
            (Some(s), _) if matches!(s.kind, ChangeKind::Conflicted(_)) => s.kind.clone(),
            (Some(s), None) => s.kind.clone(),
            (_, Some(u)) => u.kind.clone(),
            (None, None) => return None,
        };
        let preferred_side = if unstaged.is_some() {
            DiffSide::Unstaged
        } else {
            DiffSide::Staged
        };
        Some(Self {
            path,
            previous_path,
            state,
            display_kind,
            is_untracked,
            preferred_side,
            has_staged: staged.is_some(),
        })
    }

    fn from_single(side: DiffSide, file: FileChange) -> Self {
        let is_untracked = side == DiffSide::Unstaged && matches!(file.kind, ChangeKind::Untracked);
        let state = match side {
            DiffSide::Staged => CheckState::Checked,
            DiffSide::Unstaged => CheckState::Unchecked,
        };
        let display_kind = file.kind.clone();
        let path = file.path.clone();
        let previous_path = file.previous_path.clone();
        Self {
            path,
            previous_path,
            state,
            display_kind,
            is_untracked,
            preferred_side: side,
            has_staged: side == DiffSide::Staged,
        }
    }
}

#[derive(Clone, Debug)]
enum CommitTreeRow {
    Group {
        kind: CommitGroupKind,
        collapse_key: String,
        end: usize,
        file_count: usize,
        state: CheckState,
    },
    Directory {
        group: CommitGroupKind,
        collapse_key: String,
        display_name: String,
        depth: usize,
        end: usize,
        file_count: usize,
        state: CheckState,
    },
    File {
        depth: usize,
        entry: MergedChange,
        show_parent_hint: bool,
    },
}

// Selection uses the complete tree. Folding only changes the indices sent to the list.
fn visible_rows(rows: &[CommitTreeRow], collapsed: &HashSet<String>) -> Vec<usize> {
    let mut visible = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        visible.push(i);
        i = match &rows[i] {
            CommitTreeRow::Group {
                collapse_key, end, ..
            }
            | CommitTreeRow::Directory {
                collapse_key, end, ..
            } if collapsed.contains(collapse_key) => *end,
            _ => i + 1,
        };
    }
    visible
}

fn working_row_target(
    rows: &[CommitTreeRow],
    visible: &[usize],
    current: Option<usize>,
    key: super::list_keys::Move,
    page: usize,
    scope: Range<usize>,
) -> Option<usize> {
    // Both open and closed directories occupy one keyboard stop.
    let local = current.and_then(|pos| pos.checked_sub(scope.start));
    key.selectable(local, scope.len(), page, |pos| {
        !matches!(
            rows[visible[scope.start + pos]],
            CommitTreeRow::Group { .. }
        )
    })
    .map(|pos| scope.start + pos)
}

fn working_folder_at<'a>(
    rows: &'a [CommitTreeRow],
    visible: &[usize],
    pos: usize,
) -> Option<(usize, &'a str)> {
    let index = visible[pos];
    match &rows[index] {
        CommitTreeRow::Directory { collapse_key, .. } => Some((pos, collapse_key)),
        CommitTreeRow::File { depth, .. } if *depth > 1 => visible[..pos]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(p, &i)| match &rows[i] {
                CommitTreeRow::Directory {
                    end, collapse_key, ..
                } if *end > index => Some((p, collapse_key.as_str())),
                _ => None,
            }),
        _ => None,
    }
}

fn split_file_lists(rows: &[CommitTreeRow]) -> [Range<usize>; 2] {
    let start_staged = rows.partition_point(|row| match row {
        CommitTreeRow::Group { kind, .. } => *kind == CommitGroupKind::Unstaged,
        CommitTreeRow::Directory { group, .. } => *group == CommitGroupKind::Unstaged,
        CommitTreeRow::File { entry, .. } => entry.preferred_side == DiffSide::Unstaged,
    });
    [0..start_staged, start_staged..rows.len()]
}

fn visible_file_lists(rows: &[CommitTreeRow], visible: &[usize]) -> [Range<usize>; 2] {
    let split = split_file_lists(rows)[1].start;
    let staged = visible.partition_point(|&i| i < split);
    [0..staged, staged..visible.len()]
}

#[derive(Default)]
struct DirNode {
    stats: (usize, usize, usize),
    dirs: BTreeMap<String, DirNode>,
    files: Vec<MergedChange>,
}

impl DirNode {
    fn insert(&mut self, components: &[String], entry: MergedChange) {
        // Accumulate subtree counts on insertion. Expanding a group never
        // rescans all descendants just to draw each ancestor's checkbox.
        let mut node = self;
        for (level, name) in components.iter().enumerate() {
            let (total, checked, partial) = &mut node.stats;
            *total += 1;
            *checked += usize::from(entry.state == CheckState::Checked);
            *partial += usize::from(entry.state == CheckState::Partial);
            if level == 64 {
                node = node.dirs.entry(components[level..].join("/")).or_default();
                break;
            }
            node = node.dirs.entry(name.clone()).or_default();
        }
        node.stats.0 += 1;
        node.stats.1 += usize::from(entry.state == CheckState::Checked);
        node.stats.2 += usize::from(entry.state == CheckState::Partial);
        node.files.push(entry);
    }

    fn flatten(
        self,
        group: CommitGroupKind,
        prefix: &str,
        depth: usize,
        rows: &mut Vec<CommitTreeRow>,
    ) {
        for (name, child) in self.dirs {
            // Compact middle single-child directories (e.g. `部署运维/测试环境/releases`)
            let mut label = name;
            let mut current = child;
            while current.files.is_empty() && current.dirs.len() == 1 {
                let (sub_name, sub_node) = current.dirs.pop_first().unwrap();
                label.push('/');
                label.push_str(&sub_name);
                current = sub_node;
            }
            let full_path = if prefix.is_empty() {
                label.clone()
            } else {
                format!("{prefix}/{label}")
            };
            let collapse_key = format!("d:{}:{full_path}", group.key());
            let start = rows.len();
            let (total, checked, partial) = current.stats;
            let state = combine_check_state(total, checked, partial);
            rows.push(CommitTreeRow::Directory {
                group,
                collapse_key,
                display_name: label,
                depth,
                end: 0,
                file_count: total,
                state,
            });
            current.flatten(group, &full_path, depth + 1, rows);
            let next = rows.len();
            if let CommitTreeRow::Directory { end, .. } = &mut rows[start] {
                *end = next;
            }
        }
        for file in self.files {
            rows.push(CommitTreeRow::File {
                depth,
                entry: file,
                show_parent_hint: false,
            });
        }
    }
}

fn selection_count_label(selected: usize, total: usize) -> String {
    let count = commit_file_count_suffix(total);
    if selected == 0 {
        count
    } else {
        format!("{selected} / {count}")
    }
}

fn combine_check_state(total: usize, checked: usize, partial: usize) -> CheckState {
    if total == 0 || (checked == 0 && partial == 0) {
        CheckState::Unchecked
    } else if checked == total && partial == 0 {
        CheckState::Checked
    } else {
        CheckState::Partial
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct WorkingFilter {
    path: String,
    kind: Option<ChangeKind>,
}

impl WorkingFilter {
    pub(super) fn active(&self) -> bool {
        !self.path.is_empty() || self.kind.is_some()
    }

    fn includes(
        &self,
        snapshot: &ChangesSnapshot,
        side: DiffSide,
        path: &Path,
        split: bool,
    ) -> bool {
        let find = |files: &[FileChange]| files.iter().find(|f| f.path == path).cloned();
        let entry = if split {
            let files = match side {
                DiffSide::Staged => &snapshot.staged,
                DiffSide::Unstaged => &snapshot.unstaged,
            };
            find(files).map(|file| MergedChange::from_single(side, file))
        } else {
            MergedChange::from_pair(find(&snapshot.staged), find(&snapshot.unstaged), None)
        };
        entry.is_some_and(|entry| self.matches(&entry))
    }

    fn matches(&self, entry: &MergedChange) -> bool {
        self.kind.as_ref().is_none_or(|k| {
            std::mem::discriminant(k) == std::mem::discriminant(&entry.display_kind)
        }) && (self.path.is_empty()
            || entry
                .path
                .to_string_lossy()
                .replace('\\', "/")
                .to_lowercase()
                .contains(&self.path))
    }

    fn label(&self) -> String {
        self.kind.as_ref().map_or_else(
            || tr!(WORKFLOW_ALL_STATES).to_owned(),
            |kind| change_status(kind).1,
        )
    }
}

fn build_commit_tree_rows(
    snapshot: &ChangesSnapshot,
    staging_view: bool,
    group_by_dir: bool,
    overrides: Option<&BTreeMap<PathBuf, PathInclusion>>,
    filter: &WorkingFilter,
) -> (Vec<CommitTreeRow>, CommitTreeStats) {
    let mut rows = Vec::new();
    let mut stats = CommitTreeStats::default();
    let groups: Vec<(CommitGroupKind, Vec<MergedChange>)> = if staging_view {
        let staged: Vec<MergedChange> = snapshot
            .staged
            .iter()
            .cloned()
            .map(|f| MergedChange::from_single(DiffSide::Staged, f))
            .collect();
        let unstaged: Vec<MergedChange> = snapshot
            .unstaged
            .iter()
            .cloned()
            .map(|f| MergedChange::from_single(DiffSide::Unstaged, f))
            .collect();
        stats.checked_count = snapshot.staged.len();
        stats.checked_non_conflicted_count = snapshot
            .staged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .count();
        vec![
            (CommitGroupKind::Unstaged, unstaged),
            (CommitGroupKind::Staged, staged),
        ]
    } else {
        let mut by_path: BTreeMap<PathBuf, (Option<FileChange>, Option<FileChange>)> =
            BTreeMap::new();
        for f in &snapshot.staged {
            by_path.entry(f.path.clone()).or_default().0 = Some(f.clone());
        }
        for f in &snapshot.unstaged {
            by_path.entry(f.path.clone()).or_default().1 = Some(f.clone());
        }
        let mut changes = Vec::new();
        let mut unversioned = Vec::new();
        for (path, (staged, unstaged)) in by_path {
            let ov = overrides.and_then(|map| map.get(&path).copied());
            if let Some(entry) = MergedChange::from_pair(staged, unstaged, ov) {
                if matches!(entry.state, CheckState::Checked | CheckState::Partial) {
                    stats.checked_count += 1;
                    if entry.state == CheckState::Partial {
                        stats.partial_count += 1;
                    }
                    if !matches!(entry.display_kind, ChangeKind::Conflicted(_)) {
                        stats.checked_non_conflicted_count += 1;
                    }
                }
                if entry.is_untracked {
                    unversioned.push(entry);
                } else {
                    changes.push(entry);
                }
            }
        }
        let mut out = Vec::new();
        if !changes.is_empty() {
            out.push((CommitGroupKind::Changes, changes));
        }
        if !unversioned.is_empty() {
            out.push((CommitGroupKind::Unversioned, unversioned));
        }
        out
    };

    // Filtering scopes row actions but never changes the actual commit contents.
    for (kind, mut entries) in groups {
        if filter.active() {
            entries.retain(|entry| filter.matches(entry));
            if !staging_view && entries.is_empty() {
                continue;
            }
        }
        let total = entries.len();
        let checked = entries
            .iter()
            .filter(|e| e.state == CheckState::Checked)
            .count();
        let partial = entries
            .iter()
            .filter(|e| e.state == CheckState::Partial)
            .count();
        let state = combine_check_state(total, checked, partial);
        let group_key = kind.key().to_owned();
        let start = rows.len();

        rows.push(CommitTreeRow::Group {
            kind,
            collapse_key: group_key,
            end: start + 1,
            file_count: total,
            state,
        });
        if entries.is_empty() {
            continue;
        }

        let base_depth = 1;

        if group_by_dir {
            let mut root = DirNode::default();
            for entry in entries {
                let parts: Vec<String> = entry
                    .path
                    .parent()
                    .map(|p| {
                        p.components()
                            .map(|c| c.as_os_str().to_string_lossy().into_owned())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                root.insert(&parts, entry);
            }
            root.flatten(kind, "", base_depth, &mut rows);
        } else {
            for entry in entries {
                rows.push(CommitTreeRow::File {
                    depth: base_depth,
                    entry,
                    show_parent_hint: true,
                });
            }
        }
        let next = rows.len();
        if let CommitTreeRow::Group { end, .. } = &mut rows[start] {
            *end = next;
        }
    }

    (rows, stats)
}

#[derive(Clone)]
pub(super) enum WorkingChangeMenuTarget {
    Selection(Rc<WorkingSelection>),
    File {
        snapshot: Arc<ChangesSnapshot>,
        submenu: Option<super::overlay::MenuSubmenu>,
        side: DiffSide,
        path: PathBuf,
        check_state: Option<CheckState>,
    },
    Group {
        title: String,
        paths: Vec<PathBuf>,
        state: CheckState,
        all_untracked: bool,
    },
}

#[derive(Default)]
struct CommitTreeCache {
    build: Option<gpui::Task<()>>,
    snapshot: Option<Weak<ChangesSnapshot>>,
    staging_view: bool,
    group_by_dir: bool,
    visible: Option<Rc<Vec<usize>>>,
    inclusion_version: u64,
    rows: Option<Arc<Vec<CommitTreeRow>>>,
    matches: Option<Rc<Vec<usize>>>,
    stats: CommitTreeStats,
}

const MAX_WORKING_UNDO_TOTAL_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct DailyUi {
    pub(super) filter: WorkingFilter,
    worktree: Option<WorktreeTarget>,
    drafts: BTreeMap<(WorktreeId, u64), Entity<TextField>>,
    recent_messages: Vec<String>,
    last_commit: Option<u64>,
    pub(super) amend: Option<super::commit_dialog::AmendDraft>,
    pub(super) amend_check: Option<super::commit_dialog::AmendCheck>,
    selected_hunks: BTreeSet<usize>,
    pub(super) collapsed: HashSet<String>,
    pub(super) before_filter: Option<HashSet<String>>,
    inclusion_overrides: BTreeMap<(WorktreeId, u64), BTreeMap<PathBuf, PathInclusion>>,
    inclusion_version: u64,
    last_pruned_snapshot: Option<Weak<ChangesSnapshot>>,
    tree_cache: std::cell::RefCell<CommitTreeCache>,
    line_counts: std::cell::RefCell<line_counts::Cache>,
    file_selection: Option<Rc<WorkingSelection>>,
    cleared_selection: Option<Weak<ChangesSnapshot>>,
    pub(super) files_scroll: UniformListScrollHandle,
    pub(super) split_files_scroll: [UniformListScrollHandle; 2],
    patch_scroll: UniformListScrollHandle,
    patch: Option<WorkingPatch>,
    patch_loader: super::history::PatchLoader,
    pub(super) review_loader: super::history::PatchLoader,
    hold: Option<(u64, gpui::Task<()>)>,
    diff_block_idx: usize,
    applying_block: bool,
    local_undo_target: Option<(WorktreeTarget, PathBuf)>,
    local_undo_stack: Vec<Option<Vec<u8>>>,
    pub(super) draft_height: Pixels,
    pub(super) compact_composer_open: bool,
    pub(super) review_patch: Option<(u64, Rc<ParsedPatch>)>,
    pub(super) review_scroll: UniformListScrollHandle,
}

impl DailyUi {
    pub(super) fn rehighlight_patches(
        &self,
    ) -> (
        Option<super::history::DiffSyntaxJob>,
        Option<(Rc<ParsedPatch>, super::history::DiffSyntaxJob)>,
    ) {
        let working_job = self
            .patch
            .as_ref()
            .and_then(|p| p.patch.prepare_rehighlight());
        let review_job = self.review_patch.as_ref().and_then(|(_, p)| {
            let job = p.prepare_rehighlight()?;
            Some((p.clone(), job))
        });
        (working_job, review_job)
    }

    pub(super) fn working_patch_ref(&self) -> Option<&ParsedPatch> {
        self.patch.as_ref().map(|p| p.patch.as_ref())
    }

    #[cfg(all(test, windows))]
    pub(super) fn has_scrollable_diff_layout(&self) -> bool {
        let scroll = self.patch_scroll.0.borrow();
        scroll.base_handle.bounds().size.height > px(0.)
            && scroll.base_handle.max_offset().y > px(0.)
    }

    pub(super) fn working_patch_rc(&self) -> Option<Rc<ParsedPatch>> {
        self.patch.as_ref().map(|p| p.patch.clone())
    }
}

impl Default for DailyUi {
    fn default() -> Self {
        Self {
            worktree: None,
            filter: WorkingFilter::default(),
            drafts: BTreeMap::new(),
            recent_messages: Vec::new(),
            last_commit: None,
            amend: None,
            amend_check: None,
            selected_hunks: BTreeSet::new(),
            collapsed: HashSet::new(),
            before_filter: None,
            inclusion_overrides: BTreeMap::new(),
            inclusion_version: 0,
            last_pruned_snapshot: None,
            tree_cache: std::cell::RefCell::new(CommitTreeCache::default()),
            line_counts: Default::default(),
            file_selection: None,
            cleared_selection: None,
            files_scroll: UniformListScrollHandle::new(),
            split_files_scroll: Default::default(),
            patch_scroll: UniformListScrollHandle::new(),
            patch: None,
            patch_loader: Default::default(),
            review_loader: Default::default(),
            hold: None,
            diff_block_idx: 0,
            applying_block: false,
            local_undo_target: None,
            local_undo_stack: Vec::new(),
            draft_height: px(f32::from(DEFAULT_COMMIT_DRAFT_HEIGHT)),
            compact_composer_open: false,
            review_patch: None,
            review_scroll: UniformListScrollHandle::new(),
        }
    }
}

struct WorkingPatch {
    diff: Arc<ChangeDiff>,
    patch: Rc<ParsedPatch>,
    applicable: bool,
    headers: BTreeMap<usize, usize>,
    split_headers: BTreeMap<usize, usize>,
}

impl WorkingPatch {
    fn mode(&self, split: bool) -> DiffRulerMode {
        if !split {
            DiffRulerMode::Unified
        } else if self.diff.full_context {
            DiffRulerMode::SplitVisible
        } else {
            DiffRulerMode::SplitAll
        }
    }

    fn from_prepared(
        diff: Arc<ChangeDiff>,
        data: super::history::PatchData,
    ) -> (Self, Option<super::history::DiffSyntaxJob>) {
        let (patch, job) = data.finish();
        let applicable = diff_apply::is_diff_applicable(&diff.text);
        let mut hunks = diff.hunks.iter();
        let mut headers = BTreeMap::new();
        for (index, line) in patch.lines.iter().enumerate() {
            if line.text.starts_with("@@ ")
                && let Some(hunk) = hunks.next()
            {
                headers.insert(index, hunk.id);
            }
        }
        let mut split_headers = BTreeMap::new();
        for (index, row) in patch.split_rows.iter().enumerate() {
            if let SplitDiffRow::Banner {
                hunk_order: Some(order),
                ..
            } = row
                && let Some(hunk) = diff.hunks.get(*order)
            {
                split_headers.insert(index, hunk.id);
            }
        }
        (
            Self {
                diff,
                patch: Rc::new(patch),
                applicable,
                headers,
                split_headers,
            },
            job,
        )
    }
}

impl DesktopView {
    fn working_ignore_whitespace_banner(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = theme();
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(rems(1.))
            .py(px(5.))
            .bg(rgb(t.diff_hunk_bg))
            .border_b_1()
            .border_color(rgb(t.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .flex_1()
                    .child(icon_sized(Icon::Compare, t.warning, 13.))
                    .child(
                        elide(tr!(COMMIT_IGNORE_WHITESPACE_ACTIVE_ONLY_WHOLE_FILE_STAGE))
                            .text_size(px(11.5))
                            .text_color(rgb(t.text)),
                    ),
            )
            .child(
                command_button(
                    if id == "fs-working-ignore-ws-banner" {
                        "fs-working-disable-ignore-ws"
                    } else {
                        "working-disable-ignore-ws"
                    },
                    tr!(COMMIT_SHOW_WHITESPACE_DIFFS),
                    false,
                    true,
                )
                .h(px(22.))
                .text_size(px(11.))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.set_diff_ignore_whitespace(false, cx);
                })),
            )
    }

    pub(super) fn commit_options(&self) -> CommitOptions {
        CommitOptions {
            sign_off: self.commit_sign_off,
            no_verify: self.commit_no_verify,
        }
    }

    pub(super) fn sync_commit_draft_height(&mut self, cx: &mut Context<Self>) {
        let height = Some(self.daily_ui.draft_height);
        for draft in self.daily_ui.drafts.values() {
            draft.update(cx, |field, cx| field.set_height(height, cx));
        }
    }

    pub(super) fn active_worktree(&self) -> Option<&WorktreeTarget> {
        self.workspace.active_target()
    }

    pub(super) fn daily_can_write(&self) -> bool {
        self.active_git_ready()
            && self
                .workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
                .is_some_and(|repo| {
                    !repo.fetching
                        && !self.workspace.writing(repo.target.id)
                        && !self.workspace.daily.preparing
                })
    }

    pub(super) fn dispatch_daily(&mut self, action: DailyAction, cx: &mut Context<Self>) {
        if matches!(
            action,
            DailyAction::OpenChange { .. } | DailyAction::CloseChange
        ) {
            self.daily_ui.file_selection = None;
            self.daily_ui.cleared_selection = None;
        }
        self.dispatch(Action::Daily(action), cx);
    }

    pub(super) fn sync_daily_view(&mut self, cx: &mut Context<Self>) {
        self.sync_commit_amend(cx);
        if self.current_file_selection().is_none() {
            self.daily_ui.file_selection = None;
        }
        if self.workspace.daily.display_changes().is_none() {
            *self.daily_ui.tree_cache.get_mut() = CommitTreeCache::default();
        }
        let worktree = self.active_worktree().cloned();
        if self.daily_ui.worktree != worktree
            || self.workspace.daily.changes.is_none()
            || self.workspace.panel != Panel::Commit
            || !self.commit_staging_view
        {
            *self.daily_ui.line_counts.get_mut() = Default::default();
        }
        if self.daily_ui.worktree != worktree {
            self.daily_ui.worktree = worktree;
            self.daily_ui.amend = None;
            self.pending_push_commit = None;
            self.daily_ui.collapsed.clear();
            self.daily_ui.before_filter = None;
            self.daily_ui.tree_cache.get_mut().visible = None;
            self.daily_ui.files_scroll = UniformListScrollHandle::new();
            self.daily_ui.split_files_scroll = Default::default();
            self.daily_ui.local_undo_target = None;
            self.daily_ui.local_undo_stack.clear();
            self.daily_ui.applying_block = false;
        }
        let workspace = &self.workspace;
        self.daily_ui
            .drafts
            .retain(|(id, revision), _| is_valid_daily_key(workspace, *id, *revision));
        self.daily_ui
            .inclusion_overrides
            .retain(|(id, revision), _| is_valid_daily_key(workspace, *id, *revision));
        if let Some(receipt) = &self.workspace.last_commit
            && self.daily_ui.last_commit != Some(receipt.id)
        {
            self.daily_ui.last_commit = Some(receipt.id);
            if self.active_worktree() == Some(&receipt.worktree) {
                // A rejected hook leaves the draft and Amend mode intact for retry.
                self.daily_ui.amend = None;
            }
            let receipt_key = draft_key(&receipt.worktree);
            if let Some(map) = self.daily_ui.inclusion_overrides.get_mut(&receipt_key) {
                let before = map.len();
                map.retain(|_, inclusion| *inclusion == PathInclusion::Exclude);
                let changed = map.len() != before;
                if map.is_empty() {
                    self.daily_ui.inclusion_overrides.remove(&receipt_key);
                }
                if changed {
                    self.daily_ui.inclusion_version =
                        self.daily_ui.inclusion_version.wrapping_add(1);
                }
            }
            let committed_msg = receipt.message.trim().to_owned();
            if !committed_msg.is_empty() {
                self.daily_ui
                    .recent_messages
                    .retain(|m| m != &committed_msg);
                self.daily_ui.recent_messages.insert(0, committed_msg);
                self.daily_ui.recent_messages.truncate(15);
            }
            if let Some(draft) = self.daily_ui.drafts.get(&draft_key(&receipt.worktree))
                && draft.read(cx).text() == receipt.message
            {
                draft.update(cx, TextField::reset);
            }
            if let Some(pending_target) = self.pending_push_commit.take()
                && pending_target == receipt.worktree
                && self.active_worktree() == Some(&pending_target)
            {
                self.overlay = Some(Overlay::Dialog(Dialog::GitReview {
                    kind: ReviewDialog::Push {
                        force_with_lease: false,
                        up_to: None,
                        branch_ref: None,
                    },
                    target: pending_target.clone(),
                }));
                self.workspace
                    .dispatch(Action::Daily(DailyAction::PrepareRemote {
                        target: pending_target,
                        kind: RemoteOperation::Push,
                        branch_ref: None,
                    }));
            }
        }
        if let Some(target) = &self.pending_push_commit
            && !self.workspace.writing(target.id)
            && self.workspace.daily.error.is_some()
        {
            self.pending_push_commit = None;
        }
        if let Some((pending_target, expected_ref)) = self.pending_pull_after_switch.clone() {
            let stale_or_failed = self.active_worktree() != Some(&pending_target)
                || self.workspace.daily.error.is_some();
            if stale_or_failed {
                self.pending_pull_after_switch = None;
            } else if !self.workspace.writing(pending_target.id)
                && self.workspace.daily.checkout.is_none()
                && let Some(snap) = self.active_branch_snapshot()
            {
                self.pending_pull_after_switch = None;
                if self.overlay.is_none() && snap.branch_ref() == Some(expected_ref.as_os_str()) {
                    self.remote_details_expanded = false;
                    self.overlay = Some(Overlay::Dialog(Dialog::GitReview {
                        kind: ReviewDialog::Pull {
                            strategy: self.repository_pull_strategy(),
                            branch_ref: None,
                        },
                        target: pending_target.clone(),
                    }));
                    self.workspace
                        .dispatch(Action::Daily(DailyAction::PrepareRemote {
                            target: pending_target,
                            kind: RemoteOperation::Pull,
                            branch_ref: None,
                        }));
                }
            }
        }
        if self.workspace.panel == Panel::Commit
            && let Some(worktree) = &self.daily_ui.worktree
        {
            let draft_height = self.daily_ui.draft_height;
            self.daily_ui
                .drafts
                .entry(draft_key(worktree))
                .or_insert_with(|| {
                    let draft = cx.new(|cx| {
                        let mut field = TextField::multiline(msg::COMMIT_MESSAGE_PLACEHOLDER, cx);
                        field.set_height(Some(draft_height), cx);
                        field
                    });
                    cx.subscribe(&draft, |view, field, _: &text_field::Changed, cx| {
                        #[cfg(windows)]
                        view.schedule_spelling(&field, cx);
                        if view.draft() == Some(&field) && !field.read(cx).text().is_empty() {
                            view.retain_active_tab();
                        }
                        cx.notify();
                    })
                    .detach();
                    draft
                });
        }
        // A refresh can change a file's status while its tab is inactive.
        if self.daily_ui.filter.active()
            && let Some(snapshot) = self.workspace.daily.changes.as_ref()
            && self
                .daily_ui
                .last_pruned_snapshot
                .as_ref()
                .is_none_or(|old| !old.ptr_eq(&Arc::downgrade(snapshot)))
            && let Some((side, path)) = &self.workspace.daily.selection
            && !self
                .daily_ui
                .filter
                .includes(snapshot, *side, path, self.commit_staging_view)
        {
            self.workspace
                .dispatch(Action::Daily(DailyAction::CloseChange));
        }
        let request = self.workspace.daily.preview_request();
        let diff = self.workspace.daily.display_diff();
        let holding = self.workspace.daily.diff_loading
            && diff.is_none()
            && self
                .daily_ui
                .patch
                .as_ref()
                .is_some_and(|p| Some(&p.diff.worktree) == self.active_worktree());
        if !holding {
            self.daily_ui.hold = None;
        } else if self
            .daily_ui
            .hold
            .as_ref()
            .is_none_or(|(id, _)| *id != request)
        {
            // The previous patch and its own header stay paired for a short
            // transition. The model has already invalidated its write token.
            self.daily_ui.hold = Some((
                request,
                cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(160))
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        if view.workspace.daily.preview_request() == request
                            && view.workspace.daily.diff_loading
                        {
                            view.daily_ui.patch = None;
                            view.sync_daily_view(cx);
                            cx.notify();
                        }
                    });
                }),
            ));
        }
        if diff.is_none() {
            self.daily_ui.patch_loader.cancel();
        }
        let previous = self.daily_ui.patch.as_ref().map(|patch| &patch.diff);
        let current_tab = githalo::code_style::tab_size();
        let tab_stale = self
            .daily_ui
            .patch
            .as_ref()
            .is_some_and(|patch| patch.patch.tab_size != current_tab);
        if !holding && (!same_arc(previous, diff) || tab_stale) {
            let same_file_and_side = match (previous, diff) {
                (Some(prev), Some(next)) => {
                    prev.worktree == next.worktree
                        && prev.side == next.side
                        && prev.file.path == next.file.path
                }
                _ => false,
            };
            if let Some(diff) = diff.cloned() {
                let data = self.daily_ui.patch_loader.prepare(
                    request,
                    &diff,
                    |d| &d.text,
                    Some(&diff.file.path),
                    DesktopView::sync_daily_view,
                    cx,
                );
                self.daily_ui.patch = data.map(|data| {
                    let (working, job) = WorkingPatch::from_prepared(diff, data);
                    self.schedule_patch_highlight(&working.patch, job, cx);
                    working
                });
            } else {
                self.daily_ui.patch = None;
            }
            self.daily_ui.selected_hunks.clear();
            if !same_file_and_side && !tab_stale {
                self.daily_ui.diff_block_idx = 0;
                self.daily_ui.patch_scroll = UniformListScrollHandle::new();
            }
            // Clear undo stack when switching to a different file or repository.
            if let Some((undo_wt, undo_path)) = &self.daily_ui.local_undo_target {
                let matches_current = self
                    .workspace
                    .daily
                    .selection
                    .as_ref()
                    .is_some_and(|(_, sel_path)| sel_path == undo_path)
                    && self.active_worktree() == Some(undo_wt);
                if !matches_current {
                    self.daily_ui.local_undo_target = None;
                    self.daily_ui.local_undo_stack.clear();
                }
            }
        }
        let review = self.workspace.daily.review.as_ref();
        if !matches!(review.map(|r| &r.kind), Some(ReviewKind::Commit { .. })) {
            self.daily_ui.review_loader.cancel();
        }
        let review_stale = match (self.daily_ui.review_patch.as_ref(), review) {
            (Some((id, patch)), Some(rev)) => *id != rev.id || patch.tab_size != current_tab,
            (None, Some(rev)) => matches!(rev.kind, ReviewKind::Commit { .. }),
            (Some(_), None) => true,
            (None, None) => false,
        };
        if review_stale {
            self.daily_ui.review_scroll = UniformListScrollHandle::new();
            self.daily_ui.review_patch = review.cloned().and_then(|review| match &review.kind {
                ReviewKind::Commit { preview, .. } => {
                    let data = self.daily_ui.review_loader.prepare(
                        review.id,
                        preview,
                        |p| &p.text,
                        None,
                        DesktopView::sync_daily_view,
                        cx,
                    )?;
                    let (patch, job) = data.finish();
                    let patch = Rc::new(patch);
                    self.schedule_patch_highlight(&patch, job, cx);
                    Some((review.id, patch))
                }
                ReviewKind::Remote(_) => None,
            });
        }
        if let Some(snapshot) = self.workspace.daily.changes.clone() {
            let already_pruned = self
                .daily_ui
                .last_pruned_snapshot
                .as_ref()
                .is_some_and(|prev| prev.ptr_eq(&Arc::downgrade(&snapshot)));
            if !already_pruned {
                self.daily_ui.last_pruned_snapshot = Some(Arc::downgrade(&snapshot));
                self.prune_inclusion_overrides(&snapshot);
            }
        } else {
            self.daily_ui.last_pruned_snapshot = None;
        }
        self.apply_pending_fullscreen_scroll(FullscreenDiffSource::Working);
    }

    pub(super) fn scroll_fullscreen_working_diff_to_line(&mut self, target_line: usize) {
        if self.workspace.daily.diff_loading {
            return;
        }
        if let Some(patch) = self.daily_ui.patch.as_ref()
            && let Some(row) = patch.patch.row_for_new_line(
                target_line,
                self.diff_side_by_side,
                self.workspace.daily.diff_full_context,
            )
        {
            self.daily_ui
                .patch_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
            self.fullscreen_pending_line = None;
        }
    }

    fn prune_inclusion_overrides(&mut self, snapshot: &ChangesSnapshot) {
        let key = draft_key(&snapshot.worktree);
        let Some(map) = self.daily_ui.inclusion_overrides.get_mut(&key) else {
            return;
        };
        let staged_clean: HashSet<&Path> = snapshot
            .staged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let unstaged_clean: HashSet<&Path> = snapshot
            .unstaged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let conflicted: HashSet<&Path> = snapshot
            .staged
            .iter()
            .chain(snapshot.unstaged.iter())
            .filter(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let before = map.len();
        map.retain(|path, inclusion| {
            let p = path.as_path();
            if conflicted.contains(p) {
                return false;
            }
            let in_staged = staged_clean.contains(p);
            let in_unstaged = unstaged_clean.contains(p);
            if !in_staged && !in_unstaged {
                return false;
            }
            match inclusion {
                // 已完全进入真实 Index，覆盖已无必要
                PathInclusion::IncludeAll => !(in_staged && !in_unstaged),
                // 已不在 Index 中，恢复默认未勾选即可
                PathInclusion::Exclude => in_staged,
            }
        });
        let changed = map.len() != before;
        if map.is_empty() {
            self.daily_ui.inclusion_overrides.remove(&key);
        }
        if changed {
            self.daily_ui.inclusion_version = self.daily_ui.inclusion_version.wrapping_add(1);
        }
    }

    fn clear_inclusion_overrides(&mut self, key: (WorktreeId, u64), paths: &[PathBuf]) {
        let Some(map) = self.daily_ui.inclusion_overrides.get_mut(&key) else {
            return;
        };
        let mut changed = false;
        for path in paths {
            if map.remove(path).is_some() {
                changed = true;
            }
        }
        if map.is_empty() {
            self.daily_ui.inclusion_overrides.remove(&key);
        }
        if changed {
            self.daily_ui.inclusion_version = self.daily_ui.inclusion_version.wrapping_add(1);
        }
    }

    /// 0 ms 纯 UI 切换合并列表下的提交勾选状态，不立即改写 Git Index。
    fn toggle_merged_inclusion(
        &mut self,
        snapshot: &ChangesSnapshot,
        paths: &[PathBuf],
        current_state: CheckState,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        self.retain_active_tab();
        let key = draft_key(&snapshot.worktree);
        let staged_set: HashSet<&Path> = snapshot
            .staged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let unstaged_set: HashSet<&Path> = snapshot
            .unstaged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let conflicted_set: HashSet<&Path> = snapshot
            .staged
            .iter()
            .chain(snapshot.unstaged.iter())
            .filter(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();

        let map = self.daily_ui.inclusion_overrides.entry(key).or_default();
        let mut changed = false;
        let check_target = current_state != CheckState::Checked;
        for path in paths {
            let p = path.as_path();
            if conflicted_set.contains(p) {
                continue;
            }
            let in_staged = staged_set.contains(p);
            let in_unstaged = unstaged_set.contains(p);
            if !in_staged && !in_unstaged {
                continue;
            }
            let desired = if check_target {
                if in_staged && !in_unstaged {
                    None
                } else {
                    Some(PathInclusion::IncludeAll)
                }
            } else if in_staged {
                Some(PathInclusion::Exclude)
            } else {
                None
            };
            match desired {
                Some(val) => {
                    if map.insert(path.clone(), val) != Some(val) {
                        changed = true;
                    }
                }
                None => {
                    if map.remove(path).is_some() {
                        changed = true;
                    }
                }
            }
        }
        if map.is_empty() {
            self.daily_ui.inclusion_overrides.remove(&key);
        }
        if changed {
            self.daily_ui.inclusion_version = self.daily_ui.inclusion_version.wrapping_add(1);
            cx.notify();
        }
    }

    // Section commands operate on all eligible entries on one side of the index.
    // Explicit multi-selections instead require every selected file to be eligible.
    fn dispatch_stage_all(
        &mut self,
        snapshot: Arc<ChangesSnapshot>,
        mut paths: Vec<PathBuf>,
        stage: bool,
        cx: &mut Context<Self>,
    ) {
        let files = if stage {
            &snapshot.unstaged
        } else {
            &snapshot.staged
        };
        let eligible: HashSet<_> = files
            .iter()
            .filter(|file| !matches!(file.kind, ChangeKind::Conflicted(_)))
            .map(|file| &file.path)
            .collect();
        paths.retain(|p| eligible.contains(p));
        self.dispatch_stage_action(snapshot, paths, stage, cx);
    }

    pub(super) fn dispatch_stage_action(
        &mut self,
        snapshot: Arc<ChangesSnapshot>,
        paths: Vec<PathBuf>,
        stage: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.files_ready()
            || !self.daily_can_write()
            || !same_arc(self.workspace.daily.changes.as_ref(), Some(&snapshot))
            || paths.is_empty()
        {
            return;
        }
        self.retain_active_tab();
        self.clear_inclusion_overrides(draft_key(&snapshot.worktree), &paths);
        let action = if stage {
            DailyAction::BatchStage { snapshot, paths }
        } else {
            DailyAction::BatchUnstage { snapshot, paths }
        };
        self.dispatch_daily(action, cx);
    }

    fn collect_checked_commit_scope(
        &self,
        snapshot: &ChangesSnapshot,
    ) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut by_path: BTreeMap<&Path, (bool, bool)> = BTreeMap::new();
        for f in &snapshot.staged {
            if !matches!(f.kind, ChangeKind::Conflicted(_)) {
                by_path.entry(f.path.as_path()).or_default().0 = true;
            }
        }
        for f in &snapshot.unstaged {
            if !matches!(f.kind, ChangeKind::Conflicted(_)) {
                by_path.entry(f.path.as_path()).or_default().1 = true;
            }
        }
        let conflicted: HashSet<&Path> = snapshot
            .staged
            .iter()
            .chain(snapshot.unstaged.iter())
            .filter(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let overrides = self
            .daily_ui
            .inclusion_overrides
            .get(&draft_key(&snapshot.worktree));
        let mut include_full = Vec::new();
        let mut include_staged_only = Vec::new();
        for (path, (has_staged, has_unstaged)) in by_path {
            if conflicted.contains(path) {
                continue;
            }
            let ov = overrides.and_then(|map| map.get(path).copied());
            match effective_merged_check_state(has_staged, has_unstaged, ov) {
                CheckState::Checked => include_full.push(path.to_path_buf()),
                CheckState::Partial => include_staged_only.push(path.to_path_buf()),
                CheckState::Unchecked => {}
            }
        }
        (include_full, include_staged_only)
    }

    pub(super) fn has_repo_draft(&self, target: &WorktreeTarget, cx: &gpui::App) -> bool {
        self.daily_ui
            .drafts
            .get(&draft_key(target))
            .is_some_and(|d| !d.read(cx).text().is_empty())
    }

    #[cfg(windows)]
    pub(super) fn refresh_spelling(&self, cx: &mut Context<Self>) {
        for draft in self.daily_ui.drafts.values() {
            self.schedule_spelling(draft, cx);
        }
    }

    pub(super) fn draft(&self) -> Option<&Entity<TextField>> {
        self.active_worktree()
            .and_then(|worktree| self.daily_ui.drafts.get(&draft_key(worktree)))
    }

    fn draft_ready(&self, cx: &Context<Self>) -> bool {
        self.draft().is_some_and(|draft| {
            let draft = draft.read(cx);
            !draft.is_composing() && !draft.text().trim().is_empty()
        })
    }

    pub(super) fn commit_request_ready(&self, cx: &Context<Self>) -> bool {
        self.daily_can_write()
            && !self.workspace.daily.changes_loading
            && !self.workspace.daily.awaiting_validation()
            && !self.has_ongoing_operation()
            && self.draft_ready(cx)
            && self
                .workspace
                .daily
                .changes
                .as_ref()
                .is_some_and(|snapshot| {
                    Some(&snapshot.worktree) == self.active_worktree()
                        && snapshot
                            .staged
                            .iter()
                            .chain(&snapshot.unstaged)
                            .all(|file| !matches!(file.kind, ChangeKind::Conflicted(_)))
                })
    }

    fn trigger_primary_commit(
        &mut self,
        push_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.daily_ui.tree_cache.borrow().build.is_some() {
            return;
        }
        let Some(snapshot) = self.workspace.daily.changes.as_ref() else {
            return;
        };
        let scope = if self.commit_staging_view {
            CommitScope::AllStaged
        } else {
            let (include_full, include_staged_only) = self.collect_checked_commit_scope(snapshot);
            CommitScope::CheckedPaths {
                include_full,
                include_staged_only,
            }
        };
        let amend = if let Some(amend) = &self.daily_ui.amend {
            if !amend.matches(snapshot) {
                return;
            }
            snapshot.head.oid.clone()
        } else {
            None
        };
        self.submit_commit_scope(
            scope,
            amend.as_deref(),
            self.commit_options(),
            push_after,
            window,
            cx,
        );
    }

    pub(super) fn submit_commit_scope(
        &mut self,
        scope: CommitScope,
        amend: Option<&str>,
        options: CommitOptions,
        push_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.commit_request_ready(cx) {
            return;
        }
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return;
        };
        let Some(message) = self.draft().map(|d| d.read(cx).text().to_owned()) else {
            return;
        };
        let (count, summary) = match &scope {
            CommitScope::AllStaged => {
                let n = snapshot.staged.len();
                let summary = if n == 0 {
                    tr!(COMMIT_NO_STAGED_FILES_EDIT_LAST_COMMIT_MESSAGE_ONLY).to_owned()
                } else {
                    tr_format!(CommitStagedFile, n)
                };
                (n, summary)
            }
            CommitScope::CheckedPaths {
                include_full,
                include_staged_only,
            } => {
                let partial = include_staged_only.len();
                let n = include_full.len() + partial;
                let summary = if n == 0 {
                    tr!(COMMIT_NO_ADDITIONAL_FILES_EDIT_LAST_COMMIT_MESSAGE_ONLY).to_owned()
                } else if partial == 0 {
                    tr_format!(CommitCheckedFile, total = n)
                } else {
                    tr_format!(CommitCheckedFilePartial, total = n, count = partial)
                };
                (n, summary)
            }
            CommitScope::Selected(_) => return,
        };
        if let Some(oid) = amend {
            if snapshot.head.oid.as_deref() != Some(oid) || !self.can_amend_head() {
                return;
            }
            let head = snapshot.head.clone();
            self.open_amend_dialog(
                snapshot,
                head,
                oid.to_owned(),
                scope,
                summary,
                message,
                options,
                push_after,
                window,
                cx,
            );
        } else if count > 0 {
            if self.commit_review_before {
                let target = snapshot.worktree.clone();
                let action = match scope {
                    CommitScope::AllStaged => DailyAction::PrepareCommit {
                        snapshot,
                        diff: None,
                        hunks: Vec::new(),
                        message,
                    },
                    CommitScope::CheckedPaths {
                        include_full,
                        include_staged_only,
                    } => DailyAction::PrepareCheckedCommit {
                        snapshot,
                        include_full,
                        include_staged_only,
                        message,
                    },
                    CommitScope::Selected(_) => return,
                };
                self.open_git_review(
                    ReviewDialog::Commit {
                        push_after,
                        options,
                    },
                    target,
                    action,
                    window,
                    cx,
                );
            } else {
                if matches!(self.overlay, Some(Overlay::Dialog(Dialog::Commit(_)))) {
                    self.close_overlay(window, cx);
                }
                self.pending_push_commit = push_after.then(|| snapshot.worktree.clone());
                self.dispatch_daily(
                    DailyAction::QuickCommit {
                        snapshot,
                        scope,
                        message,
                        options,
                    },
                    cx,
                );
            }
        }
    }

    fn apply_conventional_prefix(&mut self, prefix: &str, cx: &mut Context<Self>) {
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let current = draft.read(cx).text().to_owned();
        let trimmed = current.trim_start();
        let stripped = [
            "feat:",
            "fix:",
            "docs:",
            "refactor:",
            "perf:",
            "test:",
            "chore:",
            "style:",
            "build:",
            "ci:",
        ]
        .iter()
        .find_map(|known| trimmed.strip_prefix(known).map(|s| s.trim_start()))
        .unwrap_or(trimmed);
        let next = format!("{prefix}: {stripped}");
        draft.update(cx, |field, cx| field.set_text(next, cx));
        cx.notify();
    }

    fn working_file_button(
        commands: &Availability<'_>,
        id: &'static str,
        command: Command,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (label, icon) = command.descriptor();
        let label = if command == Command::Show {
            tr!(COMMIT_SHOW_DIFF_SELECTED_FILE)
        } else {
            label
        };
        let enabled = commands.allows(command);
        command_icon_button(id, icon, label, enabled)
            .size(px(24.))
            .when(enabled, |b| {
                b.on_click(cx.listener(move |view, _, w, cx| view.run_workflow(command, w, cx)))
            })
    }

    pub(super) fn commit_panel(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.workspace.daily;
        let commands = Availability::new(self);
        let selected = state.selection.is_some();
        let group = self.working_group();
        let stats = state
            .changes
            .as_ref()
            .map(|snap| self.cached_commit_tree(snap, cx).1)
            .unwrap_or_default();
        // Checked files are a fallback only when there is no selection.
        let (can_rollback, rollback_tooltip): (bool, String) = state
            .changes
            .as_ref()
            .map(|snap| {
                if selected {
                    let tip = if let Some(group) = group {
                        let count = group.len();
                        tr_format!(CommitRollbackFiles, count)
                    } else if matches!(commands.selected_kind(), Some(ChangeKind::Conflicted(_))) {
                        tr!(CONFLICT_RESTORE_HEAD).to_owned()
                    } else {
                        tr!(COMMIT_ROLLBACK_SELECTED_FILE_ACTION).to_owned()
                    };
                    return (commands.allows(Command::Discard), tip);
                }
                if !self.allow_toolbar_fallback(snap) {
                    return (false, tr!(COMMIT_ROLLBACK_CHANGES).to_owned());
                }
                let checked_n = stats.checked_non_conflicted_count;
                if checked_n > 0 {
                    let tip = if self.commit_staging_view {
                        tr_format!(CommitRollbackStagedFiles, checked_n)
                    } else {
                        tr_format!(CommitRollbackCheckedFiles, checked_n)
                    };
                    return (true, tip);
                }
                let tracked_n = snap
                    .unstaged
                    .iter()
                    .filter(|f| {
                        !matches!(f.kind, ChangeKind::Conflicted(_) | ChangeKind::Untracked)
                    })
                    .count();
                if tracked_n > 0 {
                    let tip = tr_format!(CommitRollbackAllModifiedFiles, tracked_n);
                    return (true, tip);
                }
                let untracked_n = snap
                    .unstaged
                    .iter()
                    .filter(|f| matches!(f.kind, ChangeKind::Untracked))
                    .count();
                if untracked_n > 0 {
                    let tip = tr_format!(CommitDeleteAllUntrackedFiles, untracked_n);
                    return (true, tip);
                }
                (false, tr!(COMMIT_ROLLBACK_CHANGES).to_owned())
            })
            .unwrap_or_else(|| (false, tr!(COMMIT_ROLLBACK_CHANGES).to_owned()));
        let can_shelve = if selected {
            commands.allows(Command::Shelve)
        } else {
            can_rollback && stats.checked_non_conflicted_count > 0
        };
        let has_changes = state
            .changes
            .as_ref()
            .is_some_and(|s| !s.staged.is_empty() || !s.unstaged.is_empty());

        let toolbar = div()
            .min_h(px(32.))
            .flex_shrink_0()
            .px(px(6.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                command_icon_button(
                    "reload-working-changes",
                    Icon::Reload,
                    tr!(COMMIT_REFRESH_WORKING_CHANGES),
                    self.active_git_ready(),
                )
                .size(px(24.))
                .when(self.active_git_ready(), |b| {
                    b.on_click(cx.listener(|view, _, _, cx| {
                        view.dispatch_daily(DailyAction::ReloadChanges, cx)
                    }))
                }),
            )
            .child(
                command_icon_button(
                    "commit-toolbar-rollback",
                    Icon::Rollback,
                    &rollback_tooltip,
                    can_rollback,
                )
                .size(px(24.))
                .when(can_rollback, |b| {
                    b.on_click(cx.listener(move |view, _, window, cx| {
                        if selected {
                            view.run_workflow(Command::Discard, window, cx);
                        } else if let Some((head, targets)) =
                            view.collect_toolbar_rollback_targets()
                        {
                            view.open_rollback_files_dialog(head, targets, window, cx);
                        }
                    }))
                }),
            )
            .child(Self::working_file_button(
                &commands,
                "commit-toolbar-diff",
                Command::Show,
                cx,
            ))
            .child(Self::working_file_button(
                &commands,
                "working-index-editor",
                Command::Index,
                cx,
            ))
            .child(
                command_icon_button(
                    "commit-toolbar-shelve",
                    Command::Shelve.descriptor().1,
                    tr!(COMMIT_SHELVE_CHECKED_SELECTED_CHANGES),
                    can_shelve,
                )
                .size(px(24.))
                .when(can_shelve, |b| {
                    b.on_click(cx.listener(move |view, _, window, cx| {
                        if selected {
                            return view.run_workflow(Command::Shelve, window, cx);
                        }
                        let paths = view.collect_toolbar_shelve_paths();
                        if !paths.is_empty() {
                            view.open_shelve_dialog(paths, window, cx);
                        }
                    }))
                }),
            )
            .child(
                icon_button(
                    "commit-toolbar-view-options",
                    Icon::Eye,
                    tr!(COMMIT_VIEW_OPTIONS),
                )
                .size(px(24.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(
                    |view, event: &gpui::ClickEvent, window, cx| {
                        cx.stop_propagation();
                        view.open_menu(MenuKind::CommitViewOptions, event.position(), window, cx);
                    },
                )),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(14.))
                    .mx(px(3.))
                    .bg(rgb(theme().border)),
            )
            .child(
                command_icon_button(
                    "commit-toolbar-expand-all",
                    Icon::ExpandAll,
                    tr!(COMMIT_EXPAND_ALL),
                    has_changes,
                )
                .size(px(24.))
                .when(has_changes, |b| {
                    b.on_click(cx.listener(|view, _, window, cx| {
                        view.daily_ui.collapsed.clear();
                        view.daily_ui.tree_cache.get_mut().visible = None;
                        view.working_focus.focus(window, cx);
                        cx.notify();
                    }))
                }),
            )
            .child(
                command_icon_button(
                    "commit-toolbar-collapse-all",
                    Icon::CollapseAll,
                    tr!(COMMIT_COLLAPSE_ALL_DIRECTORIES),
                    has_changes,
                )
                .size(px(24.))
                .when(has_changes, |b| {
                    b.on_click(cx.listener(|view, _, window, cx| {
                        if let Some(snap) = view.workspace.daily.changes.clone() {
                            let (rows, _) = view.cached_commit_tree(&snap, cx);
                            view.daily_ui.collapsed = rows
                                .iter()
                                .filter_map(|row| match row {
                                    CommitTreeRow::Directory { collapse_key, .. } => {
                                        Some(collapse_key.clone())
                                    }
                                    _ => None,
                                })
                                .collect();
                            view.daily_ui.tree_cache.get_mut().visible = None;
                            view.working_focus.focus(window, cx);
                            cx.notify();
                        }
                    }))
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .max_w(px(360.))
                    .mx(px(4.))
                    .child(super::search_nav::filter_row(
                        "working-nav",
                        &self.working_filter,
                        if !self.daily_ui.filter.path.trim().is_empty()
                            && let Some(snap) = &state.changes
                        {
                            let (matches, current) = self.working_matches(snap, cx);
                            super::search_nav::Status::at(current, matches.len())
                        } else {
                            super::search_nav::Status::Idle
                        },
                        Self::step_working_match,
                        cx,
                    )),
            )
            .child(
                text_button(
                    "working-state-filter",
                    self.daily_ui.filter.label(),
                    self.daily_ui.filter.kind.is_some(),
                )
                .h(px(24.))
                .text_size(px(11.))
                .on_click(cx.listener(
                    |view, event: &gpui::ClickEvent, window, cx| {
                        view.open_menu(MenuKind::WorkingFileStates, event.position(), window, cx);
                    },
                )),
            )
            .when(self.daily_ui.filter.kind.is_some(), |bar| {
                bar.child(
                    icon_button(
                        "clear-working-filter",
                        Icon::Close,
                        tr!(SIDEBAR_CLEAR_FILE_FILTER),
                    )
                    .size(px(24.))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.daily_ui.filter.kind = None;
                        view.working_filter
                            .update(cx, |f, cx| f.restore_text(String::new(), cx));
                        view.filter_working_files(String::new(), cx);
                        view.working_focus.focus(window, cx);
                    })),
                )
            })
            .when(
                state.changes_loading && state.display_changes().is_none(),
                |bar| {
                    bar.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme().subtle))
                            .child(tr!(COMMIT_LOADING_ACTION)),
                    )
                },
            );

        let changes = match state.display_changes() {
            Some(snapshot) => self.working_files(snapshot, cx),
            None if state.changes_loading => {
                empty(tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION)).into_any_element()
            }
            None => empty(tr!(COMMIT_NO_WORKING_CHANGES_LOADED)).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .px(px(12.))
                    .pt(px(10.))
                    .pb(px(3.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(tr!(COMMON_CHANGED_FILES))
                    .when_some(group, |row, g| {
                        let count = g.len();
                        row.child(
                            elide(tr_format!(CommitSelectedFiles, count))
                                .text_color(rgb(theme().muted)),
                        )
                    })
                    .child(
                        text_button(
                            "commit-group-mode",
                            if self.commit_staging_view {
                                tr!(COMMIT_STAGE)
                            } else {
                                tr!(COMMIT_COMBINED_LIST)
                            },
                            false,
                        )
                        .h(px(22.))
                        .text_size(px(11.))
                        .tooltip(tooltip(
                            tr!(COMMIT_SWITCH_BETWEEN_STAGED_UNSTAGED_COMBINED_LIST).to_owned(),
                        ))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.toggle_separate_staged_files(cx);
                        })),
                    ),
            )
            .child(toolbar)
            .when(self.working_patch_open(), |panel| {
                panel.child(self.working_files_header(cx))
            })
            .children(self.commit_panel_ongoing_banner(cx))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(changes)
                    .when(state.awaiting_validation(), |area| {
                        area.child(div().absolute().inset_0().occlude())
                    }),
            )
    }

    pub(super) fn focus_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.daily_ui.compact_composer_open = !self.log_worktree_selected()
            && window.viewport_size().height < px(600. * self.ui_scale as f32 / 100.);
        if let Some(draft) = self.draft() {
            draft.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_separate_staged_files(&mut self, cx: &mut Context<Self>) {
        self.daily_ui.file_selection = None;
        self.commit_staging_view = !self.commit_staging_view;
        self.save_preferences();
        self.refresh_app_menus(cx);
        cx.notify();
    }

    fn selected_hunk_hint(&self) -> Option<&'static str> {
        let state = &self.workspace.daily;
        state
            .diff
            .as_ref()
            .filter(|diff| {
                !state.diff_loading
                    && !diff.ignore_whitespace
                    && !state.diff_ignore_whitespace
                    && !self.daily_ui.selected_hunks.is_empty()
            })
            .map(|diff| {
                let inclusion = self
                    .daily_ui
                    .inclusion_overrides
                    .get(&draft_key(&diff.worktree))
                    .and_then(|paths| paths.get(&diff.file.path))
                    .copied();
                hunk_scope_hint(diff.side, self.commit_staging_view, inclusion)
            })
    }

    pub(super) fn changes_workspace(
        &self,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let compact = height < px(600. * self.ui_scale as f32 / 100.);
        let count = self
            .workspace
            .daily
            .changes
            .as_ref()
            .map_or(0, |s| self.cached_commit_tree(s, cx).1.checked_count);
        let scope = if self.commit_staging_view {
            tr_format!(CommitStagedCount, count)
        } else {
            tr_format!(CommitCheckedCount, count)
        };
        let pane = div().flex().flex_col().flex_1().min_h_0().min_w_0();
        if compact && self.daily_ui.compact_composer_open {
            return pane
                .child(workspace_header(tr!(COMMIT_COMPOSE_COMMIT), scope).child(
                    text_button("back-to-working-diff", tr!(COMMIT_BACK_DIFF), false).on_click(
                        cx.listener(|v, _, w, cx| {
                            v.daily_ui.compact_composer_open = false;
                            v.focus.focus(w, cx);
                            cx.notify();
                        }),
                    ),
                ))
                .child(
                    div()
                        .id("compact-compose-scroll")
                        .flex_1()
                        .min_h_0()
                        .scrollable_y()
                        .child(self.commit_composer(cx)),
                );
        }
        let pane = pane.child(self.working_patch(width, cx));
        if compact {
            pane.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .child(if let Some(hint) = self.selected_hunk_hint() {
                        elide(hint)
                            .id("compact-scope-hint")
                            .tooltip(tooltip(hint.to_owned()))
                            .text_color(rgb(theme().warning))
                    } else {
                        elide(scope)
                            .id("compact-scope-hint")
                            .text_color(rgb(theme().muted))
                    })
                    .child(
                        text_button("compose-commit", tr!(COMMIT_COMPOSE_COMMIT_ACTION), true)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.focus_commit_message(w, cx);
                                v.daily_ui.compact_composer_open = true;
                            })),
                    ),
            )
        } else {
            pane.child(self.commit_composer(cx))
        }
    }

    pub(super) fn draft_splitter(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let height = self.daily_ui.draft_height;
        panes::bound(
            id,
            tr!(COMMON_COMMIT_MESSAGE),
            panes::Edge::Top,
            move || Some((height, panes::Range::pixels(px(64.), px(260.)))),
            Some(panes::pixels(height)),
            |v, value, cx| {
                v.daily_ui.draft_height =
                    px(f32::from(value.unwrap_or(DEFAULT_COMMIT_DRAFT_HEIGHT)));
                v.sync_commit_draft_height(cx);
            },
            cx,
        )
    }

    pub(super) fn commit_composer(&self, cx: &mut Context<Self>) -> Div {
        if matches!(&self.overlay, Some(Overlay::Dialog(Dialog::Commit(_)))) {
            return div();
        }
        let Some(draft) = self.draft() else {
            return div();
        };
        let state = &self.workspace.daily;
        let amend = self.daily_ui.amend.is_some();
        let amend_problem = if self
            .daily_ui
            .amend
            .as_ref()
            .is_some_and(|a| state.changes.as_ref().is_some_and(|s| !a.matches(s)))
        {
            Some(tr!(COMMIT_FORM_HEAD_CHANGED))
        } else {
            self.amend_unavailable()
        };
        let head_oid = state
            .changes
            .as_ref()
            .and_then(|s| s.head.oid.as_ref())
            .cloned();
        let can_toggle_amend = amend || amend_problem.is_none();
        let head_subject = head_oid.as_deref().filter(|_| amend).and_then(|oid| {
            self.workspace
                .commits
                .iter()
                .find(|c| c.oid == oid)
                .map(|c| c.subject.clone())
        });
        let stats = state
            .changes
            .as_ref()
            .map(|s| self.cached_commit_tree(s, cx).1)
            .unwrap_or_default();
        let target_count = stats.checked_count;
        let partial_count = stats.partial_count;
        let no_conflicts = state.changes.is_some() && !state.changes_summary.has_conflicts;
        let commit_enabled = self.daily_can_write()
            && self.daily_ui.tree_cache.borrow().build.is_none()
            && !state.changes_loading
            && !self.has_ongoing_operation()
            && self.draft_ready(cx)
            && no_conflicts
            && if amend {
                amend_problem.is_none()
            } else {
                target_count > 0
            };

        let draft_text = draft.read(cx).text();
        let first_line_chars = draft_text
            .lines()
            .next()
            .map_or(0, |line| line.chars().count());

        let commit_btn_label = commit_button_label(amend, self.commit_staging_view, target_count);
        let scope_hint = self.selected_hunk_hint();
        let status = if let Some(problem) = self.active_git_problem() {
            problem.to_owned()
        } else if state.changes_loading && state.changes.is_none() {
            tr!(COMMIT_READING_CHANGES_ACTION).to_owned()
        } else if !self.daily_can_write() || self.has_ongoing_operation() {
            tr!(COMMIT_WAITING_CURRENT_REPOSITORY_OPERATION).to_owned()
        } else if !no_conflicts {
            tr!(COMMIT_RESOLVE_CONFLICTS_BEFORE_COMMITTING).to_owned()
        } else if let Some(reason) = amend_problem.filter(|_| amend) {
            reason.to_owned()
        } else if let Some(hint) = scope_hint {
            if !self.draft_ready(cx) {
                format!("{} · {}", hint, tr!(COMMIT_ENTER_MESSAGE))
            } else {
                hint.to_owned()
            }
        } else if target_count == 0 && !amend {
            if self.commit_staging_view {
                tr!(COMMIT_STAGE_FILE_OR_HUNK_COMMIT).to_owned()
            } else {
                tr!(COMMIT_CHECK_FILES_COMMIT).to_owned()
            }
        } else if !self.draft_ready(cx) {
            tr!(COMMIT_ENTER_COMMIT_MESSAGE).to_owned()
        } else if amend {
            if target_count > 0 {
                if self.commit_staging_view {
                    tr_format!(CommitWillAmendStagedFile, target_count)
                } else {
                    tr_format!(CommitWillAmendCheckedFile, target_count)
                }
            } else {
                tr!(COMMIT_WILL_UPDATE_LAST_COMMIT_MESSAGE_ONLY).to_owned()
            }
        } else if self.commit_staging_view {
            tr_format!(CommitStagedTargetCount, target_count)
        } else if partial_count > 0 {
            tr_format!(CommitCheckedPartial, target_count, partial_count)
        } else {
            tr_format!(CommitCheckedTargetCount, target_count)
        };
        let commit_box = div()
            .key_context("CommitMessageInput")
            .on_action(cx.listener(Self::complete_commit_path))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(6.))
            .px(rems(1.))
            .pt(px(4.))
            .pb(px(10.))
            .bg(rgb(theme().panel))
            .on_action(cx.listener(|view, _: &CommitNow, window, cx| {
                view.trigger_primary_commit(false, window, cx);
            }))
            .on_action(cx.listener(|view, _: &CommitAndPushNow, window, cx| {
                view.trigger_primary_commit(true, window, cx);
            }))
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
                    .child(
                        div()
                            .id("toggle-amend")
                            .role(Role::CheckBox)
                            .aria_disabled(!can_toggle_amend)
                            .aria_label(tr!(COMMIT_AMEND_LAST_COMMIT))
                            .aria_toggled(if amend { Toggled::True } else { Toggled::False })
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .min_w_0()
                            .rounded(px(4.))
                            .px(px(3.))
                            .py(px(2.))
                            .text_size(px(11.5))
                            .text_color(rgb(if can_toggle_amend {
                                theme().muted
                            } else {
                                theme().subtle
                            }))
                            .when_some(amend_problem, |row, reason| {
                                row.tooltip(tooltip(reason.to_owned()))
                            })
                            .when(can_toggle_amend, |row| {
                                row.button_feedback().on_click(
                                    cx.listener(|view, _, _, cx| view.toggle_commit_amend(cx)),
                                )
                            })
                            .child(check_indicator(amend))
                            .child(tr!(COMMIT_AMEND_LAST_COMMIT_COMMIT))
                            .when(amend, |row| {
                                row.when_some(head_oid.as_deref(), |r, oid| {
                                    let short = oid.get(..7).unwrap_or(oid).to_owned();
                                    let tip = head_subject.clone().unwrap_or_else(|| short.clone());
                                    r.child(
                                        div()
                                            .id("amend-head-pill")
                                            .px(px(4.))
                                            .rounded(px(3.))
                                            .bg(rgb(theme().accent_bg))
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme().link))
                                            .tooltip(tooltip(tip))
                                            .child(short),
                                    )
                                })
                            }),
                    )
                    .when(first_line_chars > 0, |row| {
                        row.child(
                            div()
                                .id("commit-subject-len")
                                .px(px(4.))
                                .text_size(px(10.5))
                                .text_color(rgb(if first_line_chars > 72 {
                                    theme().warning
                                } else {
                                    theme().subtle
                                }))
                                .child(format!("{first_line_chars}")),
                        )
                    })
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
                        icon_button(
                            "commit-message-history",
                            Icon::HistoryClock,
                            tr!(COMMIT_MESSAGE_HISTORY),
                        )
                        .size(px(22.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(
                            |view, event: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                view.open_menu(
                                    MenuKind::CommitHistory,
                                    event.position(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    ),
            )
            .when(self.commit_show_conventional, |box_div| {
                const TYPES: [&str; 6] = ["feat", "fix", "docs", "refactor", "perf", "chore"];
                box_div.child(div().flex().flex_wrap().gap(px(4.)).children(
                    TYPES.iter().enumerate().map(|(idx, kind)| {
                        let kind_str = *kind;
                        div()
                            .id(("conv-prefix", idx))
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(10.5))
                            .text_color(rgb(theme().muted))
                            .button_feedback()
                            .child(kind_str)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.apply_conventional_prefix(kind_str, cx);
                            }))
                    }),
                ))
            })
            .child(draft.clone())
            .when(self.commit_no_verify, |composer| {
                composer.child(
                    skipped_checks_notice().child(
                        text_button("restore-commit-checks", tr!(COMMIT_ENABLE_CHECKS), false)
                            .h(px(20.))
                            .px(px(6.))
                            .text_size(px(11.))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.commit_no_verify = false;
                                view.save_preferences();
                                cx.notify();
                            })),
                    ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        elide(status.clone())
                            .id("commit-scope-hint")
                            .tooltip(tooltip(status.clone()))
                            .min_w_0()
                            .flex_1()
                            .text_color(rgb(if scope_hint.is_some() {
                                theme().warning
                            } else {
                                theme().muted
                            }))
                            .text_size(rems(0.76)),
                    )
                    .child(
                        command_button("commit-staged", commit_btn_label, true, commit_enabled)
                            .aria_description(status.clone())
                            .tooltip(tooltip(status))
                            .px(px(12.))
                            .when(commit_enabled, |button| {
                                button.on_click(cx.listener(|view, _, window, cx| {
                                    view.trigger_primary_commit(false, window, cx);
                                }))
                            }),
                    )
                    .child(
                        icon_button(
                            "commit-options-gear",
                            Icon::More,
                            tr!(COMMIT_MORE_COMMIT_ACTIONS_OPTIONS),
                        )
                        .size(px(26.))
                        .when(
                            self.commit_sign_off
                                || self.commit_no_verify
                                || self.commit_review_before,
                            |btn| btn.bg(rgb(theme().accent_bg)),
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(
                            |view, event: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                view.open_menu(
                                    MenuKind::CommitOptions,
                                    event.position(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .child(self.draft_splitter("commit-draft-splitter", cx))
            .child(commit_box)
    }

    fn collect_toolbar_rollback_targets(
        &self,
    ) -> Option<(githalo::staging::ChangesHead, Vec<(DiffSide, FileChange)>)> {
        let state = &self.workspace.daily;
        let snap = state.changes.as_ref()?;
        if !self.allow_toolbar_fallback(snap) {
            return None;
        }
        if !self.commit_staging_view {
            let (include_full, include_staged_only) = self.collect_checked_commit_scope(snap);
            if !include_full.is_empty() || !include_staged_only.is_empty() {
                let staged_map: BTreeMap<&Path, &FileChange> = snap
                    .staged
                    .iter()
                    .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
                    .map(|f| (f.path.as_path(), f))
                    .collect();
                let unstaged_map: BTreeMap<&Path, &FileChange> = snap
                    .unstaged
                    .iter()
                    .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
                    .map(|f| (f.path.as_path(), f))
                    .collect();
                let mut targets = Vec::new();
                for path in include_full.iter().chain(include_staged_only.iter()) {
                    if let Some(f) = staged_map.get(path.as_path()) {
                        targets.push((DiffSide::Staged, (*f).clone()));
                    } else if let Some(f) = unstaged_map.get(path.as_path()) {
                        targets.push((DiffSide::Unstaged, (*f).clone()));
                    }
                }
                if !targets.is_empty() {
                    return Some((snap.head.clone(), targets));
                }
            }
        } else {
            let staged: Vec<(DiffSide, FileChange)> = snap
                .staged
                .iter()
                .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
                .cloned()
                .map(|f| (DiffSide::Staged, f))
                .collect();
            if !staged.is_empty() {
                return Some((snap.head.clone(), staged));
            }
        }
        let tracked_unstaged: Vec<(DiffSide, FileChange)> = snap
            .unstaged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_) | ChangeKind::Untracked))
            .cloned()
            .map(|f| (DiffSide::Unstaged, f))
            .collect();
        if !tracked_unstaged.is_empty() {
            return Some((snap.head.clone(), tracked_unstaged));
        }
        let untracked: Vec<(DiffSide, FileChange)> = snap
            .unstaged
            .iter()
            .filter(|f| matches!(f.kind, ChangeKind::Untracked))
            .cloned()
            .map(|f| (DiffSide::Unstaged, f))
            .collect();
        if !untracked.is_empty() {
            return Some((snap.head.clone(), untracked));
        }
        None
    }

    fn allow_toolbar_fallback(&self, snap: &Arc<ChangesSnapshot>) -> bool {
        self.files_ready()
            && self.daily_can_write()
            && self.workspace.daily.selection.is_none()
            && !self.daily_ui.filter.active()
            && !self.selection_cleared(snap)
    }

    fn collect_toolbar_shelve_paths(&self) -> Vec<PathBuf> {
        let Some(snap) = self
            .workspace
            .daily
            .changes
            .as_ref()
            .filter(|s| self.allow_toolbar_fallback(s))
        else {
            return Vec::new();
        };
        if self.commit_staging_view {
            return snap
                .staged
                .iter()
                .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
                .map(|f| f.path.clone())
                .collect();
        }
        let (mut full, staged) = self.collect_checked_commit_scope(snap);
        full.extend(staged);
        full
    }

    pub(super) fn reset_working_tree_cache(&mut self) {
        self.daily_ui.file_selection = None;
        *self.daily_ui.tree_cache.get_mut() = CommitTreeCache::default();
    }

    pub(super) fn filter_working_files(&mut self, query: String, cx: &mut Context<Self>) {
        self.daily_ui.filter.path = query;
        if self.daily_ui.filter.active() {
            if self.daily_ui.before_filter.is_none() {
                self.daily_ui.before_filter = Some(std::mem::take(&mut self.daily_ui.collapsed));
            } else {
                self.daily_ui.collapsed.clear();
            }
        } else if let Some(previous) = self.daily_ui.before_filter.take() {
            self.daily_ui.collapsed = previous;
        }
        self.reset_working_tree_cache();
        self.daily_ui.files_scroll = Default::default();
        self.daily_ui.split_files_scroll = Default::default();
        if self.workspace.daily.selection.is_some() {
            self.dispatch_daily(DailyAction::CloseChange, cx);
        }
        cx.notify();
    }

    fn cached_commit_tree(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        cx: &mut Context<Self>,
    ) -> (Arc<Vec<CommitTreeRow>>, CommitTreeStats) {
        let weak = Arc::downgrade(snapshot);
        let mut cache = self.daily_ui.tree_cache.borrow_mut();
        let staging_view = self.commit_staging_view;
        let group_by_dir = self.commit_group_by_dir;
        let inclusion_version = self.daily_ui.inclusion_version;
        let same = cache.snapshot.as_ref().is_some_and(|p| p.ptr_eq(&weak));
        if same
            && cache.staging_view == staging_view
            && cache.group_by_dir == group_by_dir
            && cache.inclusion_version == inclusion_version
        {
            return (cache.rows.clone().unwrap_or_default(), cache.stats);
        }
        let overrides = self
            .daily_ui
            .inclusion_overrides
            .get(&draft_key(&snapshot.worktree));
        if !same || cache.staging_view != staging_view || cache.group_by_dir != group_by_dir {
            cache.matches = None;
            cache.rows = None;
            cache.visible = None;
            cache.stats = CommitTreeStats::default();
        }
        cache.build = None;
        cache.snapshot = Some(weak);
        cache.staging_view = staging_view;
        cache.group_by_dir = group_by_dir;
        cache.inclusion_version = inclusion_version;
        if snapshot.staged.len() + snapshot.unstaged.len() > 512 {
            let input = snapshot.clone();
            let overrides = overrides.cloned();
            let filter = self.daily_ui.filter.clone();
            let job = cx.background_executor().spawn(async move {
                let rows = build_commit_tree_rows(
                    &input,
                    staging_view,
                    group_by_dir,
                    overrides.as_ref(),
                    &filter,
                );
                (input, rows, filter)
            });
            cache.build = Some(cx.spawn(async move |view, cx| {
                let (input, (rows, stats), filter) = job.await;
                let _ = view.update(cx, |view, cx| {
                    if !same_arc(view.workspace.daily.display_changes(), Some(&input))
                        || view.daily_ui.inclusion_version != inclusion_version
                        || view.commit_staging_view != staging_view
                        || view.commit_group_by_dir != group_by_dir
                        || view.daily_ui.filter != filter
                    {
                        return;
                    }
                    let cache = view.daily_ui.tree_cache.get_mut();
                    cache.visible = None;
                    cache.matches = None;
                    cache.rows = Some(Arc::new(rows));
                    cache.stats = stats;
                    cache.build = None;
                    cx.notify();
                });
            }));
        } else {
            let (rows, stats) = build_commit_tree_rows(
                snapshot,
                staging_view,
                group_by_dir,
                overrides,
                &self.daily_ui.filter,
            );
            cache.visible = None;
            cache.matches = None;
            cache.rows = Some(Arc::new(rows));
            cache.stats = stats;
        }
        (cache.rows.clone().unwrap_or_default(), cache.stats)
    }

    fn subtree_paths(&self, snapshot: &Arc<ChangesSnapshot>, range: Range<usize>) -> Vec<PathBuf> {
        let cache = self.daily_ui.tree_cache.borrow();
        if !cache
            .snapshot
            .as_ref()
            .is_some_and(|s| s.as_ptr() == Arc::as_ptr(snapshot))
        {
            return Vec::new();
        }
        let Some(rows) = cache.rows.as_ref().and_then(|rows| rows.get(range)) else {
            return Vec::new();
        };
        rows.iter()
            .filter_map(|row| match row {
                CommitTreeRow::File { entry, .. } => Some(entry.path.clone()),
                _ => None,
            })
            .collect()
    }

    fn visible_working_rows(&self, rows: &[CommitTreeRow]) -> Rc<Vec<usize>> {
        let mut cache = self.daily_ui.tree_cache.borrow_mut();
        cache
            .visible
            .get_or_insert_with(|| Rc::new(visible_rows(rows, &self.daily_ui.collapsed)))
            .clone()
    }

    fn toggle_working_folder(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_working_group(key, cx);
        self.working_focus.focus(window, cx);
    }

    fn toggle_working_group(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.daily_ui.collapsed.remove(key) {
            self.daily_ui.collapsed.insert(key.to_owned());
        }
        self.daily_ui.tree_cache.get_mut().visible = None;
        cx.notify();
    }

    #[cfg(all(test, windows))]
    pub(super) fn test_collapsed_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snap = self.workspace.daily.changes.clone().unwrap();
        self.daily_ui.collapsed.insert("saved-folder".to_owned());
        self.filter_working_files("nested/".into(), cx);
        assert!(self.daily_ui.collapsed.is_empty());
        assert!(self.collect_toolbar_rollback_targets().is_none());
        assert!(self.collect_toolbar_shelve_paths().is_empty());
        self.select_all_working(cx);
        assert_eq!(
            self.current_file_selection().unwrap().paths(),
            [PathBuf::from("nested/second.txt")]
        );
        self.run_workflow(Command::Shelve, window, cx);
        assert!(
            matches!(&self.overlay, Some(Overlay::Dialog(Dialog::Shelve(form)))
            if form.paths == [PathBuf::from("nested/second.txt")])
        );
        self.close_overlay(window, cx);
        self.filter_working_files(String::new(), cx);
        assert!(self.daily_ui.collapsed.remove("saved-folder"));
        let (rows, _) = self.cached_commit_tree(&snap, cx);
        let (dir, key) = rows
            .iter()
            .enumerate()
            .find_map(|(i, row)| match row {
                CommitTreeRow::Directory { collapse_key, .. } => Some((i, collapse_key)),
                _ => None,
            })
            .unwrap();
        let root = rows
            .iter()
            .position(|row| {
                matches!(row, CommitTreeRow::File { entry, .. }
            if entry.path == Path::new("file.txt"))
            })
            .unwrap();
        native_test::check_working_commands(self, window, cx, dir, root);
        self.select_working_row(&snap, dir, Gesture::Single, cx);
        assert_eq!(
            self.working_group().unwrap().paths(),
            [PathBuf::from("nested/second.txt")]
        );
        self.select_working_row(&snap, root, Gesture::Toggle, cx);
        self.toggle_working_folder(key, window, cx);
        assert_eq!(self.working_group().unwrap().len(), 2);
        assert_eq!(self.visible_working_rows(&rows).len(), 4);
        self.select_working_row(&snap, dir, Gesture::Toggle, cx);
        assert!(self.working_group().is_none());
        assert_eq!(self.working_lead(&rows), Some(root));

        self.select_working_row(&snap, dir, Gesture::Single, cx);
        let folder = key.clone();
        let child = dir + 1;
        let side = self.workspace.daily.selection.as_ref().unwrap().0;
        let view = cx.entity();
        window.defer(cx, move |w, cx| {
            for (arrow, cursor, folded, count) in [
                ("right", dir, false, 1),
                ("right", dir, false, 1),
                ("down", child, false, 1),
                ("up", dir, false, 1),
                ("up", dir, false, 1),
                ("down", child, false, 1),
                ("shift-down", root, false, 2),
                ("shift-up", child, false, 1),
                ("left", child, true, 1),
                ("left", child, true, 1),
                ("right", child, false, 1),
                ("up", dir, false, 1),
                ("left", dir, true, 1),
                ("down", root, true, 1),
                ("up", dir, true, 1),
            ] {
                if arrow == "left"
                    && cursor == child
                    && !view.read(cx).daily_ui.collapsed.contains(&folder)
                {
                    // A refreshed snapshot can retain the diff without an explicit tree selection.
                    view.update(cx, |v, cx| v.clear_working_group(cx));
                }
                assert!(w.dispatch_keystroke(gpui::Keystroke::parse(arrow).unwrap(), cx));
                let v = view.read(cx);
                assert_eq!(v.daily_ui.collapsed.contains(&folder), folded, "{arrow}");
                let visible = v.visible_working_rows(&rows);
                assert_eq!(visible.contains(&child), !folded);
                let pos = v.working_cursor_position(&rows, &visible).unwrap();
                let shown = if folded && cursor == child {
                    dir
                } else {
                    cursor
                };
                assert_eq!(visible[pos], shown, "{arrow}");
                let selection = v.current_file_selection().unwrap();
                assert_eq!(selection.cursor, cursor, "{arrow}");
                let folder_state = selection.folder(dir, root, 1, !folded);
                assert_eq!(folder_state.cursor, shown == dir);
                assert_eq!(folder_state.highlighted(), shown == dir || count == 2);
                assert_eq!(selection.len(), count, "{arrow}");
                assert_eq!(selection.contains(root), cursor == root);
                assert_eq!(selection.contains(child), cursor != root || count == 2);
                let path = if cursor == root {
                    "file.txt"
                } else {
                    "nested/second.txt"
                };
                assert_eq!(
                    v.workspace.daily.selection,
                    Some((side, path.into())),
                    "{arrow}"
                );
                assert!(v.working_focus.contains_focused(w, cx));
            }
        });
    }

    fn working_matches(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        cx: &mut Context<Self>,
    ) -> (Rc<Vec<usize>>, Option<usize>) {
        let (rows, _) = self.cached_commit_tree(snapshot, cx);
        let matches = self
            .daily_ui
            .tree_cache
            .borrow_mut()
            .matches
            .get_or_insert_with(|| {
                Rc::new(
                    rows.iter()
                        .enumerate()
                        .filter_map(|(i, row)| {
                            matches!(row, CommitTreeRow::File { .. }).then_some(i)
                        })
                        .collect(),
                )
            })
            .clone();
        let current = self
            .working_lead(&rows)
            .and_then(|i| matches.binary_search(&i).ok());
        (matches, current)
    }

    fn step_working_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.overlay.is_some() || !self.files_ready() {
            return;
        }
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return;
        };
        let (matches, current) = self.working_matches(&snapshot, cx);
        let Some(next) = super::search_nav::next(current, matches.len(), forward) else {
            return;
        };
        let index = matches[next];
        let (rows, _) = self.cached_commit_tree(&snapshot, cx);
        for row in &rows[..index] {
            if let CommitTreeRow::Directory {
                collapse_key, end, ..
            }
            | CommitTreeRow::Group {
                collapse_key, end, ..
            } = row
                && *end > index
                && self.daily_ui.collapsed.remove(collapse_key)
            {
                self.daily_ui.tree_cache.get_mut().visible = None;
            }
        }
        let visible = self.visible_working_rows(&rows);
        if let Ok(pos) = visible.binary_search(&index) {
            self.reveal_working_file(pos, &visible_file_lists(&rows, &visible));
            self.select_working_row(&snapshot, index, Gesture::Single, cx);
        }
    }

    fn reveal_working_file(&self, pos: usize, lists: &[Range<usize>; 2]) {
        if self.commit_staging_view {
            let pane = usize::from(lists[1].contains(&pos));
            self.daily_ui.split_files_scroll[pane].scroll_to_item(
                pos.saturating_sub(lists[pane].start + 1),
                ScrollStrategy::Nearest,
            );
        } else {
            self.daily_ui
                .files_scroll
                .scroll_to_item(pos, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn move_working_selection(
        &mut self,
        forward: bool,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        use super::list_keys::Move;
        self.move_working_rows(if forward { Move::Down } else { Move::Up }, extend, cx);
    }

    fn move_working_rows(
        &mut self,
        key: super::list_keys::Move,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let state = &self.workspace.daily;
        if self.overlay.is_some() || state.changes_loading || state.awaiting_validation() {
            return;
        }
        let Some(snapshot) = state.changes.clone() else {
            return;
        };
        let (rows, _) = self.cached_commit_tree(&snapshot, cx);
        let visible = self.visible_working_rows(&rows);
        let current = self.working_cursor_position(&rows, &visible);
        let lists = visible_file_lists(&rows, &visible);
        use super::list_keys::Move;
        if matches!(key, Move::Left | Move::Right) {
            let Some(current) = current else { return };
            let row = visible[current];
            if key == Move::Right && matches!(rows[row], CommitTreeRow::File { .. }) {
                return;
            }
            if let Some((pos, folder)) = working_folder_at(&rows, &visible, current)
                && self.daily_ui.collapsed.contains(folder) == (key == Move::Right)
            {
                // Keep the cursor visible when folding an implicitly selected diff file.
                if pos != current && self.current_file_selection().is_none() {
                    self.select_working_row(&snapshot, row, Gesture::Single, cx);
                }
                self.toggle_working_group(folder, cx);
                self.reveal_working_file(pos, &lists);
            }
            return;
        }
        let scroll = if self.commit_staging_view {
            &self.daily_ui.split_files_scroll
                [usize::from(current.is_some_and(|i| lists[1].contains(&i)))]
        } else {
            &self.daily_ui.files_scroll
        };
        let scope = match &state.selection {
            Some((side, _)) if extend && self.commit_staging_view => {
                lists[usize::from(*side == DiffSide::Staged)].clone()
            }
            _ => 0..visible.len(),
        };
        let next = working_row_target(
            &rows,
            &visible,
            current,
            key,
            super::list_keys::page(scroll),
            scope,
        );
        if let Some(pos) = next {
            self.reveal_working_file(pos, &lists);
            if Some(pos) == current {
                cx.notify();
                return;
            }
            let index = visible[pos];
            self.select_working_row(
                &snapshot,
                index,
                if extend {
                    Gesture::Range
                } else {
                    Gesture::Single
                },
                cx,
            );
        }
    }

    fn selected_working_menu(&self, cx: &mut Context<Self>) -> Option<(MenuKind, Point<Pixels>)> {
        if self.overlay.is_some() || !self.files_ready() {
            return None;
        }
        let snapshot = self.workspace.daily.changes.as_ref()?;
        let (rows, _) = self.cached_commit_tree(snapshot, cx);
        let visible = self.visible_working_rows(&rows);
        let pos = self.working_cursor_position(&rows, &visible)?;
        let (scroll, index) = if self.commit_staging_view {
            let lists = visible_file_lists(&rows, &visible);
            let side = usize::from(lists[1].contains(&pos));
            (
                &self.daily_ui.split_files_scroll[side],
                pos.saturating_sub(lists[side].start + 1),
            )
        } else {
            (&self.daily_ui.files_scroll, pos)
        };
        let target = if let Some(group) = self.working_group() {
            WorkingChangeMenuTarget::Selection(group.clone())
        } else {
            let lead = self.working_lead(&rows)?;
            let CommitTreeRow::File { entry, .. } = rows.get(lead)? else {
                return None;
            };
            let (side, path) = self.workspace.daily.selection.as_ref()?;
            WorkingChangeMenuTarget::File {
                submenu: None,
                snapshot: snapshot.clone(),
                side: *side,
                path: path.clone(),
                check_state: Some(entry.state),
            }
        };
        Some((
            MenuKind::WorkingChange(target),
            row_menu_anchor(scroll, index),
        ))
    }

    fn working_files(&self, snapshot: &Arc<ChangesSnapshot>, cx: &mut Context<Self>) -> AnyElement {
        let (rows, _) = self.cached_commit_tree(snapshot, cx);
        if rows.is_empty() && self.daily_ui.tree_cache.borrow().build.is_some() {
            return empty(tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION)).into_any_element();
        }
        if self.daily_ui.filter.active()
            && rows
                .iter()
                .all(|row| matches!(row, CommitTreeRow::Group { file_count: 0, .. }))
        {
            return empty(tr!(WORKFLOW_NO_MATCHING_FILES)).into_any_element();
        }
        if rows.is_empty() {
            return empty(tr!(COMMIT_WORKING_TREE_CLEAN)).into_any_element();
        }
        self.sync_line_counts(snapshot, &rows, cx);
        let visible = self.visible_working_rows(&rows);
        let panel = div()
            .id("commit-changes")
            .track_focus(&self.working_focus)
            .key_context("WorkingFiles RowEdges")
            .on_action(cx.listener(|v, _: &super::workflow::TakeOurs, w, cx| {
                v.run_conflict_action(githalo::conflict_ops::ConflictAction::TakeOurs, w, cx);
            }))
            .on_action(cx.listener(|v, _: &super::workflow::TakeTheirs, w, cx| {
                v.run_conflict_action(githalo::conflict_ops::ConflictAction::TakeTheirs, w, cx);
            }))
            .on_action(
                cx.listener(|view, _: &super::workflow::FilePopup, window, cx| {
                    if let Some((kind, anchor)) = view.selected_working_menu(cx) {
                        view.open_menu(kind, anchor, window, cx);
                    }
                }),
            )
            .tab_index(0)
            .on_action(cx.listener(|v, key: &super::list_keys::Move, _, cx| {
                v.move_working_rows(*key, false, cx)
            }))
            .role(Role::Tree)
            .aria_label(tr!(COMMIT_WORKING_CHANGES_TREE))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0();
        if !self.commit_staging_view {
            return panel
                .child(self.working_file_list(
                    "working-files",
                    snapshot,
                    &rows,
                    0..visible.len(),
                    &self.daily_ui.files_scroll,
                    cx,
                ))
                .into_any_element();
        }
        let lists = visible_file_lists(&rows, &visible);
        let split = lists.iter().all(|range| range.len() > 1);
        let mut sections = lists.into_iter().enumerate().filter_map(|(i, range)| {
            let header_index = *visible.get(range.start).filter(|_| !range.is_empty())?;
            let header = &rows[header_index];
            let files = (range.start + 1)..range.end;
            let id = if i == 0 {
                "unstaged-files"
            } else {
                "staged-files"
            };
            Some(
                div()
                    .id(id)
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .overflow_hidden()
                    .when(i == 1 && !split, |pane| {
                        pane.border_t_1().border_color(rgb(theme().border))
                    })
                    .when(files.is_empty(), |pane| pane.flex_shrink_0())
                    .child(
                        div()
                            .flex_shrink_0()
                            .bg(rgb(theme().panel))
                            .child(self.render_commit_tree_row(snapshot, header_index, header, cx)),
                    )
                    .when(!files.is_empty(), |pane| {
                        pane.flex_1().child(self.working_file_list(
                            id,
                            snapshot,
                            &rows,
                            files,
                            &self.daily_ui.split_files_scroll[i],
                            cx,
                        ))
                    }),
            )
        });
        let first = sections.next();
        let second = sections.next();
        match (first, second) {
            (Some(top), Some(bottom)) if split => panel.child(self.panes.rows(
                "working-unstaged",
                tr!(COMMON_UNSTAGED),
                gpui::relative(0.5),
                top,
                bottom,
                cx,
            )),
            (first, second) => panel.children(first).children(second),
        }
        .into_any_element()
    }

    fn working_file_list(
        &self,
        id: &'static str,
        snapshot: &Arc<ChangesSnapshot>,
        rows: &Arc<Vec<CommitTreeRow>>,
        range: Range<usize>,
        scroll: &UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let snapshot = snapshot.clone();
        let rows = rows.clone();
        let visible_rows = self.visible_working_rows(&rows);
        let offset = range.start;
        uniform_list(
            id,
            range.len(),
            cx.processor(move |view, visible: Range<usize>, _, cx| {
                visible
                    .map(|index| {
                        let index = visible_rows[offset + index];
                        view.render_commit_tree_row(&snapshot, index, &rows[index], cx)
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .flex_1()
        .w_full()
        .min_h_0()
        .px(px(4.))
        .track_scrollbar(scroll)
    }

    fn render_commit_tree_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        row: &CommitTreeRow,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        match row {
            CommitTreeRow::Group {
                kind,
                collapse_key,
                end,
                file_count,
                state,
            } => self.render_commit_group_row(
                snapshot,
                row_idx,
                *kind,
                collapse_key,
                !self.daily_ui.collapsed.contains(collapse_key),
                *end,
                *file_count,
                *state,
                cx,
            ),
            CommitTreeRow::Directory {
                group,
                collapse_key,
                display_name,
                depth,
                end,
                file_count,
                state,
            } => self.render_commit_dir_row(
                snapshot,
                row_idx,
                *group,
                collapse_key,
                display_name,
                *depth,
                !self.daily_ui.collapsed.contains(collapse_key),
                *end,
                *file_count,
                *state,
                cx,
            ),
            CommitTreeRow::File {
                depth,
                entry,
                show_parent_hint,
            } => {
                self.render_commit_file_row(snapshot, row_idx, *depth, entry, *show_parent_hint, cx)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_commit_group_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        kind: CommitGroupKind,
        collapse_key: &str,
        expanded: bool,
        end: usize,
        file_count: usize,
        state: CheckState,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let staging_view = self.commit_staging_view;
        let key = collapse_key.to_owned();
        let snap_chk = snapshot.clone();
        let snap_ctx = snapshot.clone();
        let all_untracked = kind == CommitGroupKind::Unversioned;
        let title = kind.title();
        let selected = self
            .current_file_selection()
            .map_or(0, |g| g.count_in(row_idx + 1..end));
        let show_stage_btn = staging_view
            && file_count > 0
            && matches!(kind, CommitGroupKind::Staged | CommitGroupKind::Unstaged);
        let is_stage = kind == CommitGroupKind::Unstaged;

        div()
            .id(("commit-group", row_idx))
            .tab_index(0)
            .focus_visible(|s| s.bg(rgb(theme().hover)))
            .h(rems(1.625))
            .w_full()
            .min_w_0()
            .px(px(4.))
            .gap(px(5.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .hover(|s| s.bg(rgb(theme().hover)))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().subtle,
            ))
            .when(!staging_view, |row| {
                let snap_chk = snap_chk.clone();
                row.child(
                    div()
                        .id(("commit-group-chk", row_idx))
                        .block_mouse_except_scroll()
                        .selectable_button_feedback(state == CheckState::Checked)
                        .p(px(2.))
                        .child(tri_check_indicator(state))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            let paths = view.subtree_paths(&snap_chk, row_idx + 1..end);
                            view.toggle_merged_inclusion(&snap_chk, &paths, state, cx);
                        })),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(rems(0.8125))
                    .text_color(rgb(theme().text))
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme().subtle))
                    .child(selection_count_label(selected, file_count)),
            )
            .child(div().flex_1())
            .children(self.working_line_counts(row_idx))
            .when(show_stage_btn, |row| {
                let tip = if is_stage {
                    tr!(COMMIT_STAGE_ALL)
                } else {
                    tr!(COMMIT_UNSTAGE_ALL)
                };
                row.child(stage_action_button(
                    ("commit-group-stage-btn", row_idx),
                    is_stage,
                    tip,
                    self.files_ready() && self.daily_can_write(),
                    cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        let paths = view.subtree_paths(&snap_chk, row_idx + 1..end);
                        view.dispatch_stage_all(snap_chk.clone(), paths, is_stage, cx);
                    }),
                ))
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                view.toggle_working_group(&key, cx);
            }))
            .on_context_menu(
                cx.listener(move |view, position: &Point<Pixels>, window, cx| {
                    let paths = view.subtree_paths(&snap_ctx, row_idx + 1..end);
                    if !paths.is_empty() {
                        view.open_menu(
                            MenuKind::WorkingChange(WorkingChangeMenuTarget::Group {
                                title: title.to_owned(),
                                paths,
                                state,
                                all_untracked,
                            }),
                            *position,
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_commit_dir_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        group: CommitGroupKind,
        collapse_key: &str,
        display_name: &str,
        depth: usize,
        expanded: bool,
        end: usize,
        file_count: usize,
        state: CheckState,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let staging_view = self.commit_staging_view;
        let key = collapse_key.to_owned();
        let snap_chk = snapshot.clone();
        let snap_ctx = snapshot.clone();
        let snap_click = snapshot.clone();
        let key_click = key.clone();
        let folder = self
            .current_file_selection()
            .map(|g| g.folder(row_idx, end, file_count, expanded))
            .unwrap_or_default();
        let highlighted = folder.highlighted();
        let in_group = folder.in_group;
        let indent = if staging_view { 4. } else { 6. } + (depth as f32 * 14.);
        let show_stage_btn =
            staging_view && matches!(group, CommitGroupKind::Staged | CommitGroupKind::Unstaged);
        let is_stage = group == CommitGroupKind::Unstaged;

        div()
            .id(("commit-dir", row_idx))
            .role(Role::TreeItem)
            .aria_label(display_name.to_owned())
            .aria_selected(highlighted)
            .aria_expanded(expanded)
            .tab_index(0)
            .h(rems(1.625))
            .w_full()
            .min_w_0()
            .pl(px(indent))
            .pr(px(4.))
            .gap(px(4.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .when(highlighted, |row| row.bg(rgb(theme().active)))
            .when(folder.cursor, |row| row.relative().child(selection_bar()))
            .when(!highlighted, |row| row.hover(|s| s.bg(rgb(theme().hover))))
            .child(
                div()
                    .id(("commit-dir-toggle", row_idx))
                    .block_mouse_except_scroll()
                    .button_feedback()
                    .child(icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        theme().subtle,
                    ))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.toggle_working_folder(&key, window, cx);
                    })),
            )
            .when(!staging_view, |row| {
                let snap_chk = snap_chk.clone();
                row.child(
                    div()
                        .id(("commit-dir-chk", row_idx))
                        .block_mouse_except_scroll()
                        .selectable_button_feedback(state == CheckState::Checked)
                        .p(px(2.))
                        .child(tri_check_indicator(state))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            if in_group {
                                if let Some(g) = view
                                    .working_group()
                                    .filter(|g| g.clean && g.matches_snapshot(&snap_chk))
                                {
                                    view.toggle_merged_inclusion(&snap_chk, &g.paths(), state, cx);
                                }
                            } else {
                                let paths = view.subtree_paths(&snap_chk, row_idx + 1..end);
                                view.toggle_merged_inclusion(&snap_chk, &paths, state, cx);
                            }
                        })),
                )
            })
            .child(folder_type_icon(display_name, expanded))
            .child(
                elide(display_name.to_owned())
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(0.8125))
                    .text_color(rgb(theme().text)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().subtle))
                    .child(selection_count_label(folder.count, file_count)),
            )
            .children(self.working_line_counts(row_idx))
            .when(show_stage_btn, |row| {
                let tip = if in_group {
                    if is_stage {
                        tr!(COMMIT_STAGE_SELECTION)
                    } else {
                        tr!(COMMIT_UNSTAGE_SELECTION)
                    }
                } else if is_stage {
                    tr!(COMMIT_STAGE_DIRECTORY)
                } else {
                    tr!(COMMIT_UNSTAGE_DIRECTORY)
                };
                row.child(stage_action_button(
                    ("commit-dir-stage-btn", row_idx),
                    is_stage,
                    tip,
                    self.files_ready()
                        && self.daily_can_write()
                        && (!in_group
                            || self.working_group().is_some_and(|g| g.can_index(is_stage))),
                    cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        if in_group {
                            if view.working_group().is_some_and(|g| {
                                g.matches_snapshot(&snap_chk)
                                    && g.count_in(row_idx + 1..end) == file_count
                            }) {
                                view.run_workflow(
                                    if is_stage {
                                        Command::Stage
                                    } else {
                                        Command::Unstage
                                    },
                                    window,
                                    cx,
                                );
                            }
                        } else {
                            let paths = view.subtree_paths(&snap_chk, row_idx + 1..end);
                            view.dispatch_stage_all(snap_chk.clone(), paths, is_stage, cx);
                        }
                    }),
                ))
            })
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    let mods = event.modifiers();
                    let gesture = Gesture::click(mods.shift, mods.secondary(cx));
                    if event.click_count() == 2 && gesture == Gesture::Single {
                        view.toggle_working_folder(&key_click, window, cx);
                        return;
                    }
                    view.select_working_row(&snap_click, row_idx, gesture, cx);
                    view.working_focus.focus(window, cx);
                }),
            )
            .on_context_menu(
                cx.listener(move |view, position: &Point<Pixels>, window, cx| {
                    cx.stop_propagation();
                    if !view.files_ready()
                        || !view
                            .workspace
                            .daily
                            .changes
                            .as_ref()
                            .is_some_and(|s| Arc::ptr_eq(s, &snap_ctx))
                    {
                        return;
                    }
                    if !view
                        .working_group()
                        .is_some_and(|g| g.count_in(row_idx + 1..end) == file_count)
                    {
                        view.select_working_row(&snap_ctx, row_idx, Gesture::Single, cx);
                    }
                    if let Some(group) = view.working_group().cloned() {
                        view.working_focus.focus(window, cx);
                        view.open_menu(
                            MenuKind::WorkingChange(WorkingChangeMenuTarget::Selection(group)),
                            *position,
                            window,
                            cx,
                        );
                    }
                }),
            )
    }

    fn render_commit_file_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        depth: usize,
        entry: &MergedChange,
        show_parent_hint: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let staging_view = self.commit_staging_view;
        let (mark, mut description, color) = change_status(&entry.display_kind);
        if matches!(&entry.display_kind, ChangeKind::Conflicted(code) if code == "UU")
            && let Some(diff) = self
                .selected_conflict()
                .filter(|d| d.file.path == entry.path)
            && let Some(label) = conflicts::chosen_side(diff)
        {
            description = label.into();
        }
        let table = self.working_patch_open();
        let file_name_str = entry
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| entry.path.display().to_string());
        let display_title = if let Some(prev) = &entry.previous_path {
            let prev_name = prev
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            format!("{prev_name} → {file_name_str}")
        } else {
            file_name_str
        };
        let parent_hint = (show_parent_hint || table)
            .then(|| {
                entry
                    .path
                    .parent()
                    .map(|p| p.display().to_string())
                    .filter(|s| !s.is_empty())
            })
            .flatten();
        let side = entry.preferred_side;
        let file_path = entry.path.clone();
        let group = self.working_group();
        let selected = group.map_or_else(
            || {
                self.workspace
                    .daily
                    .selection
                    .as_ref()
                    .is_some_and(|(cur_side, cur_path)| {
                        *cur_path == file_path && (!staging_view || *cur_side == side)
                    })
            },
            |g| g.contains(row_idx),
        );
        let in_group = selected && group.is_some();
        let cursor = group.map_or(selected, |g| g.cursor == row_idx);
        let snap_click = snapshot.clone();
        let path_click = file_path.clone();
        let state = entry.state;
        let is_deleted = matches!(entry.display_kind, ChangeKind::Deleted);
        let is_conflicted = matches!(entry.display_kind, ChangeKind::Conflicted(_));
        let context_snapshot = snapshot.clone();
        let context_path = file_path.clone();
        let indent = if staging_view { 10. } else { 16. } + (depth as f32 * 14.);

        // Keep indentation and the checkbox inside Name so every row shares the header boundaries.
        let name = div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .pl(px(indent))
            .gap(px(5.))
            .when(table, |r| self.working_name_cell(r))
            .when(!table, |r| r.flex_1())
            .when(!staging_view, |row| {
                let snap_chk = snapshot.clone();
                let path_chk = file_path.clone();
                row.child(
                    div()
                        .id(("commit-file-chk", row_idx))
                        .when(!is_conflicted, |chk| chk.block_mouse_except_scroll())
                        .role(Role::CheckBox)
                        .tab_index(0)
                        .aria_label(format!(
                            "{} {}",
                            tr!(COMMIT_INCLUDE_COMMIT),
                            path_chk.display()
                        ))
                        .aria_toggled(match state {
                            CheckState::Checked => Toggled::True,
                            CheckState::Partial => Toggled::Mixed,
                            CheckState::Unchecked => Toggled::False,
                        })
                        .p(px(2.))
                        .when(is_conflicted, |chk| chk.opacity(0.35))
                        .child(tri_check_indicator(state))
                        .when(!is_conflicted, |chk| {
                            chk.selectable_button_feedback(state == CheckState::Checked)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    cx.stop_propagation();
                                    if in_group {
                                        if let Some(g) = view.working_group().filter(|g| {
                                            g.contains(row_idx)
                                                && g.matches_snapshot(&snap_chk)
                                                && g.clean
                                        }) {
                                            view.toggle_merged_inclusion(
                                                &snap_chk,
                                                &g.paths(),
                                                state,
                                                cx,
                                            );
                                        }
                                    } else {
                                        view.toggle_merged_inclusion(
                                            &snap_chk,
                                            std::slice::from_ref(&path_chk),
                                            state,
                                            cx,
                                        );
                                    }
                                }))
                        }),
                )
            })
            .child(file_type_icon(&file_path))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        elide(display_title)
                            .id(("working-name", row_idx))
                            .tooltip(tooltip(file_path.display().to_string()))
                            .text_size(rems(0.8125))
                            .text_color(rgb(color))
                            .when(is_deleted, |t| t.line_through()),
                    )
                    .when_some(parent_hint.clone().filter(|_| !table), |r, dir| {
                        r.child(
                            elide(dir)
                                .text_size(rems(0.72))
                                .text_color(rgb(theme().subtle)),
                        )
                    }),
            );
        let row = div().id(("commit-file", row_idx));
        #[cfg(all(test, windows))]
        let row = super::repo_tabs::native_test::track_as(
            row,
            format!("file-{}", entry.path.display()).into(),
        );
        row.role(Role::TreeItem)
            .aria_label(format!("{} {}", entry.path.display(), description))
            .aria_selected(selected)
            .tab_index(0)
            .h(rems(1.625))
            .w_full()
            .min_w_0()
            .when(!table, |r| r.pr(px(4.)))
            .gap(if table { SPLITTER_THICKNESS } else { px(5.) })
            .rounded(px(5.))
            .flex()
            .items_center()
            .when(selected, |r| r.bg(rgb(theme().active)))
            .when(cursor, |r| r.relative().child(selection_bar()))
            .hover(move |r| {
                r.bg(rgb(if selected {
                    theme().active
                } else {
                    theme().hover
                }))
            })
            .focus_visible(|r| r.bg(rgb(theme().active)))
            .child(name)
            .when(table, |row| {
                let directory = parent_hint.unwrap_or_else(|| ".".into());
                row.child(
                    self.working_state_cell(description.clone())
                        .text_color(rgb(color))
                        .id(("working-state", row_idx))
                        .tooltip(tooltip(description)),
                )
                .child(
                    elide(directory.clone())
                        .id(("working-directory", row_idx))
                        .tooltip(tooltip(directory))
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(theme().subtle)),
                )
            })
            .when(!table, |row| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.7))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(color))
                        .child(mark),
                )
            })
            .children(self.working_line_counts(row_idx))
            .when(staging_view, |row| {
                if is_conflicted {
                    row.child(div().w(px(20.)).flex_shrink_0())
                } else {
                    let is_stage = side == DiffSide::Unstaged;
                    let tip = if in_group {
                        if is_stage {
                            tr!(COMMIT_STAGE_SELECTION)
                        } else {
                            tr!(COMMIT_UNSTAGE_SELECTION)
                        }
                    } else if is_stage {
                        tr!(COMMIT_STAGE_FILE)
                    } else {
                        tr!(COMMIT_UNSTAGE_FILE)
                    };
                    let snap_btn = snapshot.clone();
                    let path_btn = file_path.clone();
                    row.child(stage_action_button(
                        ("commit-file-stage-btn", row_idx),
                        is_stage,
                        tip,
                        self.files_ready()
                            && self.daily_can_write()
                            && (!in_group
                                || self.working_group().is_some_and(|g| g.can_index(is_stage))),
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            if in_group {
                                if view.working_group().is_some_and(|g| {
                                    g.contains(row_idx) && g.matches_snapshot(&snap_btn)
                                }) {
                                    view.run_workflow(
                                        if is_stage {
                                            Command::Stage
                                        } else {
                                            Command::Unstage
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            } else {
                                view.dispatch_stage_action(
                                    snap_btn.clone(),
                                    vec![path_btn.clone()],
                                    is_stage,
                                    cx,
                                );
                            }
                        }),
                    ))
                }
            })
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    let mods = event.modifiers();
                    let gesture = Gesture::click(mods.shift, mods.secondary(cx));
                    if event.click_count() >= 2 && !is_deleted && gesture == Gesture::Single {
                        view.open_project_file_tab(path_click.clone(), true, window, cx);
                        return;
                    }
                    view.select_working_row(&snap_click, row_idx, gesture, cx);
                    view.working_focus.focus(window, cx);
                }),
            )
            .on_context_menu(
                cx.listener(move |view, position: &Point<Pixels>, window, cx| {
                    if !view.files_ready()
                        || !same_arc(
                            view.workspace.daily.changes.as_ref(),
                            Some(&context_snapshot),
                        )
                    {
                        return;
                    }
                    let target = if let Some(group) =
                        view.working_group().filter(|g| g.contains(row_idx))
                    {
                        WorkingChangeMenuTarget::Selection(group.clone())
                    } else {
                        view.select_working_row(&context_snapshot, row_idx, Gesture::Single, cx);
                        WorkingChangeMenuTarget::File {
                            submenu: None,
                            snapshot: context_snapshot.clone(),
                            side,
                            path: context_path.clone(),
                            check_state: Some(state),
                        }
                    };
                    view.working_focus.focus(window, cx);
                    view.open_menu(MenuKind::WorkingChange(target), *position, window, cx);
                    cx.stop_propagation();
                }),
            )
    }

    pub(super) fn working_change_menu_items(
        &self,
        target: &WorkingChangeMenuTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(snapshot) = self.local_snapshot().cloned() else {
            return Vec::new();
        };
        let mut items = Vec::new();
        match target {
            WorkingChangeMenuTarget::Selection(group) => {
                if self
                    .working_group()
                    .is_some_and(|current| Rc::ptr_eq(current, group))
                {
                    return self.working_group_menu(group, cx);
                }
            }
            WorkingChangeMenuTarget::File {
                snapshot: source,
                side,
                path,
                check_state,
                ..
            } => {
                if !Arc::ptr_eq(source, &snapshot)
                    || !self
                        .workspace
                        .daily
                        .selection
                        .as_ref()
                        .is_some_and(|(s, p)| s == side && p == path)
                {
                    return items;
                }
                if self.working_group().is_some() {
                    return items;
                }
                let path = path.clone();
                self.submodule_menu(&path, &mut items, cx);
                items.extend(self.workflow_items(super::commands::FILE_MENU, cx));
                self.append_lfs_items(&mut items, Some(&path), cx);
                items.push(menu_rule());
                items.extend(self.workflow_items(&[&[Command::Shelve]], cx));
                if !self.commit_staging_view
                    && let Some(state) = *check_state
                    && !snapshot
                        .unstaged
                        .iter()
                        .chain(&snapshot.staged)
                        .any(|f| f.path == path && matches!(f.kind, ChangeKind::Conflicted(_)))
                {
                    let label = if state == CheckState::Checked {
                        tr!(COMMIT_EXCLUDE_COMMIT)
                    } else {
                        tr!(COMMIT_INCLUDE_COMMIT_COMMIT)
                    };
                    items.push(menu_item(
                        "wc-toggle-check",
                        label,
                        None,
                        cx,
                        move |view, _, w, cx| {
                            view.close_overlay(w, cx);
                            if view
                                .workspace
                                .daily
                                .changes
                                .as_ref()
                                .is_some_and(|s| Arc::ptr_eq(s, &snapshot))
                            {
                                view.toggle_merged_inclusion(
                                    &snapshot,
                                    std::slice::from_ref(&path),
                                    state,
                                    cx,
                                );
                            }
                        },
                    ));
                }
            }
            WorkingChangeMenuTarget::Group {
                title,
                paths,
                state,
                all_untracked,
            } => {
                let path_set: HashSet<&PathBuf> = paths.iter().collect();
                let has_unstaged = snapshot.unstaged.iter().any(|f| {
                    !matches!(f.kind, ChangeKind::Conflicted(_)) && path_set.contains(&f.path)
                });
                let has_staged = snapshot.staged.iter().any(|f| {
                    !matches!(f.kind, ChangeKind::Conflicted(_)) && path_set.contains(&f.path)
                });
                if !self.commit_staging_view {
                    if *state != CheckState::Checked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        let st = *state;
                        items.push(menu_item(
                            "wcg-include-all",
                            tr!(COMMIT_INCLUDE_ALL_COMMIT),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.toggle_merged_inclusion(&s, &ps, st, cx);
                            },
                        ));
                    }
                    if *state != CheckState::Unchecked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(menu_item(
                            "wcg-exclude-all",
                            tr!(COMMIT_EXCLUDE_ALL_COMMIT),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.toggle_merged_inclusion(&s, &ps, CheckState::Checked, cx);
                            },
                        ));
                    }
                    if has_unstaged {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(self.active_git_menu_item(
                            "wcg-stage-all",
                            tr!(COMMIT_STAGE_ALL_GIT_INDEX),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_all(s.clone(), ps.clone(), true, cx);
                            },
                        ));
                    }
                    if has_staged && !*all_untracked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(self.active_git_menu_item(
                            "wcg-unstage-all",
                            tr!(COMMIT_UNSTAGE_ALL_GIT_INDEX),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_all(s.clone(), ps.clone(), false, cx);
                            },
                        ));
                    }
                } else {
                    if has_unstaged && *state != CheckState::Checked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(self.active_git_menu_item(
                            "wcg-stage-all",
                            tr!(COMMIT_STAGE_ALL),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_all(s.clone(), ps.clone(), true, cx);
                            },
                        ));
                    }
                    if has_staged && *state != CheckState::Unchecked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(self.active_git_menu_item(
                            "wcg-unstage-all",
                            tr!(COMMIT_UNSTAGE_ALL),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_all(s.clone(), ps.clone(), false, cx);
                            },
                        ));
                    }
                }
                items.push(menu_rule());
                {
                    let mut group_rollback: Vec<(DiffSide, FileChange)> = Vec::new();
                    let mut seen: HashSet<PathBuf> = HashSet::new();
                    for f in &snapshot.staged {
                        if path_set.contains(&f.path)
                            && !matches!(f.kind, ChangeKind::Conflicted(_))
                            && seen.insert(f.path.clone())
                        {
                            group_rollback.push((DiffSide::Staged, f.clone()));
                        }
                    }
                    for f in &snapshot.unstaged {
                        if path_set.contains(&f.path)
                            && !matches!(f.kind, ChangeKind::Conflicted(_))
                            && seen.insert(f.path.clone())
                        {
                            group_rollback.push((DiffSide::Unstaged, f.clone()));
                        }
                    }
                    if !group_rollback.is_empty() {
                        let head = snapshot.head.clone();
                        let count = group_rollback.len();
                        let label = tr_format!(CommitRollbackFiles, count);
                        items.push(self.active_git_menu_item(
                            "wcg-rollback-all",
                            label,
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.open_rollback_files_dialog(
                                    head.clone(),
                                    group_rollback.clone(),
                                    window,
                                    cx,
                                );
                            },
                        ));
                    }
                }
                {
                    let ps = paths.clone();
                    items.push(self.active_git_menu_item(
                        "wcg-shelve-all",
                        tr!(COMMIT_SHELVE_ALL_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_shelve_dialog(ps.clone(), window, cx);
                        },
                    ));
                }
                if *all_untracked {
                    let wt = snapshot.worktree.clone();
                    let ps = paths.clone();
                    items.push(self.active_git_menu_item(
                        "wcg-gitignore-all",
                        tr!(COMMIT_ADD_ALL_GITIGNORE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch_daily(
                                DailyAction::AddToGitignore {
                                    target: wt.clone(),
                                    paths: ps.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
            }
        }
        items
    }

    pub(super) fn working_state_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use ChangeKind::*;
        [
            None,
            Some(Modified),
            Some(Added),
            Some(Deleted),
            Some(Renamed),
            Some(Untracked),
            Some(Conflicted(String::new())),
            Some(Copied),
            Some(TypeChanged),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, kind)| {
            let label = WorkingFilter {
                kind: kind.clone(),
                ..Default::default()
            }
            .label();
            super::overlay::marked_menu_item(
                ("working-state", i),
                label,
                self.daily_ui.filter.kind == kind,
                None,
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if v.daily_ui.filter.kind != kind {
                        v.daily_ui.filter.kind = kind.clone();
                        v.filter_working_files(v.daily_ui.filter.path.clone(), cx);
                    }
                    v.working_focus.focus(w, cx);
                },
            )
        })
        .collect()
    }

    pub(super) fn commit_view_options_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let group_by_dir = self.commit_group_by_dir;
        let staging_view = self.commit_staging_view;
        vec![
            super::overlay::marked_menu_item(
                "cv-group-dir",
                tr!(COMMIT_GROUP_DIRECTORY_COMMIT),
                group_by_dir,
                None,
                cx,
                move |view, _, window, cx| {
                    view.daily_ui.file_selection = None;
                    view.commit_group_by_dir = !group_by_dir;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
            super::overlay::marked_menu_item(
                "cv-mode-changes",
                tr!(COMMIT_CHANGES_UNVERSIONED_TREE_COMMIT),
                !staging_view,
                None,
                cx,
                |view, _, window, cx| {
                    view.daily_ui.file_selection = None;
                    view.commit_staging_view = false;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            super::overlay::marked_menu_item(
                "cv-mode-staging",
                tr!(COMMIT_STAGED_UNSTAGED_VIEW_COMMIT),
                staging_view,
                None,
                cx,
                |view, _, window, cx| {
                    view.daily_ui.file_selection = None;
                    view.commit_staging_view = true;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
        ]
    }

    pub(super) fn commit_history_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut messages: Vec<(String, Option<String>)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for msg in &self.daily_ui.recent_messages {
            let trimmed = msg.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                messages.push((trimmed.to_owned(), Some(tr!(COMMIT_SESSION).to_owned())));
            }
        }
        for commit in self.workspace.commits.iter().take(20) {
            let subj = commit.subject.trim();
            if !subj.is_empty() && seen.insert(subj.to_owned()) {
                let meta = format!(
                    "{} · {}",
                    commit.oid.get(..7).unwrap_or(&commit.oid),
                    githalo::history::format_commit_short_datetime(commit)
                );
                messages.push((subj.to_owned(), Some(meta)));
            }
            if messages.len() >= 15 {
                break;
            }
        }
        if messages.is_empty() {
            return vec![
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(11.5))
                    .text_color(rgb(theme().subtle))
                    .child(tr!(COMMIT_NO_COMMIT_MESSAGE_HISTORY_YET))
                    .into_any_element(),
            ];
        }
        messages
            .into_iter()
            .enumerate()
            .map(|(idx, (msg, meta))| {
                let first_line = msg.lines().next().unwrap_or(&msg).to_owned();
                let full_msg = msg.clone();
                menu_item(
                    ("commit-hist-msg", idx),
                    first_line,
                    meta,
                    cx,
                    move |view, _, window, cx| {
                        if let Some(draft) = view.draft().cloned() {
                            draft.update(cx, |field, cx| field.set_text(full_msg.clone(), cx));
                        }
                        view.close_overlay(window, cx);
                    },
                )
            })
            .collect()
    }

    pub(super) fn commit_options_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let review = self.commit_review_before;
        let sign_off = self.commit_sign_off;
        let no_verify = self.commit_no_verify;
        let conv = self.commit_show_conventional;
        vec![
            self.active_git_menu_item(
                "commit-and-push",
                tr!(COMMIT_PUSH_ACTION),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.trigger_primary_commit(true, window, cx);
                },
            ),
            menu_rule(),
            super::overlay::marked_menu_item(
                "co-review",
                tr!(COMMIT_REVIEW_DIFF_BEFORE_COMMIT_COMMIT),
                review,
                Some(tr!(COMMIT_WHEN_OFF_COMMIT_OR_ENTER_COMMITS_IMMEDIATELY).to_owned()),
                cx,
                move |view, _, window, cx| {
                    view.commit_review_before = !review;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
            super::overlay::marked_menu_item(
                "co-signoff",
                tr!(COMMIT_ADD_SIGNED_OFF_COMMIT),
                sign_off,
                None,
                cx,
                move |view, _, window, cx| {
                    view.commit_sign_off = !sign_off;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            super::overlay::marked_menu_item(
                "co-no-verify",
                tr!(COMMIT_SKIP_CHECKS_NO_VERIFY_COMMIT),
                no_verify,
                None,
                cx,
                move |view, _, window, cx| {
                    view.commit_no_verify = !no_verify;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
            super::overlay::marked_menu_item(
                "co-conventional",
                tr!(COMMIT_SHOW_CONVENTIONAL_COMMIT_PREFIXES_COMMIT),
                conv,
                None,
                cx,
                move |view, _, window, cx| {
                    view.commit_show_conventional = !conv;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
        ]
    }

    pub(super) fn working_patch_available(&self) -> bool {
        self.workspace.panel == Panel::Commit
    }

    pub(super) fn working_patch_open(&self) -> bool {
        self.task_workspace_active && self.working_patch_available()
    }

    pub(super) fn show_working_patch(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active && self.graph_worktree {
            self.dispatch(Action::ShowPanel(Panel::Repositories), cx);
            self.refresh_app_menus(cx);
            return;
        }
        self.task_workspace_active = active && self.working_patch_available();
        cx.notify();
    }

    pub(super) fn working_view_options(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = Vec::from(self.whitespace_options(cx));
        items.push(menu_item(
            "working-view-context",
            super::checked_option(
                self.workspace.daily.diff_full_context,
                tr!(COMMON_SHOW_FULL_FILE),
            ),
            None,
            cx,
            |view, _, window, cx| {
                view.close_overlay(window, cx);
                view.dispatch_daily(
                    DailyAction::SetDiffFullContext(!view.workspace.daily.diff_full_context),
                    cx,
                );
            },
        ));
        items
    }

    fn working_view_controls(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let controls = div().flex().flex_shrink_0().items_center().gap(px(6.));
        if compact {
            let split = self.diff_side_by_side;
            return controls
                .child(
                    command_button(
                        "working-layout",
                        if split {
                            tr!(COMMON_SPLIT)
                        } else {
                            tr!(COMMON_UNIFIED_CHANGE)
                        },
                        false,
                        true,
                    )
                    .h(px(23.))
                    .px(px(6.))
                    .text_size(px(11.))
                    .tooltip(tooltip(
                        if split {
                            tr!(COMMON_SWITCH_UNIFIED_DIFF)
                        } else {
                            tr!(COMMON_SWITCH_SPLIT_DIFF)
                        }
                        .to_owned(),
                    ))
                    .on_click(
                        cx.listener(move |view, _, _, cx| view.set_diff_side_by_side(!split, cx)),
                    ),
                )
                .child(
                    icon_button(
                        "working-view-menu",
                        Icon::Settings,
                        tr!(COMMIT_DIFF_VIEW_OPTIONS),
                    )
                    .size(px(24.))
                    .when(
                        self.diff_ignore_whitespace
                            || self.diff_show_whitespace
                            || self.workspace.daily.diff_full_context,
                        |b| b.bg(rgb(theme().brand_bg)),
                    )
                    .on_click(cx.listener(
                        |view, e: &gpui::ClickEvent, window, cx| {
                            view.open_menu(MenuKind::WorkingDiffView, e.position(), window, cx)
                        },
                    )),
                );
        }
        controls
            .child(self.diff_whitespace_controls("working-diff-ws", true, cx))
            .child(self.diff_context_toggle(
                "working-diff-context",
                self.workspace.daily.diff_full_context,
                true,
                None,
                |view, full, cx| view.dispatch_daily(DailyAction::SetDiffFullContext(full), cx),
                cx,
            ))
            .child(self.diff_mode_toggle("working-diff-mode", cx))
    }

    pub(super) fn working_patch(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let Some((side, path)) = &self.workspace.daily.selection else {
            let state = &self.workspace.daily;
            return if state.changes_loading {
                workspace_empty(
                    Icon::Refresh,
                    tr!(COMMIT_READING_WORKING_TREE),
                    tr!(COMMIT_CHECKING_INDEX_LOCAL_FILES),
                )
            } else if let Some(error) = &state.error {
                workspace_empty(Icon::File, tr!(COMMIT_FAILED_LOAD_CHANGES), error.clone())
            } else {
                workspace_empty(
                    Icon::File,
                    tr!(COMMIT_NO_CHANGES_PREVIEW),
                    tr!(COMMIT_EDIT_PROJECT_FILE_REVIEW_STAGE_ITS_CHANGES_HERE),
                )
            };
        };
        let path = path.to_string_lossy().into_owned();
        let state = &self.workspace.daily;
        let patch = self.daily_ui.patch.as_ref();
        let image = patch.and_then(|p| self.images.working(&p.diff));
        let picture = image.is_some();
        let side = patch.map_or(*side, |p| p.diff.side);
        let path_display = patch.map_or_else(|| path.clone(), |patch| path_label(&patch.diff.file));
        let diff_count = patch.map_or(0, |p| {
            if self.diff_side_by_side {
                p.patch.diff_blocks.len()
            } else {
                p.patch.unified_block_rows.len()
            }
        });
        let diff_count_label = (diff_count > 0).then(|| tr_format!(DiffCount, diff_count));
        let undo_count = self
            .daily_ui
            .local_undo_target
            .as_ref()
            .filter(|(wt, p)| {
                self.active_worktree() == Some(wt)
                    && self
                        .workspace
                        .daily
                        .selection
                        .as_ref()
                        .is_some_and(|(_, sel)| sel == p)
            })
            .map_or(0, |_| self.daily_ui.local_undo_stack.len());
        let undo_enabled = undo_count > 0
            && self.daily_can_write()
            && !self.daily_ui.applying_block
            && !state.diff_loading;

        let toolbar = div()
            .flex()
            .h(rems(2.35))
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .px(rems(1.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                command_button("working-diff-prev", "↑", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .aria_label(tr!(COMMON_PREVIOUS_DIFFERENCE))
                    .tooltip(tooltip(tr!(COMMON_PREVIOUS_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(-1, cx);
                        }))
                    }),
            )
            .child(
                command_button("working-diff-next", "↓", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .aria_label(tr!(COMMON_NEXT_DIFFERENCE))
                    .tooltip(tooltip(tr!(COMMON_NEXT_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(1, cx);
                        }))
                    }),
            )
            .children(
                diff_count_label
                    .filter(|_| width >= px(435.) || undo_count == 0)
                    .map(|lbl| {
                        div()
                            .flex_shrink_0()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(11.))
                            .text_color(rgb(theme().muted))
                            .child(lbl)
                    }),
            )
            .when(undo_count > 0, |bar| {
                let undo_label = tr_format!(CommonUndo, undo_count);
                bar.child(
                    command_button("working-diff-undo", undo_label, false, undo_enabled)
                        .h(px(23.))
                        .tooltip(tooltip(
                            tr!(COMMIT_UNDO_LAST_REVERTED_LOCAL_DIFF_BLOCK).to_owned(),
                        ))
                        .when(undo_enabled, |btn| {
                            btn.on_click(cx.listener(|view, _, _, cx| {
                                view.undo_working_diff_block(cx);
                            }))
                        }),
                )
            })
            .child(div().flex_1())
            .children(
                patch
                    .filter(|p| !conflicts::both_modified(&p.diff))
                    .map(|patch| self.working_patch_commands(patch, cx)),
            );
        let show_ws_banner = !picture
            && patch.is_some_and(|p| p.diff.ignore_whitespace && !p.patch.lines.is_empty());
        let content = match patch {
            _ if picture => self.image_preview(image.as_ref().unwrap(), width < px(580.), cx),
            _ if (state.changes_loading
                || state.diff_loading
                || self.daily_ui.patch_loader.pending())
                && patch.is_none() =>
            {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            Some(patch) if !patch.patch.lines.is_empty() => self.working_patch_list(patch, cx),
            Some(patch) if patch.diff.ignore_whitespace || state.diff_ignore_whitespace => {
                self.diff_ignored_whitespace_empty("working-diff-ws-empty", cx)
            }
            Some(_) => empty(tr!(COMMIT_NO_DISPLAYABLE_TEXT_DIFF_FILE)).into_any_element(),
            _ if state.diff_loading => {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            None => empty(tr!(COMMIT_DIFF_UNAVAILABLE)).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(
                workspace_header(
                    tr!(COMMIT_WORKING_TREE_DIFF),
                    format!("{}  ·  {path_display}", side_label(side)),
                )
                .when(!picture, |d| {
                    d.child(
                        self.working_view_controls(
                            width < px(640. * self.ui_scale as f32 / 100.),
                            cx,
                        ),
                    )
                })
                .child(
                    icon_button(
                        "fullscreen-working-diff",
                        Icon::Maximize,
                        tr!(COMMON_FULLSCREEN_FULL_FILE_DIFF),
                    )
                    .size(px(24.))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.enter_fullscreen_diff(
                            FullscreenDiffSource::Working,
                            !picture || view.workspace.daily.diff_full_context,
                            None,
                            window,
                            cx,
                        );
                    })),
                ),
            )
            .child(toolbar)
            .children(
                patch
                    .filter(|p| conflicts::both_modified(&p.diff))
                    .map(|p| self.conflict_toolbar(&p.diff, cx)),
            )
            .when(show_ws_banner, |panel| {
                panel.child(self.working_ignore_whitespace_banner("working-ignore-ws-banner", cx))
            })
            .child(content)
    }

    pub(super) fn render_fullscreen_working_diff(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some((side, path)) = self.workspace.daily.selection.clone() else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .bg(rgb(theme().panel))
                .child(
                    self.fullscreen_header_shell(cx).child(
                        self.fullscreen_drag_region().child(
                            elide(tr!(COMMIT_WORKING_TREE_DIFF_COMMIT))
                                .flex_1()
                                .min_w_0(),
                        ),
                    ),
                )
                .child(empty(tr!(COMMIT_NO_WORKING_TREE_FILE_SELECTED)));
        };
        let state = &self.workspace.daily;
        let patch = self.daily_ui.patch.as_ref();
        let image = patch.and_then(|p| self.images.working(&p.diff));
        let picture = image.is_some();
        let path_display = patch.map_or_else(
            || path.to_string_lossy().into_owned(),
            |p| path_label(&p.diff.file),
        );
        let side_files = state.changes.as_ref().map(|snap| match side {
            DiffSide::Staged => &snap.staged,
            DiffSide::Unstaged => &snap.unstaged,
        });
        let current_idx = side_files.and_then(|files| files.iter().position(|f| f.path == path));
        let prev_path = current_idx
            .filter(|&i| i > 0)
            .and_then(|i| side_files.and_then(|files| files.get(i - 1)))
            .map(|f| f.path.clone());
        let next_path = current_idx
            .and_then(|i| side_files.and_then(|files| files.get(i + 1)))
            .map(|f| f.path.clone());
        let counter =
            current_idx.and_then(|i| side_files.map(|f| format!("{} / {}", i + 1, f.len())));
        let nav_snapshot = state.changes.clone();

        let diff_count = patch.map_or(0, |p| {
            if self.diff_side_by_side {
                if self.workspace.daily.diff_full_context {
                    p.patch.visible_diff_blocks.len()
                } else {
                    p.patch.diff_blocks.len()
                }
            } else {
                p.patch.unified_block_rows.len()
            }
        });
        let diff_count_label = (diff_count > 0).then(|| tr_format!(DiffCount, diff_count));
        let undo_count = self
            .daily_ui
            .local_undo_target
            .as_ref()
            .filter(|(wt, p)| {
                self.active_worktree() == Some(wt)
                    && self
                        .workspace
                        .daily
                        .selection
                        .as_ref()
                        .is_some_and(|(_, sel)| sel == p)
            })
            .map_or(0, |_| self.daily_ui.local_undo_stack.len());
        let undo_enabled = undo_count > 0
            && self.daily_can_write()
            && !self.daily_ui.applying_block
            && !state.diff_loading;

        let header = self
            .fullscreen_header_shell(cx)
            .child(
                command_button("fs-working-prev-diff", "↑", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .tooltip(tooltip(tr!(COMMON_PREVIOUS_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(-1, cx);
                        }))
                    }),
            )
            .child(
                command_button("fs-working-next-diff", "↓", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .tooltip(tooltip(tr!(COMMON_NEXT_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(1, cx);
                        }))
                    }),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(14.))
                    .mx(px(2.))
                    .bg(rgb(theme().border)),
            )
            .child(
                command_button(
                    "fs-working-prev-file",
                    "←",
                    false,
                    prev_path.is_some() && nav_snapshot.is_some(),
                )
                .h(px(23.))
                .px(px(7.))
                .tooltip(tooltip(tr!(COMMON_PREVIOUS_FILE).to_owned()))
                .when_some(
                    prev_path.zip(nav_snapshot.clone()),
                    |btn, (prev, snap)| {
                        btn.on_click(cx.listener(move |view, _, _, cx| {
                            view.dispatch_daily(
                                DailyAction::OpenChange {
                                    snapshot: snap.clone(),
                                    side,
                                    path: prev.clone(),
                                },
                                cx,
                            );
                        }))
                    },
                ),
            )
            .when_some(counter, |bar, text| {
                bar.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(text),
                )
            })
            .child(
                command_button(
                    "fs-working-next-file",
                    "→",
                    false,
                    next_path.is_some() && nav_snapshot.is_some(),
                )
                .h(px(23.))
                .px(px(7.))
                .tooltip(tooltip(tr!(COMMON_NEXT_FILE).to_owned()))
                .when_some(next_path.zip(nav_snapshot), |btn, (next, snap)| {
                    btn.on_click(cx.listener(move |view, _, _, cx| {
                        view.dispatch_daily(
                            DailyAction::OpenChange {
                                snapshot: snap.clone(),
                                side,
                                path: next.clone(),
                            },
                            cx,
                        );
                    }))
                }),
            )
            .child(
                self.fullscreen_drag_region()
                    .child(pill(
                        side_label(side),
                        if side == DiffSide::Staged {
                            theme().brand_bg
                        } else {
                            theme().accent_bg
                        },
                        if side == DiffSide::Staged {
                            theme().brand_border
                        } else {
                            theme().accent_border
                        },
                        if side == DiffSide::Staged {
                            theme().brand_text
                        } else {
                            theme().link
                        },
                    ))
                    .child(
                        elide(path_display)
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .when(state.diff_loading && patch.is_none(), |bar| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr!(COMMON_LOADING_ACTION)),
                        )
                    })
                    .when_some(diff_count_label, |bar, lbl| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .text_size(px(11.5))
                                .text_color(rgb(theme().muted))
                                .child(lbl),
                        )
                    }),
            )
            .when(undo_count > 0, |bar| {
                let undo_label = tr_format!(CommonUndo, undo_count);
                bar.child(
                    command_button("fs-working-diff-undo", undo_label, false, undo_enabled)
                        .h(px(23.))
                        .tooltip(tooltip(
                            tr!(COMMIT_UNDO_LAST_REVERTED_LOCAL_DIFF_BLOCK).to_owned(),
                        ))
                        .when(undo_enabled, |btn| {
                            btn.on_click(cx.listener(|view, _, _, cx| {
                                view.undo_working_diff_block(cx);
                            }))
                        }),
                )
            })
            .when(!picture, |d| {
                d.child(
                    self.working_view_controls(width < px(1100. * self.ui_scale as f32 / 100.), cx),
                )
            })
            .children(
                patch
                    .filter(|p| !conflicts::both_modified(&p.diff))
                    .map(|p| self.working_patch_commands(p, cx)),
            );

        let show_ws_banner = !picture
            && patch.is_some_and(|p| p.diff.ignore_whitespace && !p.patch.lines.is_empty());
        let content = match patch {
            _ if picture => self.image_preview(image.as_ref().unwrap(), width < px(580.), cx),
            _ if (state.diff_loading || self.daily_ui.patch_loader.pending())
                && patch.is_none() =>
            {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            Some(patch) if !patch.patch.lines.is_empty() => self.working_patch_list(patch, cx),
            Some(patch) if patch.diff.ignore_whitespace || state.diff_ignore_whitespace => {
                self.diff_ignored_whitespace_empty("fs-working-diff-ws-empty", cx)
            }
            Some(_) => empty(tr!(COMMIT_NO_DISPLAYABLE_TEXT_DIFF_FILE)).into_any_element(),
            _ if state.diff_loading => {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            None => empty(tr!(COMMIT_DIFF_UNAVAILABLE)).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme().panel))
            .child(header)
            .children(
                patch
                    .filter(|p| conflicts::both_modified(&p.diff))
                    .map(|p| self.conflict_toolbar(&p.diff, cx)),
            )
            .when(show_ws_banner, |panel| {
                panel
                    .child(self.working_ignore_whitespace_banner("fs-working-ignore-ws-banner", cx))
            })
            .child(content)
    }

    fn working_patch_commands(&self, patch: &WorkingPatch, cx: &mut Context<Self>) -> Div {
        let writable =
            self.daily_can_write() && self.files_ready() && !self.workspace.daily.diff_loading;
        let diff = &patch.diff;
        let ignore_ws = diff.ignore_whitespace || self.workspace.daily.diff_ignore_whitespace;
        let hunks = if ignore_ws {
            0
        } else {
            self.daily_ui.selected_hunks.len()
        };
        let update = if diff.side == DiffSide::Staged {
            tr!(COMMIT_UNSTAGE)
        } else {
            tr!(COMMIT_STAGE_COMMIT)
        };
        let group = self.working_group().filter(|_| hunks == 0);
        let index_label = if group.is_some() {
            if diff.side == DiffSide::Staged {
                tr!(COMMIT_UNSTAGE_SELECTION).to_owned()
            } else {
                tr!(COMMIT_STAGE_SELECTION).to_owned()
            }
        } else if hunks == 0 {
            tr_format!(CommitFile, update)
        } else {
            tr_format!(CommitHunks, update, hunks)
        };
        let conflicted = matches!(diff.file.kind, ChangeKind::Conflicted(_));
        if conflicted && group.is_none() {
            let resolve_path = diff.file.path.clone();
            return div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .child(
                    command_button(
                        "working-resolve-conflict",
                        tr!(COMMON_RESOLVE_CONFLICT_ACTION),
                        true,
                        writable,
                    )
                    .when(writable, |button| {
                        button.on_click(cx.listener(move |view, _, window, cx| {
                            view.open_resolve_conflict_dialog(resolve_path.clone(), window, cx);
                        }))
                    }),
                );
        }
        let writable =
            writable && group.is_none_or(|g| g.can_index(diff.side == DiffSide::Unstaged));
        let expected_group = group.map(Rc::downgrade);
        let update_diff = diff.clone();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .child(
                command_button("update-index", index_label, true, writable).when(
                    writable,
                    |button| {
                        button.on_click(cx.listener(move |view, _, window, cx| {
                            if view.daily_can_write()
                                && same_arc(view.workspace.daily.diff.as_ref(), Some(&update_diff))
                            {
                                if let Some(expected) = &expected_group {
                                    if view
                                        .working_group()
                                        .is_some_and(|g| expected.as_ptr() == Rc::as_ptr(g))
                                    {
                                        view.run_workflow(
                                            if update_diff.side == DiffSide::Staged {
                                                Command::Unstage
                                            } else {
                                                Command::Stage
                                            },
                                            window,
                                            cx,
                                        );
                                    }
                                    return;
                                }
                                view.clear_inclusion_overrides(
                                    draft_key(&update_diff.worktree),
                                    std::slice::from_ref(&update_diff.file.path),
                                );
                                let hunks = if update_diff.ignore_whitespace
                                    || view.workspace.daily.diff_ignore_whitespace
                                {
                                    Vec::new()
                                } else {
                                    view.daily_ui.selected_hunks.iter().copied().collect()
                                };
                                view.dispatch_daily(
                                    DailyAction::UpdateIndex {
                                        diff: update_diff.clone(),
                                        hunks,
                                    },
                                    cx,
                                );
                            }
                        }))
                    },
                ),
            )
            .child(
                icon_button(
                    "working-file-more",
                    Icon::More,
                    tr!(COMMON_MORE_FILE_ACTIONS),
                )
                .on_click(cx.listener(
                    |view, ev: &gpui::ClickEvent, window, cx| {
                        view.open_menu(MenuKind::WorkingDiffActions, ev.position(), window, cx)
                    },
                )),
            )
    }

    pub(super) fn working_diff_menu_items(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.workspace.daily.diff_loading || self.workspace.daily.changes_loading {
            return Vec::new();
        }
        let Some(patch) = &self.daily_ui.patch else {
            return Vec::new();
        };
        let diff = patch.diff.clone();
        let hunks = self.daily_ui.selected_hunks.len();
        if hunks == 0
            && let Some(group) = self.working_group()
        {
            return self.working_group_menu(group, cx);
        }
        let label = if hunks == 0 {
            tr!(COMMIT_ONLY_FILE_ACTION).to_owned()
        } else {
            tr_format!(CommitSelectedHunksAction, hunks)
        };
        let mut items = Vec::new();
        if self.draft_ready(cx) && !self.has_ongoing_operation() && self.daily_can_write() {
            let commit = diff.clone();
            items.push(menu_item(
                "commit-selection",
                label,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if same_arc(view.workspace.daily.diff.as_ref(), Some(&commit)) {
                        view.prepare_commit(Some(commit.clone()), false, window, cx);
                    }
                },
            ));
        }
        let shelf = diff.clone();
        items.push(menu_item(
            "shelve-working-file",
            tr!(COMMIT_SHELVE_FILE_ACTION_COMMIT),
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                if same_arc(view.workspace.daily.diff.as_ref(), Some(&shelf)) {
                    view.open_shelve_dialog(vec![shelf.file.path.clone()], window, cx);
                }
            },
        ));
        items.push(menu_rule());
        items.push(menu_item(
            "rollback-working-file",
            tr!(COMMIT_DISCARD_CHANGES_FILE_ACTION),
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                if same_arc(view.workspace.daily.diff.as_ref(), Some(&diff))
                    && view.daily_can_write()
                {
                    view.open_rollback_dialog(
                        diff.head.clone(),
                        diff.side,
                        diff.file.clone(),
                        window,
                        cx,
                    );
                }
            },
        ));
        items
    }

    fn working_diff_block_actions(
        &self,
        patch: &WorkingPatch,
        cx: &mut Context<Self>,
    ) -> Option<DiffBlockActions> {
        let diff = &patch.diff;
        if matches!(
            diff.file.kind,
            ChangeKind::Conflicted(_) | ChangeKind::TypeChanged | ChangeKind::Untracked
        ) {
            return None;
        }
        if !patch.applicable
            || diff.ignore_whitespace
            || self.workspace.daily.diff_ignore_whitespace
        {
            return None;
        }
        let disabled = !self.daily_can_write()
            || self.daily_ui.applying_block
            || self.workspace.daily.diff_loading
            || self.workspace.daily.changes_loading;

        match diff.side {
            DiffSide::Unstaged => {
                let weak_revert = cx.entity().downgrade();
                let revert_diff = diff.clone();
                let on_revert = Rc::new(
                    move |block_idx: usize,
                          append: bool,
                          _window: &mut Window,
                          cx: &mut gpui::App| {
                        let _ = weak_revert.update(cx, |view, cx| {
                            view.revert_working_diff_block(
                                revert_diff.clone(),
                                block_idx,
                                append,
                                cx,
                            );
                        });
                    },
                );
                let weak_stage = cx.entity().downgrade();
                let stage_diff = diff.clone();
                let on_stage = Rc::new(
                    move |block_idx: usize,
                          _append: bool,
                          _window: &mut Window,
                          cx: &mut gpui::App| {
                        let _ = weak_stage.update(cx, |view, cx| {
                            view.apply_working_diff_block_to_index(
                                stage_diff.clone(),
                                block_idx,
                                false,
                                cx,
                            );
                        });
                    },
                );
                Some(DiffBlockActions {
                    id_prefix: "work-unstaged-blk",
                    disabled,
                    left_to_right: Some(on_revert),
                    left_icon: Icon::DiffRevert,
                    left_tone: DiffActionTone::Revert,
                    left_tooltip: working_unstaged_revert_tooltip,
                    right_to_left: Some(on_stage),
                    right_icon: Icon::DiffApplyLeft,
                    right_tone: DiffActionTone::Stage,
                    right_tooltip: working_unstaged_stage_tooltip,
                })
            }
            DiffSide::Staged => {
                let weak_unstage = cx.entity().downgrade();
                let unstage_diff = diff.clone();
                let on_unstage = Rc::new(
                    move |block_idx: usize,
                          append: bool,
                          _window: &mut Window,
                          cx: &mut gpui::App| {
                        let _ = weak_unstage.update(cx, |view, cx| {
                            view.apply_working_diff_block_to_index(
                                unstage_diff.clone(),
                                block_idx,
                                append,
                                cx,
                            );
                        });
                    },
                );
                Some(DiffBlockActions {
                    id_prefix: "work-staged-blk",
                    disabled,
                    left_to_right: Some(on_unstage),
                    left_icon: Icon::DiffRevert,
                    left_tone: DiffActionTone::Revert,
                    left_tooltip: working_staged_unstage_tooltip,
                    right_to_left: None,
                    right_icon: Icon::DiffApplyLeft,
                    right_tone: DiffActionTone::Stage,
                    right_tooltip: working_empty_tooltip,
                })
            }
        }
    }

    pub(super) fn jump_working_diff_block(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(patch) = self.daily_ui.patch.as_ref() else {
            return;
        };
        let mode = patch.mode(self.diff_side_by_side);
        let total = match mode {
            DiffRulerMode::SplitVisible => patch.patch.visible_diff_blocks.len(),
            DiffRulerMode::SplitAll => patch.patch.diff_blocks.len(),
            DiffRulerMode::Unified => patch.patch.unified_block_rows.len(),
        };
        if total == 0 {
            return;
        }
        let next = if delta >= 0 {
            (self.daily_ui.diff_block_idx + delta as usize) % total
        } else {
            (self.daily_ui.diff_block_idx + total - ((-delta) as usize % total)) % total
        };
        self.daily_ui.diff_block_idx = next;
        let row = match mode {
            DiffRulerMode::SplitVisible => patch.patch.visible_diff_blocks[next].start_row,
            DiffRulerMode::SplitAll => patch.patch.diff_blocks[next].start_row,
            DiffRulerMode::Unified => patch.patch.unified_block_rows[next],
        };
        patch.patch.move_to_change(mode, row);
        self.daily_ui
            .patch_scroll
            .scroll_to_item(row, ScrollStrategy::Center);
        cx.notify();
    }

    fn revert_working_diff_block(
        &mut self,
        diff: Arc<ChangeDiff>,
        block_index: usize,
        append: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write()
            || self.daily_ui.applying_block
            || diff.ignore_whitespace
            || self.workspace.daily.diff_ignore_whitespace
            || !same_arc(self.workspace.daily.diff.as_ref(), Some(&diff))
        {
            return;
        }
        self.daily_ui.applying_block = true;
        cx.notify();

        let target = diff.worktree.clone();
        let root = target.root.clone();
        let path = diff.file.path.clone();
        let raw_diff = diff.text.clone();
        cx.spawn(async move |this, cx| {
            let write_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    diff_apply::apply_diff_block_to_local_file(
                        &root,
                        &write_path,
                        &raw_diff,
                        block_index,
                        append,
                    )
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.daily_ui.applying_block = false;
                match result {
                    Ok(outcome) => {
                        let key = (target.clone(), path.clone());
                        if view.daily_ui.local_undo_target.as_ref() != Some(&key) {
                            view.daily_ui.local_undo_target = Some(key);
                            view.daily_ui.local_undo_stack.clear();
                        }
                        let cacheable = outcome
                            .previous_bytes
                            .as_ref()
                            .is_none_or(|b| b.len() <= MAX_WORKING_UNDO_BYTES);
                        if cacheable {
                            view.daily_ui.local_undo_stack.push(outcome.previous_bytes);
                            while view.daily_ui.local_undo_stack.len() > MAX_WORKING_UNDO_STEPS
                                || (view
                                    .daily_ui
                                    .local_undo_stack
                                    .iter()
                                    .map(|e| e.as_ref().map_or(0, Vec::len))
                                    .sum::<usize>()
                                    > MAX_WORKING_UNDO_TOTAL_BYTES
                                    && view.daily_ui.local_undo_stack.len() > 1)
                            {
                                view.daily_ui.local_undo_stack.remove(0);
                            }
                        }
                        view.notice = Some(if append {
                            tr_format!(CommitAppendedIndexBlock, path = path.display())
                        } else {
                            tr_format!(CommitRevertedDiffBlock, path = path.display())
                        });
                        view.dispatch_daily(DailyAction::ReloadChanges, cx);
                    }
                    Err(err) => {
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn undo_working_diff_block(&mut self, cx: &mut Context<Self>) {
        if !self.daily_can_write() || self.daily_ui.applying_block {
            return;
        }
        let Some((target, path)) = self.daily_ui.local_undo_target.clone() else {
            return;
        };
        let Some(snapshot) = self.daily_ui.local_undo_stack.pop() else {
            return;
        };
        self.daily_ui.applying_block = true;
        cx.notify();

        let root = target.root.clone();
        let write_path = path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    diff_apply::restore_local_file_bytes(&root, &write_path, snapshot.as_deref())
                        .map_err(|err| (err, snapshot))
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.daily_ui.applying_block = false;
                match res {
                    Ok(()) => {
                        view.notice =
                            Some(tr_format!(CommitUndidBlockRevert, path = path.display()));
                        view.dispatch_daily(DailyAction::ReloadChanges, cx);
                    }
                    Err((err, snapshot)) => {
                        view.daily_ui.local_undo_stack.push(snapshot);
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_working_diff_block_to_index(
        &mut self,
        diff: Arc<ChangeDiff>,
        block_index: usize,
        append: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write()
            || self.daily_ui.applying_block
            || diff.ignore_whitespace
            || self.workspace.daily.diff_ignore_whitespace
            || !same_arc(self.workspace.daily.diff.as_ref(), Some(&diff))
        {
            return;
        }
        self.daily_ui.applying_block = true;
        cx.notify();

        let target = diff.worktree.clone();
        let target_key = draft_key(&target);
        let side = diff.side;
        let path = diff.file.path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    staging::apply_diff_block_to_index(&target, &diff, block_index, append)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.daily_ui.applying_block = false;
                match result {
                    Ok(()) => {
                        view.clear_inclusion_overrides(target_key, std::slice::from_ref(&path));
                        view.notice = Some(match side {
                            DiffSide::Unstaged => {
                                tr_format!(CommitStagedSelectedDiffBlock, path = path.display())
                            }
                            DiffSide::Staged => {
                                tr_format!(CommitUnstagedSelectedDiffBlock, path = path.display())
                            }
                        });
                        view.dispatch_daily(DailyAction::ReloadChanges, cx);
                    }
                    Err(err) => {
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn working_patch_list(&self, patch: &WorkingPatch, cx: &mut Context<Self>) -> AnyElement {
        let verified = same_arc(self.workspace.daily.diff.as_ref(), Some(&patch.diff));
        let content = self.working_patch_rows(patch, cx);
        if verified {
            return content;
        }
        // Use identical hunk geometry. A display-only preview cannot receive
        // pointer events, keyboard hunk actions, or mutation callbacks.
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(content)
            .child(div().absolute().inset_0().occlude())
            .into_any_element()
    }

    fn working_patch_rows(&self, patch: &WorkingPatch, cx: &mut Context<Self>) -> AnyElement {
        let block_actions = self.working_diff_block_actions(patch, cx);
        if self.diff_side_by_side {
            let full_context = patch.diff.full_context;
            let (left_label, right_label) = match patch.diff.side {
                DiffSide::Staged => (tr!(COMMIT_HEAD), tr!(COMMIT_STAGED_INDEX)),
                DiffSide::Unstaged if conflicts::both_modified(&patch.diff) => {
                    (tr!(CONFLICT_OURS), tr!(COMMIT_WORKING_TREE))
                }
                DiffSide::Unstaged => (tr!(COMMIT_INDEX), tr!(COMMIT_WORKING_TREE)),
            };
            let ruler_scroll = self.daily_ui.patch_scroll.clone();
            let sel_patch = patch.patch.clone();
            let sel_scroll = self.daily_ui.patch_scroll.clone();
            let selection_host = (!self.workspace.daily.diff_loading)
                .then(|| self.diff_selection_host(&patch.patch, cx));
            let h_scroll = patch.patch.h_scroll.clone();
            let center_w = block_actions
                .as_ref()
                .map_or(SplitActionColumns::NONE, DiffBlockActions::columns)
                .center_width();
            let list_actions = block_actions.clone();
            let mode = patch.mode(self.diff_side_by_side);
            let row_count = if full_context {
                patch.patch.visible_split_rows.len()
            } else {
                patch.patch.split_rows.len()
            };
            let list_wrap = div().flex_1().min_h_0().min_w_0().flex().flex_col().child(
                uniform_list(
                    "working-patch-split-lines",
                    row_count,
                    cx.processor(move |view, range: Range<usize>, _, cx| {
                        let Some(patch) = view.daily_ui.patch.as_ref() else {
                            return Vec::new();
                        };
                        let scroll_x = patch.patch.h_scroll.offset();
                        let syntax_guard = patch.patch.borrow_syntax();
                        range
                            .filter_map(|vis_or_raw| {
                                let index = if full_context {
                                    *patch.patch.visible_split_rows.get(vis_or_raw)?
                                } else {
                                    vis_or_raw
                                };
                                let row = patch.patch.split_rows.get(index)?;
                                if !full_context
                                    && let Some(id) = patch.split_headers.get(&index)
                                    && let SplitDiffRow::Banner { text, .. } = row
                                {
                                    Some(view.hunk_row(patch, *id, text.as_ref(), cx))
                                } else {
                                    let meta = patch.patch.split_meta.get(index);
                                    let (left_syntax, right_syntax) = syntax_guard
                                        .as_ref()
                                        .map_or((&[][..], &[][..]), |s| s.split_at(index));
                                    Some(
                                        row.render_modern_with_actions(
                                            meta,
                                            scroll_x,
                                            left_syntax,
                                            right_syntax,
                                            list_actions.as_ref(),
                                            index,
                                            Some(&patch.patch.selection),
                                        )
                                        .into_any_element(),
                                    )
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.daily_ui.patch_scroll)
                .flex_1()
                .min_h_0()
                .min_w_0(),
            );
            let container = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .bg(rgb(theme().panel))
                .child(split_column_header_with_center(
                    left_label,
                    right_label,
                    Some(&h_scroll),
                    center_w,
                ))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .child(attach_diff_selection_handlers(
                            list_wrap,
                            sel_patch,
                            sel_scroll,
                            selection_host,
                            mode,
                            true,
                        ))
                        .child(diff_overview_ruler(&patch.patch, ruler_scroll, mode)),
                )
                .children(split_horizontal_scrollbar_with_center(&h_scroll, center_w));
            return attach_split_hscroll_handlers(container, h_scroll).into_any_element();
        }
        let full_context = patch.diff.full_context;
        let ruler_scroll = self.daily_ui.patch_scroll.clone();
        let sel_patch = patch.patch.clone();
        let sel_scroll = self.daily_ui.patch_scroll.clone();
        let selection_host = (!self.workspace.daily.diff_loading)
            .then(|| self.diff_selection_host(&patch.patch, cx));
        let list_wrap = div().flex_1().min_h_0().min_w_0().flex().flex_col().child(
            uniform_list(
                "working-patch-lines",
                patch.patch.lines.len(),
                cx.processor(move |view, range: Range<usize>, _, cx| {
                    let Some(patch) = view.daily_ui.patch.as_ref() else {
                        return Vec::new();
                    };
                    let syntax_guard = patch.patch.borrow_syntax();
                    range
                        .filter_map(|index| {
                            let line = patch.patch.lines.get(index)?;
                            Some(
                                if !full_context && let Some(id) = patch.headers.get(&index) {
                                    view.hunk_row(patch, *id, line.text.as_ref(), cx)
                                } else {
                                    let block_start = patch
                                        .patch
                                        .unified_block_starts
                                        .get(index)
                                        .copied()
                                        .flatten();
                                    let spans = syntax_guard
                                        .as_ref()
                                        .map_or(&[][..], |s| s.unified_at(index));
                                    line.row_with_options(
                                        spans,
                                        block_start,
                                        block_actions.as_ref(),
                                        index,
                                        None,
                                        Some(&patch.patch.selection),
                                        UnifiedGutter::Both,
                                    )
                                    .into_any_element()
                                },
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .with_width_from_item(patch.patch.longest)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .track_scroll(&self.daily_ui.patch_scroll)
            .flex_1()
            .min_h_0()
            .min_w_0(),
        );
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .bg(rgb(theme().panel))
            .child(attach_diff_selection_handlers(
                list_wrap,
                sel_patch,
                sel_scroll,
                selection_host,
                DiffRulerMode::Unified,
                true,
            ))
            .child(diff_overview_ruler(
                &patch.patch,
                ruler_scroll,
                DiffRulerMode::Unified,
            ))
            .into_any_element()
    }

    fn hunk_row(
        &self,
        patch: &WorkingPatch,
        id: usize,
        title: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ignore_ws = patch.diff.ignore_whitespace || self.workspace.daily.diff_ignore_whitespace;
        let selected = !ignore_ws && self.daily_ui.selected_hunks.contains(&id);
        let toggled = if selected {
            Toggled::True
        } else {
            Toggled::False
        };
        let diff = patch.diff.clone();
        let target_line = patch.diff.hunks.get(id).map(|h| h.new_start);
        let label = format!("{} {}  {title}", tr!(COMMIT_HUNK), id + 1);
        let t = theme();
        let can_fullscreen_hunk =
            !self.workspace.daily.diff_full_context && target_line.is_some_and(|l| l > 0);
        div()
            .id(("working-hunk", id))
            .role(Role::CheckBox)
            .aria_label(label.clone())
            .aria_toggled(toggled)
            .tab_index(0)
            .w_full()
            .h(px(githalo::code_style::row_height_px()))
            .overflow_hidden()
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(6.))
            .bg(rgb(if selected { t.active } else { t.diff_hunk_bg }))
            .text_color(rgb(t.link))
            .text_size(px(
                (githalo::code_style::font_size_px() * 0.92).clamp(11.0, 16.0)
            ))
            .whitespace_nowrap()
            .when(!ignore_ws, |row| {
                row.selectable_button_feedback(selected)
                    .focus_visible(|r| r.bg(rgb(theme().active)))
                    .child(check_indicator(selected))
            })
            .when(ignore_ws, |row| {
                row.opacity(0.68).tooltip(tooltip(
                    tr!(COMMIT_HUNK_SELECTION_DISABLED_WHILE_IGNORE_WHITESPACE_ACTIVE).to_owned(),
                ))
            })
            .child(elide(label).flex_1().min_w_0())
            .when(can_fullscreen_hunk, |row| {
                row.child(
                    div()
                        .id(("working-hunk-fullscreen", id))
                        .block_mouse_except_scroll()
                        .role(Role::Button)
                        .tab_index(0)
                        .cursor_pointer()
                        .flex_shrink_0()
                        .h(px(17.))
                        .px(px(7.))
                        .rounded(px(999.))
                        .bg(rgb(t.card))
                        .border_1()
                        .border_color(rgb(t.border_strong))
                        .text_size(px(10.))
                        .text_color(rgb(t.brand_text))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .tooltip(tooltip(
                            tr!(COMMON_CLICK_VIEW_FULL_FILE_COMPARISON_FULLSCREEN).to_owned(),
                        ))
                        .button_feedback_for(ButtonTone::Selected)
                        .child(icon_sized(Icon::Maximize, t.brand_text, 10.))
                        .child(tr!(COMMON_FULL_FILE))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            if view.workspace.daily.diff_loading {
                                return;
                            }
                            view.enter_fullscreen_diff(
                                FullscreenDiffSource::Working,
                                true,
                                target_line,
                                window,
                                cx,
                            );
                        })),
                )
            })
            .when(!ignore_ws, |row| {
                row.on_click(cx.listener(move |view, _, _, cx| {
                    if same_arc(view.workspace.daily.diff.as_ref(), Some(&diff))
                        && !view.daily_ui.selected_hunks.remove(&id)
                    {
                        view.retain_active_tab();
                        view.daily_ui.selected_hunks.insert(id);
                    }
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    fn prepare_commit(
        &mut self,
        diff: Option<Arc<ChangeDiff>>,
        push_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() || !self.draft_ready(cx) || self.workspace.daily.changes_loading
        {
            return;
        }
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return;
        };
        if diff.is_some() && !same_arc(self.workspace.daily.diff.as_ref(), diff.as_ref()) {
            return;
        }
        let Some(draft) = self.draft() else { return };
        let message = draft.read(cx).text().to_owned();
        let hunks = diff.as_ref().map_or_else(Vec::new, |_| {
            self.daily_ui.selected_hunks.iter().copied().collect()
        });
        let target = snapshot.worktree.clone();
        self.open_git_review(
            ReviewDialog::Commit {
                push_after,
                options: self.commit_options(),
            },
            target,
            DailyAction::PrepareCommit {
                snapshot,
                diff,
                hunks,
                message,
            },
            window,
            cx,
        );
    }
}

pub(super) fn check_indicator(selected: bool) -> Div {
    tri_check_indicator(if selected {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    })
}

fn tri_check_indicator(state: CheckState) -> Div {
    let t = theme();
    let (bg, border, fg, glyph) = match state {
        CheckState::Checked => (
            t.check_checked_bg,
            t.check_checked_border,
            t.check_checked_fg,
            "✓",
        ),
        CheckState::Partial => (t.accent_bg, t.link, t.link, "−"),
        CheckState::Unchecked => (t.panel, t.check_unchecked_border, t.subtle, ""),
    };
    div()
        .size(px(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_color(rgb(fg))
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .child(glyph)
}

pub(super) fn commit_file_count_suffix(n: usize) -> String {
    tr_format!(FileCount, n)
}

fn stage_action_button(
    id: (&'static str, usize),
    is_stage: bool,
    tooltip_text: &str,
    enabled: bool,
    click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let t = theme();
    let kind = if is_stage { Icon::Add } else { Icon::Minus };
    div()
        .id(id)
        .block_mouse_except_scroll()
        .role(Role::Button)
        .aria_label(tooltip_text.to_owned())
        .aria_disabled(!enabled)
        .when(!enabled, |b| b.opacity(0.52))
        .when(enabled, |b| {
            b.tab_index(0)
                .button_feedback()
                .on_click(click)
                .focus_visible(|s| s.bg(rgb(theme().border_strong)))
        })
        .tooltip(tooltip(tooltip_text.to_owned()))
        .size(px(20.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .child(icon_sized(kind, t.muted, 12.))
}

pub(super) fn path_label(file: &FileChange) -> String {
    match &file.previous_path {
        Some(previous) => format!("{} → {}", previous.display(), file.path.display()),
        None => file.path.to_string_lossy().into_owned(),
    }
}

fn is_valid_daily_key(
    workspace: &githalo::workspace::Workspace,
    id: WorktreeId,
    revision: u64,
) -> bool {
    workspace
        .repo(id)
        .is_some_and(|repo| repo.target.path_revision == revision)
        || workspace
            .active_linked
            .as_ref()
            .is_some_and(|w| w.target.id == id && w.target.path_revision == revision)
}

fn draft_key(worktree: &WorktreeTarget) -> (WorktreeId, u64) {
    (worktree.id, worktree.path_revision)
}

fn same_arc<T>(before: Option<&Arc<T>>, after: Option<&Arc<T>>) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => Arc::ptr_eq(before, after),
        (None, None) => true,
        _ => false,
    }
}

fn side_label(side: DiffSide) -> &'static str {
    match side {
        DiffSide::Staged => tr!(COMMON_STAGED),
        DiffSide::Unstaged => tr!(COMMON_UNSTAGED),
    }
}

fn change_status(kind: &ChangeKind) -> (&'static str, String, u32) {
    let (mark, text, color) = match kind {
        ChangeKind::Added => ("A", tr!(COMMIT_ADDED), theme().success),
        ChangeKind::Modified => ("M", tr!(COMMIT_MODIFIED), theme().link),
        ChangeKind::Deleted => ("D", tr!(COMMIT_DELETED), theme().error),
        ChangeKind::Renamed => ("R", tr!(COMMIT_RENAMED), theme().warning),
        ChangeKind::Copied => ("C", tr!(COMMIT_COPIED), theme().warning),
        ChangeKind::TypeChanged => ("T", tr!(COMMIT_TYPE_CHANGED), theme().warning),
        ChangeKind::Untracked => ("U", tr!(COMMON_UNTRACKED), theme().untracked_fg),
        ChangeKind::Conflicted(code) => {
            return (
                "!",
                format!("{} {code}", tr!(COMMIT_CONFLICTED)),
                theme().error,
            );
        }
    };
    (mark, text.into(), color)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn split_file_lists_use_distinct_ranges_even_when_one_list_is_empty() {
        let header = |kind| CommitTreeRow::Group {
            kind,
            collapse_key: kind.key().into(),
            end: 1,
            file_count: 0,
            state: CheckState::Unchecked,
        };
        let row = |side| CommitTreeRow::File {
            depth: 0,
            entry: MergedChange::from_single(side, file("dual.txt", ChangeKind::Modified)),
            show_parent_hint: true,
        };
        let rows = [
            header(CommitGroupKind::Unstaged),
            row(DiffSide::Unstaged),
            header(CommitGroupKind::Staged),
            row(DiffSide::Staged),
        ];
        assert_eq!(split_file_lists(&rows), [0..2, 2..4]);
        let rows = [
            header(CommitGroupKind::Unstaged),
            header(CommitGroupKind::Staged),
            row(DiffSide::Staged),
        ];
        assert_eq!(split_file_lists(&rows), [0..1, 1..3]);
    }

    fn file(path: &str, kind: ChangeKind) -> FileChange {
        FileChange {
            path: PathBuf::from(path),
            previous_path: None,
            kind,
        }
    }

    pub(in crate::ui) fn run_test_git(root: &Path, args: &[&str]) {
        let mut cmd = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"GIT_") {
                cmd.env_remove(key);
            }
        }
        let out = cmd
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(["-c", "init.templateDir=", "-C"])
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    pub(in crate::ui) fn init_test_repo() -> (tempfile::TempDir, WorktreeTarget) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        run_test_git(&root, &["init", "--quiet", "--initial-branch=main"]);
        run_test_git(&root, &["config", "--local", "user.name", "UI Test"]);
        run_test_git(
            &root,
            &["config", "--local", "user.email", "ui@example.test"],
        );
        run_test_git(&root, &["config", "--local", "commit.gpgSign", "false"]);
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root,
            path_revision: 0,
        };
        (dir, target)
    }

    #[test]
    fn compacts_middle_directories_and_computes_tri_state_checks() {
        let mut root = DirNode::default();
        let f1 = MergedChange::from_pair(
            Some(file("部署运维/测试环境/README.md", ChangeKind::Modified)),
            None,
            None,
        )
        .unwrap();
        let f2 = MergedChange::from_pair(
            Some(file("部署运维/测试环境/partial.rs", ChangeKind::Modified)),
            Some(file("部署运维/测试环境/partial.rs", ChangeKind::Modified)),
            None,
        )
        .unwrap();
        assert_eq!(f1.state, CheckState::Checked);
        assert_eq!(f2.state, CheckState::Partial);

        root.insert(&["部署运维".into(), "测试环境".into()], f1);
        root.insert(&["部署运维".into(), "测试环境".into()], f2);

        let mut rows = Vec::new();
        root.flatten(CommitGroupKind::Changes, "", 2, &mut rows);
        assert_eq!(rows.len(), 3);
        match &rows[0] {
            CommitTreeRow::Directory {
                display_name,
                file_count,
                state,
                ..
            } => {
                assert_eq!(display_name, "部署运维/测试环境");
                assert_eq!(*file_count, 2);
                assert_eq!(*state, CheckState::Partial);
            }
            other => panic!("expected compacted directory row, got {other:?}"),
        }
    }

    #[test]
    fn commit_scope_labels_distinguish_staged_checked_and_amend() {
        assert_ne!(
            commit_button_label(false, true, 1),
            commit_button_label(false, false, 1)
        );
        assert!(commit_button_label(false, false, 12).contains("12"));
        assert_eq!(
            commit_button_label(true, true, 3),
            commit_button_label(true, false, 0)
        );
        let staged = hunk_scope_hint(DiffSide::Staged, true, None);
        let excluded = hunk_scope_hint(DiffSide::Unstaged, true, None);
        assert_ne!(staged, excluded);
        assert_eq!(excluded, hunk_scope_hint(DiffSide::Unstaged, false, None));
        assert_eq!(
            excluded,
            hunk_scope_hint(DiffSide::Unstaged, true, Some(PathInclusion::IncludeAll))
        );
        assert_ne!(
            excluded,
            hunk_scope_hint(DiffSide::Unstaged, false, Some(PathInclusion::IncludeAll))
        );
        assert_ne!(
            staged,
            hunk_scope_hint(DiffSide::Staged, false, Some(PathInclusion::Exclude))
        );
    }

    #[test]
    fn effective_merged_check_state_covers_all_combinations() {
        assert_eq!(
            effective_merged_check_state(true, false, None),
            CheckState::Checked
        );
        assert_eq!(
            effective_merged_check_state(true, true, None),
            CheckState::Partial
        );
        assert_eq!(
            effective_merged_check_state(false, true, None),
            CheckState::Unchecked
        );
        assert_eq!(
            effective_merged_check_state(false, true, Some(PathInclusion::IncludeAll)),
            CheckState::Checked
        );
        assert_eq!(
            effective_merged_check_state(true, true, Some(PathInclusion::IncludeAll)),
            CheckState::Checked
        );
        assert_eq!(
            effective_merged_check_state(true, false, Some(PathInclusion::Exclude)),
            CheckState::Unchecked
        );
        assert_eq!(
            effective_merged_check_state(true, true, Some(PathInclusion::Exclude)),
            CheckState::Unchecked
        );
    }

    #[test]
    fn restored_selection_must_still_match_the_filtered_file_and_side() {
        let (_dir, target) = init_test_repo();
        let path = Path::new("Note.txt");
        std::fs::write(target.root.join(path), "text\n").unwrap();
        let filter = WorkingFilter {
            path: "note".into(),
            kind: Some(ChangeKind::Untracked),
        };
        let before = staging::changes(&target).unwrap();
        assert!(filter.includes(&before, DiffSide::Unstaged, path, true));
        assert!(!filter.includes(&before, DiffSide::Staged, path, true));
        assert!(filter.includes(&before, DiffSide::Unstaged, path, false));
        run_test_git(&target.root, &["add", "Note.txt"]);
        std::fs::write(target.root.join(path), "more\n").unwrap();
        let after = staging::changes(&target).unwrap();
        for split in [true, false] {
            assert!(!filter.includes(&after, DiffSide::Unstaged, path, split));
        }
    }

    #[test]
    fn merged_tree_keeps_checked_untracked_file_in_unversioned_group() {
        let (_dir, target) = init_test_repo();
        std::fs::write(target.root.join("tracked.txt"), "v1\n").unwrap();
        run_test_git(&target.root, &["add", "tracked.txt"]);
        run_test_git(&target.root, &["commit", "-qm", "init"]);

        std::fs::write(target.root.join("tracked.txt"), "v2\n").unwrap();
        std::fs::create_dir_all(target.root.join("docs/releases")).unwrap();
        std::fs::write(target.root.join("docs/releases/new.md"), "# note\n").unwrap();

        let snap = staging::changes(&target).unwrap();
        let mut overrides = BTreeMap::new();
        overrides.insert(
            PathBuf::from("docs/releases/new.md"),
            PathInclusion::IncludeAll,
        );

        let (rows, stats) = build_commit_tree_rows(
            &snap,
            false,
            true,
            Some(&overrides),
            &WorkingFilter::default(),
        );
        assert_eq!(stats.checked_count, 1);
        assert_eq!(stats.partial_count, 0);
        assert_eq!(stats.checked_non_conflicted_count, 1);

        let changes_group = rows.iter().find_map(|r| match r {
            CommitTreeRow::Group {
                kind: CommitGroupKind::Changes,
                file_count,
                state,
                ..
            } => Some((*file_count, *state)),
            _ => None,
        });
        assert_eq!(changes_group, Some((1, CheckState::Unchecked)));

        let unversioned_group = rows.iter().find_map(|r| match r {
            CommitTreeRow::Group {
                kind: CommitGroupKind::Unversioned,
                file_count,
                state,
                ..
            } => Some((*file_count, *state)),
            _ => None,
        });
        assert_eq!(unversioned_group, Some((1, CheckState::Checked)));

        let untracked_row = rows.iter().find_map(|r| match r {
            CommitTreeRow::File { entry, .. }
                if entry.path == Path::new("docs/releases/new.md") =>
            {
                Some(entry)
            }
            _ => None,
        });
        let untracked_row = untracked_row.expect("untracked file row should exist");
        assert!(untracked_row.is_untracked);
        assert_eq!(untracked_row.state, CheckState::Checked);
    }

    #[test]
    fn merged_tree_aggregates_overrides_and_stats_accurately() {
        let (_dir, target) = init_test_repo();
        std::fs::write(target.root.join("staged_only.txt"), "a\n").unwrap();
        std::fs::write(target.root.join("partial.txt"), "1\n2\n3\n").unwrap();
        run_test_git(&target.root, &["add", "-A"]);
        run_test_git(&target.root, &["commit", "-qm", "init"]);

        std::fs::write(target.root.join("staged_only.txt"), "staged\n").unwrap();
        std::fs::write(target.root.join("partial.txt"), "1-staged\n2\n3\n").unwrap();
        run_test_git(&target.root, &["add", "staged_only.txt", "partial.txt"]);
        std::fs::write(target.root.join("partial.txt"), "1-staged\n2\n3-unstaged\n").unwrap();
        std::fs::write(target.root.join("new_note.md"), "hello\n").unwrap();

        let snap = staging::changes(&target).unwrap();

        // 默认无覆盖：staged_only 为 Checked，partial 为 Partial，new_note 为 Unchecked
        let (_, default_stats) =
            build_commit_tree_rows(&snap, false, false, None, &WorkingFilter::default());
        assert_eq!(
            default_stats,
            CommitTreeStats {
                checked_count: 2,
                partial_count: 1,
                checked_non_conflicted_count: 2,
            }
        );

        // 覆盖：排除 staged_only，全选 partial，勾选 new_note
        let mut overrides = BTreeMap::new();
        overrides.insert(PathBuf::from("staged_only.txt"), PathInclusion::Exclude);
        overrides.insert(PathBuf::from("partial.txt"), PathInclusion::IncludeAll);
        overrides.insert(PathBuf::from("new_note.md"), PathInclusion::IncludeAll);
        let (rows, ov_stats) = build_commit_tree_rows(
            &snap,
            false,
            false,
            Some(&overrides),
            &WorkingFilter::default(),
        );
        assert_eq!(
            ov_stats,
            CommitTreeStats {
                checked_count: 2,
                partial_count: 0,
                checked_non_conflicted_count: 2,
            }
        );
        let changes_state = rows.iter().find_map(|r| match r {
            CommitTreeRow::Group {
                kind: CommitGroupKind::Changes,
                state,
                ..
            } => Some(*state),
            _ => None,
        });
        assert_eq!(changes_state, Some(CheckState::Partial));

        // 切换到按暂存状态视图时，忽略合并列表覆盖，忠实统计真实 Index 的 2 个已暂存文件
        let (_, staging_stats) = build_commit_tree_rows(
            &snap,
            true,
            false,
            Some(&overrides),
            &WorkingFilter::default(),
        );
        assert_eq!(
            staging_stats,
            CommitTreeStats {
                checked_count: 2,
                partial_count: 0,
                checked_non_conflicted_count: 2,
            }
        );
    }
}
