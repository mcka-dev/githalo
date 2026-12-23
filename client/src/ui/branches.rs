use super::panes;
use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use githalo::branch_ops::{
    BlockedCheckout, BranchSnapshot, CheckoutChoice, LocalBranch, RemoteBranch, RemoteOperation,
    TagBranch,
};
use githalo::history::{CommitRef, CommitRefKind};
use githalo::i18n::BranchClickMode;
use githalo::stash::{StashEntry, StashSnapshot};
use githalo::workspace::{Action, DailyAction, RepoOpAction};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, FontWeight,
    MouseButton, Pixels, Role, ScrollStrategy, SharedString, Toggled, UniformListScrollHandle,
    Window, div, prelude::*, px, rems, rgb, uniform_list,
};

use super::components::*;
use super::daily::check_indicator;
use super::operations::{BranchDestination, review_detail};
use super::overlay::{Dialog, MenuKind, Overlay, dialog_heading, menu_item, menu_rule};
use super::{
    Confirm, DeleteSelectedBranch, DesktopView, RenameSelectedBranch, TextField, text_field,
};

const BRANCHES_DEFAULT_WIDTH: f32 = 260.;
const BRANCHES_MIN_WIDTH: f32 = 186.;

#[derive(Default)]
struct BranchesTreeCache {
    stashes: Option<Arc<StashSnapshot>>,
    branch_row_count: usize,
    has_head: bool,
    snapshot: Option<Arc<BranchSnapshot>>,
    query: String,
    group_by_dir: bool,
    show_tags: bool,
    only_favorites: bool,
    collapsed_version: u64,
    locale: Option<githalo::i18n::Locale>,
    favorites: BTreeSet<String>,
    rows: Rc<Vec<BranchTreeRow>>,
}

impl BranchesTreeCache {
    fn replace_stashes(&mut self, list: Option<&Arc<StashSnapshot>>, collapsed: bool) {
        // Stashes are always the last section. Keep branch rows and their order intact.
        let rows = Rc::make_mut(&mut self.rows);
        rows.truncate(self.branch_row_count);
        if let Some(snapshot) = list {
            append_stash_rows(rows, snapshot.entries(), &self.query, collapsed);
        }
        self.stashes = list.cloned();
    }
}

// Render-only rows for switching back to a recent worktree. Never reuse
// BranchSnapshot (the capability used by branch operations) until revalidated.
struct SavedBranchRows {
    target: WorktreeTarget,
    cache: BranchesTreeCache,
    collapsed: HashSet<String>,
    scroll: UniformListScrollHandle,
}

pub(super) struct BranchesPanelUi {
    recent: std::collections::VecDeque<SavedBranchRows>,
    pub(super) focus: FocusHandle,
    pub(super) search: Entity<TextField>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) collapsed: HashSet<String>,
    pub(super) collapsed_version: u64,
    tree_cache: RefCell<BranchesTreeCache>,
    pub(super) selected_key: Option<String>,
    pub(super) width: Option<Pixels>,
    worktree: Option<WorktreeTarget>,
}

// Budget for window chrome, sidebar controls, one group header and two rows.
// Only clamp the rendered height, so growing the window restores the user split.
pub(super) fn drawer_height(viewport: Pixels, scale: f32, preferred: Pixels) -> Pixels {
    let remaining = viewport - px(336. * scale);
    preferred.min(remaining.max(px(86. * scale)))
}

impl BranchesPanelUi {
    pub(super) fn new(cx: &mut Context<DesktopView>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let search = cx.new(|cx| TextField::search(msg::BRANCH_MENU_BRANCH_OR_TAG, cx));
        cx.subscribe(&search, |view, _, _: &text_field::Changed, cx| {
            view.branches_ui
                .scroll
                .scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
        })
        .detach();
        Self {
            focus,
            search,
            scroll: UniformListScrollHandle::new(),
            collapsed: HashSet::new(),
            collapsed_version: 0,
            tree_cache: RefCell::new(BranchesTreeCache::default()),
            recent: Default::default(),
            selected_key: None,
            width: None,
            worktree: None,
        }
    }

    fn limits(available: Pixels) -> panes::Range {
        let max = (available * 0.5)
            .min(available - px(286.))
            .max(px(BRANCHES_MIN_WIDTH));
        panes::Range::pixels(px(BRANCHES_MIN_WIDTH), max)
    }

    pub(super) fn panel_width(&self, available: Pixels) -> Pixels {
        Self::limits(available).clamp(self.width.unwrap_or(px(BRANCHES_DEFAULT_WIDTH)))
    }
}

// A badge can refer to a different branch than the selection in the sidebar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct GraphBranch {
    target: WorktreeTarget,
    pub(super) oid: String,
    reference: String,
}

#[derive(Debug, PartialEq, Eq)]
enum GraphBranchAction<'a> {
    CopyName(&'a str),
    Log(&'a str),
    Delete(&'a OsStr),
    Branch(Command, &'a OsStr),
}

impl GraphBranch {
    pub(super) fn reference(badge: &CommitRef) -> Option<String> {
        let prefix = match badge.kind {
            CommitRefKind::Head if badge.name == "HEAD" => return None,
            CommitRefKind::Head | CommitRefKind::LocalBranch => "refs/heads/",
            CommitRefKind::RemoteBranch => "refs/remotes/",
            CommitRefKind::Tag => return None,
        };
        Some(format!("{prefix}{}", badge.name))
    }

    pub(super) fn new(target: WorktreeTarget, oid: String, reference: String) -> Self {
        Self {
            target,
            oid,
            reference,
        }
    }

    pub(super) fn name(&self) -> &str {
        short_branch_display(&self.reference)
    }

    fn remote(&self) -> bool {
        self.reference.starts_with("refs/remotes/")
    }

    // Undo moves HEAD. A shared tip alone does not make another branch current.
    pub(super) fn allows_undo(branch: Option<&Self>, refs: &[CommitRef]) -> bool {
        refs.iter().any(|r| {
            r.kind == CommitRefKind::Head
                && branch.is_none_or(|b| !b.remote() && b.name() == r.name)
        })
    }

    pub(super) fn commands(&self) -> &'static [Command] {
        use Command::*;
        if self.remote() {
            &[BranchLog, Checkout, Merge, Rebase, BranchDelete, CopyBranch]
        } else {
            &[
                BranchLog,
                Checkout,
                Merge,
                Rebase,
                BranchPush,
                BranchPushTo,
                BranchRename,
                BranchDelete,
                CopyBranch,
            ]
        }
    }

    pub(super) fn label(&self, action: Command) -> &'static str {
        match action {
            Command::CopyBranch => tr!(BRANCH_MENU_COPY_BRANCH_NAME),
            Command::BranchDelete if self.remote() => tr!(BRANCH_MENU_DELETE_REMOTE_BRANCH_ACTION),
            _ => action.label(),
        }
    }

    fn matches_snapshot(&self, snapshot: &BranchSnapshot) -> bool {
        let reference = OsStr::new(&self.reference);
        self.target == *snapshot.worktree()
            && if self.remote() {
                snapshot
                    .remote_branches()
                    .iter()
                    .any(|b| b.reference == reference && b.oid == self.oid)
            } else {
                snapshot
                    .branches()
                    .iter()
                    .any(|b| b.reference == reference && b.oid == self.oid)
            }
    }

    pub(super) fn enabled(&self, action: Command, view: &DesktopView) -> bool {
        if view.active_worktree() != Some(&self.target)
            || (action != Command::CopyBranch && !view.active_git_ready())
        {
            return false;
        }
        if action == Command::UndoLastCommit {
            return !self.remote() && view.can_start_repo_op();
        }
        if !self.commands().contains(&action) {
            return false;
        }
        if matches!(action, Command::CopyBranch | Command::BranchLog) {
            return view
                .active_branch_snapshot()
                .is_none_or(|s| self.matches_snapshot(&s));
        }
        if view.workspace.daily.branches_loading
            || !view
                .active_branch_snapshot()
                .is_some_and(|s| self.matches_snapshot(&s))
        {
            return false;
        }
        if self.remote() && action == Command::BranchDelete {
            return view.daily_can_write();
        }
        view.branch_action_available(action, OsStr::new(&self.reference))
    }

    fn action(&self, command: Command) -> Option<GraphBranchAction<'_>> {
        if !self.commands().contains(&command) {
            return None;
        }
        let reference = OsStr::new(&self.reference);
        Some(match command {
            Command::CopyBranch => GraphBranchAction::CopyName(self.name()),
            Command::BranchLog => GraphBranchAction::Log(&self.reference),
            Command::BranchDelete => GraphBranchAction::Delete(reference),
            _ => GraphBranchAction::Branch(command, reference),
        })
    }

    // The branch panel may still contain the pre-click snapshot when Git was
    // changed outside the application. Only return the original, exact target.
    pub(super) fn verified(self, action: Command) -> Option<Self> {
        githalo::branch_ops::branch_tip_matches(
            &self.target,
            &self.reference,
            &self.oid,
            action == Command::UndoLastCommit,
        )
        .then_some(self)
    }

    pub(super) fn run(
        &self,
        action: Command,
        view: &mut DesktopView,
        window: &mut Window,
        cx: &mut Context<DesktopView>,
    ) {
        if view.overlay.is_some() || view.active_worktree() != Some(&self.target) {
            return;
        }
        let target = self.clone();
        let worktree = self.target.clone();
        let seq = view.popup_menu_seq;
        cx.spawn_in(window, async move |weak, cx| {
            let verified = cx
                .background_executor()
                .spawn(async move { target.verified(action) })
                .await;
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if view.active_worktree() != Some(&worktree)
                        || view.popup_menu_seq != seq
                        || view.overlay.is_some()
                    {
                        return;
                    }
                    let Some(branch) = verified else {
                        view.notice =
                            Some(tr!(COMMON_BRANCH_LIST_CHANGED_SELECT_BRANCH_AGAIN).into());
                        cx.notify();
                        return;
                    };
                    branch.dispatch(action, view, window, cx);
                });
            });
        })
        .detach();
    }

    fn dispatch(
        &self,
        action: Command,
        view: &mut DesktopView,
        window: &mut Window,
        cx: &mut Context<DesktopView>,
    ) {
        if !self.enabled(action, view) {
            return;
        }
        if action == Command::UndoLastCommit {
            view.open_undo_commit_dialog(Some(self.oid.clone()), window, cx);
            return;
        }
        match self.action(action) {
            Some(GraphBranchAction::CopyName(name)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(name.to_owned()));
            }
            Some(GraphBranchAction::Log(reference)) => {
                view.open_branch_log(reference.to_owned(), cx)
            }
            Some(GraphBranchAction::Delete(reference)) => {
                view.delete_reference(reference, window, cx)
            }
            Some(GraphBranchAction::Branch(command, reference)) => {
                view.run_branch_action(command, reference, window, cx);
            }
            None => {}
        }
    }
}

#[derive(Clone)]
pub(super) enum BranchMenuTarget {
    Head {
        snapshot: Arc<BranchSnapshot>,
        current_label: String,
    },
    Local {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        ref_str: String,
        name: String,
        oid: String,
        upstream: Option<String>,
        behind: usize,
        upstream_gone: bool,
        is_current: bool,
        occupied: bool,
    },
    Remote {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        ref_str: String,
        full_name: String,
        remote: String,
        short_name: String,
        oid: String,
    },
    Tag {
        target: WorktreeTarget,
        ref_str: String,
        name: String,
        oid: String,
    },
    RemoteRoot {
        target: WorktreeTarget,
        remote_name: Option<String>,
    },
}

pub(super) struct CheckoutRemoteForm {
    pub(super) snapshot: Arc<BranchSnapshot>,
    pub(super) remote_ref: OsString,
    pub(super) remote_display: String,
    pub(super) input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct DeleteRemoteBranchDialog {
    pub(super) target: WorktreeTarget,
    pub(super) remote: String,
    pub(super) branch: String,
}

pub(super) struct CheckoutAndRebaseDialog {
    pub(super) target: WorktreeTarget,
    pub(super) branch_ref: OsString,
    pub(super) branch_name: String,
    pub(super) onto_ref: OsString,
    pub(super) onto_name: String,
    pub(super) autostash: bool,
}

pub(super) const STASH_SECTION: &str = "section:stashes";

pub(super) fn stash_row_labels(entry: &StashEntry) -> (String, String) {
    let time = entry
        .saved_at_secs()
        .map(saved_at_label)
        .unwrap_or_default();
    let hint = format!("stash@{{{}}} · {time}\n{}", entry.index, entry.message);
    let short = time.split_whitespace().last().unwrap_or_default();
    (format!("{short}  {}", entry.message), hint)
}

pub(super) fn append_stash_rows(
    rows: &mut Vec<BranchTreeRow>,
    entries: &[StashEntry],
    query: &str,
    collapsed: bool,
) {
    let query = query.trim().to_lowercase();
    let expanded = !collapsed || !query.is_empty();
    let start = rows.len();
    let mut count = 0;
    for entry in entries {
        if !query.is_empty()
            && !entry.message.to_lowercase().contains(&query)
            && !format!("stash@{{{}}}", entry.index).contains(&query)
        {
            continue;
        }
        count += 1;
        if expanded {
            rows.push(BranchTreeRow::Stash {
                key: format!("stash:{}:{}", entry.index, entry.oid),
                entry: entry.clone(),
            });
        }
    }
    if count > 0 {
        rows.insert(
            start,
            BranchTreeRow::Section {
                key: STASH_SECTION.into(),
                title: tr!(BRANCH_MENU_STASHES).to_owned(),
                count,
                expanded,
                is_remote_section: false,
            },
        );
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum BranchTreeRow {
    Stash {
        key: String,
        entry: StashEntry,
    },
    Head {
        key: String,
        branch_label: String,
        head_oid: Option<String>,
        is_detached: bool,
    },
    AllBranches {
        key: String,
    },
    Section {
        key: String,
        title: String,
        count: usize,
        expanded: bool,
        is_remote_section: bool,
    },
    Folder {
        key: String,
        label: String,
        depth: usize,
        count: usize,
        expanded: bool,
        remote_name: Option<String>,
    },
    LocalBranch {
        key: String,
        depth: usize,
        label: String,
        full_name: String,
        reference: OsString,
        ref_str: String,
        oid: String,
        upstream: Option<String>,
        ahead: usize,
        behind: usize,
        upstream_gone: bool,
        is_current: bool,
        is_favorite: bool,
        occupied_path: Option<PathBuf>,
    },
    RemoteBranch {
        key: String,
        depth: usize,
        label: String,
        full_name: String,
        remote: String,
        short_name: String,
        reference: OsString,
        ref_str: String,
        oid: String,
        is_favorite: bool,
    },
    Tag {
        key: String,
        depth: usize,
        label: String,
        full_name: String,
        reference: OsString,
        ref_str: String,
        oid: String,
        is_favorite: bool,
    },
}

impl BranchTreeRow {
    fn leaf_depth(&self) -> Option<usize> {
        match self {
            Self::LocalBranch { depth, .. }
            | Self::RemoteBranch { depth, .. }
            | Self::Tag { depth, .. } => Some(*depth),
            Self::Stash { .. } => Some(1),
            _ => None,
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Head { key, .. }
            | Self::Stash { key, .. }
            | Self::AllBranches { key }
            | Self::Section { key, .. }
            | Self::Folder { key, .. }
            | Self::LocalBranch { key, .. }
            | Self::RemoteBranch { key, .. }
            | Self::Tag { key, .. } => key,
        }
    }
}

struct DirNode<T> {
    subdirs: BTreeMap<String, DirNode<T>>,
    leaves: Vec<(String, T)>,
    total_count: usize,
}

impl<T> Default for DirNode<T> {
    fn default() -> Self {
        Self {
            subdirs: BTreeMap::new(),
            leaves: Vec::new(),
            total_count: 0,
        }
    }
}

impl<T> DirNode<T> {
    fn insert(&mut self, segments: &[&str], item: T) {
        self.total_count += 1;
        if segments.len() <= 1 {
            let leaf_name = segments.first().copied().unwrap_or_default().to_owned();
            self.leaves.push((leaf_name, item));
        } else {
            let dir = segments[0].to_owned();
            self.subdirs
                .entry(dir)
                .or_default()
                .insert(&segments[1..], item);
        }
    }

    fn total_count(&self) -> usize {
        self.total_count
    }
}

#[derive(Clone)]
struct LocalEntry {
    full_name: String,
    reference: OsString,
    ref_str: String,
    oid: String,
    upstream: Option<String>,
    ahead: usize,
    behind: usize,
    upstream_gone: bool,
    is_current: bool,
    is_favorite: bool,
    occupied_path: Option<PathBuf>,
}

#[derive(Clone)]
struct RemoteEntryItem {
    full_name: String,
    remote: String,
    short_name: String,
    reference: OsString,
    ref_str: String,
    oid: String,
    is_favorite: bool,
}

#[derive(Clone)]
struct TagEntryItem {
    full_name: String,
    reference: OsString,
    ref_str: String,
    oid: String,
    is_favorite: bool,
}

pub(super) struct TreeBuildOptions<'a> {
    pub(super) query: &'a str,
    pub(super) group_by_dir: bool,
    pub(super) show_tags: bool,
    pub(super) only_favorites: bool,
    pub(super) favorites: &'a BTreeSet<String>,
    pub(super) collapsed: &'a HashSet<String>,
}

pub(super) fn build_branch_tree_rows(
    snapshot: &BranchSnapshot,
    opts: &TreeBuildOptions<'_>,
) -> Vec<BranchTreeRow> {
    let query = opts.query.trim().to_lowercase();
    let filtering = !query.is_empty();
    let worktree_root = &snapshot.worktree().root;
    let current_ref = snapshot.branch_ref();

    let (head_label, is_detached) = match current_ref {
        Some(reference) => {
            let text = reference.to_string_lossy();
            let short = text.strip_prefix("refs/heads/").unwrap_or(&text).to_owned();
            (short, false)
        }
        None => (
            snapshot
                .head_oid()
                .map(|oid| oid.get(..7).unwrap_or(oid).to_owned())
                .unwrap_or_else(|| tr!(COMMON_NO_COMMITS).to_owned()),
            true,
        ),
    };

    let mut rows = Vec::new();
    let head_matches =
        !filtering || "head".contains(&query) || head_label.to_lowercase().contains(&query);
    if head_matches && !opts.only_favorites {
        rows.push(BranchTreeRow::Head {
            key: "head".to_owned(),
            branch_label: head_label,
            head_oid: snapshot.head_oid().map(ToOwned::to_owned),
            is_detached,
        });
    }
    let all = msg::BRANCH_MENU_ALL_SEARCH;
    let all_matches = !filtering
        || all
            .translations()
            .iter()
            .any(|label| label.contains(&query));
    if all_matches && !opts.only_favorites {
        rows.push(BranchTreeRow::AllBranches {
            key: "all".to_owned(),
        });
    }

    // Local branches
    let locals: Vec<LocalEntry> = snapshot
        .branches()
        .iter()
        .filter_map(|branch: &LocalBranch| {
            let full_name = branch.name.to_string_lossy().into_owned();
            let ref_str = branch.reference.to_string_lossy().into_owned();
            let is_current = current_ref == Some(branch.reference.as_os_str());
            let is_favorite = opts.favorites.contains(&ref_str);
            if opts.only_favorites && !is_favorite && !is_current {
                return None;
            }
            if filtering && !full_name.to_lowercase().contains(&query) {
                return None;
            }
            let occupied_path = branch
                .worktree_path
                .as_ref()
                .filter(|path| *path != worktree_root)
                .cloned();
            let upstream = branch.upstream.as_ref().map(|u| {
                let text = u.to_string_lossy();
                text.strip_prefix("refs/remotes/")
                    .or_else(|| text.strip_prefix("refs/heads/"))
                    .unwrap_or(&text)
                    .to_owned()
            });
            Some(LocalEntry {
                full_name,
                reference: branch.reference.clone(),
                ref_str,
                oid: branch.oid.clone(),
                upstream,
                ahead: branch.ahead,
                behind: branch.behind,
                upstream_gone: branch.upstream_gone,
                is_current,
                is_favorite,
                occupied_path,
            })
        })
        .collect();

    if !locals.is_empty() || !filtering {
        let key = "section:local".to_owned();
        let expanded = filtering || !opts.collapsed.contains(&key);
        rows.push(BranchTreeRow::Section {
            key: key.clone(),
            title: tr!(COMMON_LOCAL).to_owned(),
            count: locals.len(),
            expanded,
            is_remote_section: false,
        });
        if expanded {
            let mut root = DirNode::default();
            for item in locals {
                if opts.group_by_dir {
                    let path = item.full_name.clone();
                    let segments: Vec<&str> = path.split('/').collect();
                    root.insert(&segments, item);
                } else {
                    root.leaves.push((item.full_name.clone(), item));
                }
            }
            flatten_local_dir(&root, "dir:local", 1, filtering, opts.collapsed, &mut rows);
        }
    }

    // Remote branches
    let remotes: Vec<RemoteEntryItem> = snapshot
        .remote_branches()
        .iter()
        .filter_map(|branch: &RemoteBranch| {
            let ref_str = branch.reference.to_string_lossy().into_owned();
            let is_favorite = opts.favorites.contains(&ref_str);
            if opts.only_favorites && !is_favorite {
                return None;
            }
            if filtering && !branch.name.to_lowercase().contains(&query) {
                return None;
            }
            Some(RemoteEntryItem {
                full_name: branch.name.clone(),
                remote: branch.remote.clone(),
                short_name: branch.short_name.clone(),
                reference: branch.reference.clone(),
                ref_str,
                oid: branch.oid.clone(),
                is_favorite,
            })
        })
        .collect();

    if !remotes.is_empty() || (!filtering && !snapshot.remote_branches().is_empty()) {
        let key = "section:remote".to_owned();
        let expanded = filtering || !opts.collapsed.contains(&key);
        rows.push(BranchTreeRow::Section {
            key,
            title: tr!(BRANCH_MENU_REMOTE).to_owned(),
            count: remotes.len(),
            expanded,
            is_remote_section: true,
        });
        if expanded {
            let mut by_remote: BTreeMap<String, Vec<RemoteEntryItem>> = BTreeMap::new();
            for item in remotes {
                by_remote.entry(item.remote.clone()).or_default().push(item);
            }
            for (remote_name, items) in by_remote {
                let remote_key = format!("dir:remote:{remote_name}");
                let remote_expanded = filtering || !opts.collapsed.contains(&remote_key);
                rows.push(BranchTreeRow::Folder {
                    key: remote_key.clone(),
                    label: remote_name.clone(),
                    depth: 1,
                    count: items.len(),
                    expanded: remote_expanded,
                    remote_name: Some(remote_name.clone()),
                });
                if remote_expanded {
                    let mut root = DirNode::default();
                    for item in items {
                        if opts.group_by_dir {
                            let path = item.short_name.clone();
                            let segments: Vec<&str> = path.split('/').collect();
                            root.insert(&segments, item);
                        } else {
                            root.leaves.push((item.short_name.clone(), item));
                        }
                    }
                    flatten_remote_dir(&root, &remote_key, 2, filtering, opts.collapsed, &mut rows);
                }
            }
        }
    }

    // Tags (when Show Tags is enabled, or when searching and tags match)
    let tags: Vec<TagEntryItem> = if opts.show_tags || filtering {
        snapshot
            .tags()
            .iter()
            .filter_map(|tag: &TagBranch| {
                let ref_str = tag.reference.to_string_lossy().into_owned();
                let is_favorite = opts.favorites.contains(&ref_str);
                if opts.only_favorites && !is_favorite {
                    return None;
                }
                if filtering && !tag.name.to_lowercase().contains(&query) {
                    return None;
                }
                Some(TagEntryItem {
                    full_name: tag.name.clone(),
                    reference: tag.reference.clone(),
                    ref_str,
                    oid: tag.oid.clone(),
                    is_favorite,
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    if (opts.show_tags && !snapshot.tags().is_empty()) || !tags.is_empty() {
        let key = "section:tags".to_owned();
        let expanded = filtering || !opts.collapsed.contains(&key);
        rows.push(BranchTreeRow::Section {
            key,
            title: tr!(BRANCH_MENU_TAGS).to_owned(),
            count: tags.len(),
            expanded,
            is_remote_section: false,
        });
        if expanded {
            let mut root = DirNode::default();
            for item in tags {
                if let Some(display) = snapshot.tag_groups.get(&item.full_name) {
                    if let Some(group) = &display.group {
                        let name = display
                            .short_name
                            .as_ref()
                            .unwrap_or(&item.full_name)
                            .clone();
                        root.insert(&[group.as_str(), &name], item);
                    } else {
                        root.leaves.push((item.full_name.clone(), item));
                    }
                } else if opts.group_by_dir {
                    let path = item.full_name.clone();
                    let segments: Vec<&str> = path.split('/').collect();
                    root.insert(&segments, item);
                } else {
                    root.leaves.push((item.full_name.clone(), item));
                }
            }
            flatten_tag_dir(&root, "dir:tags", 1, filtering, opts.collapsed, &mut rows);
        }
    }

    rows
}

fn flatten_local_dir(
    node: &DirNode<LocalEntry>,
    prefix: &str,
    depth: usize,
    filtering: bool,
    collapsed: &HashSet<String>,
    out: &mut Vec<BranchTreeRow>,
) {
    // Priority order matching Rebased:
    // 1. Current branch & favorite leaves
    // 2. Subdirectories (alphabetical)
    // 3. Regular leaves (alphabetical)
    let mut priority = Vec::new();
    let mut regular = Vec::new();
    for (label, item) in &node.leaves {
        if item.is_current || item.is_favorite {
            priority.push((label, item));
        } else {
            regular.push((label, item));
        }
    }
    priority.sort_by_cached_key(|a| (!a.1.is_current, a.0.to_lowercase()));
    regular.sort_by_cached_key(|a| a.0.to_lowercase());

    for (label, item) in priority {
        out.push(BranchTreeRow::LocalBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            upstream: item.upstream.clone(),
            ahead: item.ahead,
            behind: item.behind,
            upstream_gone: item.upstream_gone,
            is_current: item.is_current,
            is_favorite: item.is_favorite,
            occupied_path: item.occupied_path.clone(),
        });
    }
    for (dir_name, child) in &node.subdirs {
        let key = format!("{prefix}/{dir_name}");
        let expanded = filtering || !collapsed.contains(&key);
        out.push(BranchTreeRow::Folder {
            key: key.clone(),
            label: dir_name.clone(),
            depth,
            count: child.total_count(),
            expanded,
            remote_name: None,
        });
        if expanded {
            flatten_local_dir(child, &key, depth + 1, filtering, collapsed, out);
        }
    }
    for (label, item) in regular {
        out.push(BranchTreeRow::LocalBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            upstream: item.upstream.clone(),
            ahead: item.ahead,
            behind: item.behind,
            upstream_gone: item.upstream_gone,
            is_current: item.is_current,
            is_favorite: item.is_favorite,
            occupied_path: item.occupied_path.clone(),
        });
    }
}

fn flatten_remote_dir(
    node: &DirNode<RemoteEntryItem>,
    prefix: &str,
    depth: usize,
    filtering: bool,
    collapsed: &HashSet<String>,
    out: &mut Vec<BranchTreeRow>,
) {
    let mut favorites = Vec::new();
    let mut regular = Vec::new();
    for (label, item) in &node.leaves {
        if item.is_favorite {
            favorites.push((label, item));
        } else {
            regular.push((label, item));
        }
    }
    favorites.sort_by_cached_key(|a| a.0.to_lowercase());
    regular.sort_by_cached_key(|a| a.0.to_lowercase());

    for (label, item) in favorites {
        out.push(BranchTreeRow::RemoteBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            remote: item.remote.clone(),
            short_name: item.short_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
    for (dir_name, child) in &node.subdirs {
        let key = format!("{prefix}/{dir_name}");
        let expanded = filtering || !collapsed.contains(&key);
        out.push(BranchTreeRow::Folder {
            key: key.clone(),
            label: dir_name.clone(),
            depth,
            count: child.total_count(),
            expanded,
            remote_name: None,
        });
        if expanded {
            flatten_remote_dir(child, &key, depth + 1, filtering, collapsed, out);
        }
    }
    for (label, item) in regular {
        out.push(BranchTreeRow::RemoteBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            remote: item.remote.clone(),
            short_name: item.short_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
}

fn flatten_tag_dir(
    node: &DirNode<TagEntryItem>,
    prefix: &str,
    depth: usize,
    filtering: bool,
    collapsed: &HashSet<String>,
    out: &mut Vec<BranchTreeRow>,
) {
    let mut favorites = Vec::new();
    let mut regular = Vec::new();
    for (label, item) in &node.leaves {
        if item.is_favorite {
            favorites.push((label, item));
        } else {
            regular.push((label, item));
        }
    }
    favorites.sort_by_cached_key(|a| a.0.to_lowercase());
    regular.sort_by_cached_key(|a| a.0.to_lowercase());

    for (label, item) in favorites {
        out.push(BranchTreeRow::Tag {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
    for (dir_name, child) in &node.subdirs {
        let key = format!("{prefix}/{dir_name}");
        let expanded = filtering || !collapsed.contains(&key);
        out.push(BranchTreeRow::Folder {
            key: key.clone(),
            label: dir_name.clone(),
            depth,
            count: child.total_count(),
            expanded,
            remote_name: None,
        });
        if expanded {
            flatten_tag_dir(child, &key, depth + 1, filtering, collapsed, out);
        }
    }
    for (label, item) in regular {
        out.push(BranchTreeRow::Tag {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
}

pub(super) fn short_branch_display(reference: &str) -> &str {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/"))
        .or_else(|| reference.strip_prefix("refs/tags/"))
        .unwrap_or(reference)
}

impl DesktopView {
    pub(super) fn sync_branches_panel(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let worktree = self.active_worktree().cloned();
        if self.branches_ui.worktree != worktree {
            self.favorite_branches = self
                .workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
                .and_then(|r| {
                    self.repo_favorites
                        .get(&(r.target.id.get(), r.target.path_revision))
                })
                .unwrap_or(&self.default_favorites)
                .clone();
            let ui = &mut self.branches_ui;
            let mut cache = ui.tree_cache.take();
            cache.snapshot = None;
            if let Some(target) = ui.worktree.take()
                && cache.query.is_empty()
                && !cache.rows.is_empty()
                && cache.rows.len() <= 512
                && ui.collapsed.len() <= 512
                && cache.favorites.len() <= 512
            {
                ui.recent.push_front(SavedBranchRows {
                    target,
                    cache,
                    collapsed: std::mem::take(&mut ui.collapsed),
                    scroll: std::mem::take(&mut ui.scroll),
                });
                ui.recent.truncate(8);
            }
            ui.worktree = worktree;
            ui.selected_key = Some("head".to_owned());
            if let Some(i) = ui
                .recent
                .iter()
                .position(|item| Some(&item.target) == ui.worktree.as_ref())
                && let Some(previous) = ui.recent.remove(i)
            {
                ui.collapsed = previous.collapsed;
                ui.scroll = previous.scroll;
                ui.collapsed_version = previous.cache.collapsed_version;
                ui.tree_cache.replace(previous.cache);
            } else {
                ui.collapsed.clear();
                ui.collapsed_version = ui.collapsed_version.wrapping_add(1);
                ui.scroll = UniformListScrollHandle::new();
            }
            if let Some(window) = window {
                self.branches_ui
                    .search
                    .update(cx, |field, cx| field.clear(window, cx));
            }
        }
    }

    fn cached_branch_tree_rows(
        &self,
        snapshot: Option<&Arc<BranchSnapshot>>,
        query: &str,
    ) -> Rc<Vec<BranchTreeRow>> {
        let locale = Some(githalo::i18n::current_locale());
        let mut cache = self.branches_ui.tree_cache.borrow_mut();
        let stashes = self
            .stash_snapshot()
            .filter(|_| self.branches_show_stashes && !self.branches_only_favorites);
        let same_stashes = match (cache.stashes.as_ref(), stashes) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        let same_view = cache.query == query
            && cache.group_by_dir == self.branches_group_by_dir
            && cache.show_tags == self.branches_show_tags
            && cache.only_favorites == self.branches_only_favorites
            && cache.collapsed_version == self.branches_ui.collapsed_version
            && cache.locale == locale
            && cache.favorites == self.favorite_branches;
        let reuse_branches = match snapshot {
            Some(snap) => cache
                .snapshot
                .as_ref()
                .is_some_and(|cached| Arc::ptr_eq(cached, snap)),
            None => self.workspace.daily.branches_loading,
        };
        let collapsed = self.branches_ui.collapsed.contains(STASH_SECTION);
        if same_view && reuse_branches {
            if !same_stashes {
                cache.replace_stashes(stashes, collapsed);
            }
            return Rc::clone(&cache.rows);
        }
        let Some(snap) = snapshot else {
            return Rc::default();
        };
        let rows = build_branch_tree_rows(
            snap,
            &TreeBuildOptions {
                query,
                group_by_dir: self.branches_group_by_dir,
                show_tags: self.branches_show_tags,
                only_favorites: self.branches_only_favorites,
                favorites: &self.favorite_branches,
                collapsed: &self.branches_ui.collapsed,
            },
        );
        cache.has_head = snap.head_oid().is_some();
        cache.snapshot = Some(Arc::clone(snap));
        cache.query.clear();
        cache.query.push_str(query);
        cache.group_by_dir = self.branches_group_by_dir;
        cache.show_tags = self.branches_show_tags;
        cache.only_favorites = self.branches_only_favorites;
        cache.collapsed_version = self.branches_ui.collapsed_version;
        cache.locale = locale;
        cache.favorites = self.favorite_branches.clone();
        cache.branch_row_count = rows.len();
        cache.rows = Rc::new(rows);
        cache.replace_stashes(stashes, collapsed);
        Rc::clone(&cache.rows)
    }

    pub(super) fn repository_pull_strategy(&self) -> super::PullStrategy {
        self.active_branch_snapshot()
            .and_then(|s| s.pull_strategy)
            .unwrap_or(self.default_pull_strategy)
    }

    pub(super) fn active_branch_snapshot(&self) -> Option<Arc<BranchSnapshot>> {
        self.workspace
            .daily
            .branches
            .as_ref()
            .filter(|snapshot| Some(snapshot.worktree()) == self.active_worktree())
            .cloned()
    }

    pub(super) fn toggle_branches_panel(&mut self, cx: &mut Context<Self>) {
        self.swap_branch_position(cx);
    }

    fn toggle_favorite_ref(&mut self, ref_str: &str, cx: &mut Context<Self>) {
        if !self.favorite_branches.remove(ref_str) {
            self.favorite_branches.insert(ref_str.to_owned());
        }
        if let Some(r) = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
        {
            self.repo_favorites.insert(
                (r.target.id.get(), r.target.path_revision),
                self.favorite_branches.clone(),
            );
        }
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn jump_to_commit_oid(&mut self, oid: &str, cx: &mut Context<Self>) {
        if let Some(idx) = self.workspace.commits.iter().position(|c| c.oid == oid) {
            self.dispatch(Action::SelectCommit(oid.to_owned()), cx);
            if let Ok(row) = self.visible_commit_indices(cx).binary_search(&idx) {
                self.log_scroll.scroll_to_item(
                    row + usize::from(self.log_has_worktree(cx)),
                    ScrollStrategy::Center,
                );
            }
        } else if self.workspace.branch_filter.is_some() {
            // Clear branch filter so the target commit becomes visible in the full log.
            self.dispatch(Action::SetBranchFilter(None), cx);
            self.notice =
                Some(tr!(BRANCH_MENU_CLEARED_BRANCH_FILTER_LOCATE_TARGET_COMMIT).to_owned());
            cx.notify();
        } else {
            self.notice =
                Some(tr!(BRANCH_MENU_TARGET_COMMIT_OUTSIDE_LOADED_HISTORY_CLICK_LOAD).to_owned());
            cx.notify();
        }
    }

    fn handle_branch_row_click(
        &mut self,
        row: &BranchTreeRow,
        click_count: usize,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.branches_ui.focus.focus(window, cx);
        if !matches!(
            row,
            BranchTreeRow::Section { .. }
                | BranchTreeRow::Folder { .. }
                | BranchTreeRow::Stash { .. }
        ) && self.workspace.panel != githalo::workspace::Panel::Repositories
        {
            self.show_repo_view(githalo::workspace::Panel::Repositories, cx);
        }
        if toggle {
            let reference = match row {
                BranchTreeRow::Head { .. } => Some("HEAD"),
                BranchTreeRow::LocalBranch { ref_str, .. }
                | BranchTreeRow::RemoteBranch { ref_str, .. }
                | BranchTreeRow::Tag { ref_str, .. } => Some(ref_str.as_str()),
                _ => None,
            };
            if let Some(reference) = reference {
                // Only the history filter is multi-select. Git commands still use the focused row.
                self.branches_ui.selected_key = Some(row.key().to_owned());
                let next = githalo::history::toggle_log_ref(
                    self.workspace.branch_filter.as_deref(),
                    reference,
                );
                self.dispatch(Action::SetBranchFilter(next), cx);
                return;
            }
        }
        match row {
            BranchTreeRow::Stash { key, entry } => {
                if self.select_tree_stash(entry, cx) {
                    self.branches_ui.selected_key = Some(key.clone());
                    if click_count == 2 {
                        self.review_tree_stash(window, cx);
                    }
                }
            }
            BranchTreeRow::Section { key, .. } | BranchTreeRow::Folder { key, .. } => {
                self.branches_ui.selected_key = Some(key.clone());
                if !self.branches_ui.collapsed.remove(key) {
                    self.branches_ui.collapsed.insert(key.clone());
                }
                self.branches_ui.collapsed_version =
                    self.branches_ui.collapsed_version.wrapping_add(1);
                cx.notify();
            }
            BranchTreeRow::Head { key, head_oid, .. } => {
                self.branches_ui.selected_key = Some(key.clone());
                match self.branches_click_mode {
                    BranchClickMode::Filter => {
                        if self.workspace.branch_filter.as_deref() != Some("HEAD") {
                            self.dispatch(Action::SetBranchFilter(Some("HEAD".to_owned())), cx);
                        } else if let Some(oid) = head_oid {
                            self.jump_to_commit_oid(oid, cx);
                        }
                    }
                    BranchClickMode::Navigate => {
                        if let Some(oid) = head_oid {
                            self.jump_to_commit_oid(oid, cx);
                        }
                    }
                }
                cx.notify();
            }
            BranchTreeRow::AllBranches { key } => {
                self.branches_ui.selected_key = Some(key.clone());
                if self.workspace.branch_filter.is_some() {
                    self.dispatch(Action::SetBranchFilter(None), cx);
                }
                cx.notify();
            }
            BranchTreeRow::LocalBranch {
                key, ref_str, oid, ..
            }
            | BranchTreeRow::RemoteBranch {
                key, ref_str, oid, ..
            } => {
                // A second click on a different row must never check it out.
                if click_count == 2 && self.branches_ui.selected_key.as_deref() == Some(key) {
                    self.run_selected_branch(Command::Checkout, window, cx);
                    return;
                }
                self.branches_ui.selected_key = Some(key.clone());
                match self.branches_click_mode {
                    BranchClickMode::Filter => {
                        if self.workspace.branch_filter.as_deref() != Some(ref_str) {
                            self.dispatch(Action::SetBranchFilter(Some(ref_str.clone())), cx);
                        }
                    }
                    BranchClickMode::Navigate => self.jump_to_commit_oid(oid, cx),
                }
                cx.notify();
            }
            BranchTreeRow::Tag {
                key, ref_str, oid, ..
            } => {
                self.branches_ui.selected_key = Some(key.clone());
                let is_active_filter =
                    self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());
                if click_count >= 2 {
                    self.jump_to_commit_oid(oid, cx);
                    return;
                }
                match self.branches_click_mode {
                    BranchClickMode::Filter => {
                        if is_active_filter {
                            self.dispatch(Action::SetBranchFilter(None), cx);
                        } else {
                            self.dispatch(Action::SetBranchFilter(Some(ref_str.clone())), cx);
                        }
                    }
                    BranchClickMode::Navigate => {
                        self.jump_to_commit_oid(oid, cx);
                    }
                }
            }
        }
    }

    #[cfg(all(test, windows))]
    pub(super) fn test_branch_click(
        &mut self,
        key: &str,
        count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.branches_ui.tree_cache.borrow().rows.clone();
        let row = rows.iter().find(|row| row.key() == key).expect(key);
        self.handle_branch_row_click(row, count, false, window, cx);
    }

    fn selected_branch_row<'a>(&self, rows: &'a [BranchTreeRow]) -> Option<&'a BranchTreeRow> {
        let key = self.branches_ui.selected_key.as_deref()?;
        rows.iter().find(|row| row.key() == key)
    }

    /// Resizable Branches & Tags drawer docked at the bottom of the Repositories sidebar.
    pub(super) fn sidebar_branches_drawer(
        &self,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let snapshot = self.active_branch_snapshot();
        let query_text = self.branches_ui.search.read(cx).text().to_owned();
        let rows = self.cached_branch_tree_rows(snapshot.as_ref(), &query_text);

        let title = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
            .map(|r| tr_format!(NavDisclosure, name = r.name.clone()))
            .unwrap_or_else(|| tr!(BRANCH_MENU_BRANCHES_TAGS).to_owned());
        let header =
            self.branches_header_bar("drawer", &title, snapshot.as_ref(), &rows, false, cx);
        let body = self.branches_tree_body(
            "drawer-branches-list",
            snapshot.as_ref(),
            rows,
            &query_text,
            cx,
        );
        // Reserve the titlebar, filters and at least two repository rows in a short window.
        let current_h = drawer_height(
            viewport_height,
            self.ui_scale as f32 / 100.,
            self.branches_drawer_height,
        );

        div()
            .h(current_h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(theme().rail_bg))
            .border_t_1()
            .border_color(rgb(theme().border_strong))
            .child({
                let max = drawer_height(
                    viewport_height,
                    self.ui_scale as f32 / 100.,
                    viewport_height,
                );
                panes::bound(
                    "branches-drawer-splitter",
                    tr!(BRANCH_MENU_BRANCHES),
                    panes::Edge::Top,
                    move || Some((current_h, panes::Range::pixels(px(140.).min(max), max))),
                    Some(panes::pixels(self.branches_drawer_height)),
                    |v, value, _| v.branches_drawer_height = px(f32::from(value.unwrap_or(302))),
                    cx,
                )
            })
            .child(header)
            .child(body)
    }

    /// Expanded standalone Branches column on the left of Log (toggled via `⌘B`).
    pub(super) fn branches_panel(&self, available: Pixels, cx: &mut Context<Self>) -> Div {
        let panel_width = self.branches_ui.panel_width(available);
        let snapshot = self.active_branch_snapshot();
        let query_text = self.branches_ui.search.read(cx).text().to_owned();
        let rows = self.cached_branch_tree_rows(snapshot.as_ref(), &query_text);

        let header = self.branches_header_bar(
            "col",
            tr!(BRANCH_MENU_BRANCHES),
            snapshot.as_ref(),
            &rows,
            true,
            cx,
        );
        let tree_body = self.branches_tree_body(
            "branches-tree-list",
            snapshot.as_ref(),
            rows,
            &query_text,
            cx,
        );

        div()
            .flex()
            .h_full()
            .flex_shrink_0()
            .child(
                div()
                    .w(panel_width)
                    .h_full()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .min_h_0()
                    .bg(rgb(theme().sidebar_bg))
                    .child(header)
                    .child(tree_body),
            )
            .child(panes::bound(
                "branches-column-splitter",
                tr!(BRANCH_MENU_BRANCHES),
                panes::Edge::Right,
                move || Some((panel_width, BranchesPanelUi::limits(available))),
                self.branches_ui.width.map(panes::pixels),
                |v, value, _| v.branches_ui.width = value.map(|n| px(f32::from(n))),
                cx,
            ))
    }

    fn branches_header_bar(
        &self,
        scope: &'static str,
        title: &str,
        snapshot: Option<&Arc<BranchSnapshot>>,
        rows: &[BranchTreeRow],
        standalone: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let writable = self.daily_can_write();
        let selected = self.selected_branch_row(rows);
        let head_oid = snapshot.and_then(|s| s.head_oid().map(ToOwned::to_owned));

        // Only a fresh snapshot can supply action targets. The saved tree
        // knows whether the buttons were available, even when HEAD was filtered out.
        let checking_head = snapshot.is_none()
            && self.workspace.daily.branches_loading
            && self.branches_ui.tree_cache.borrow().has_head;
        let create = ButtonAvailability::for_refresh(
            writable && head_oid.is_some(),
            writable && checking_head,
        );
        let create_origin = match selected {
            Some(BranchTreeRow::LocalBranch { oid, full_name, .. })
            | Some(BranchTreeRow::RemoteBranch { oid, full_name, .. })
            | Some(BranchTreeRow::Tag { oid, full_name, .. }) => {
                Some((oid.clone(), full_name.clone()))
            }
            _ => None,
        };

        let compare_target = match selected {
            Some(BranchTreeRow::LocalBranch {
                oid,
                full_name,
                is_current: false,
                ..
            })
            | Some(BranchTreeRow::RemoteBranch { oid, full_name, .. })
            | Some(BranchTreeRow::Tag { oid, full_name, .. }) => {
                Some((oid.clone(), full_name.clone()))
            }
            _ => None,
        };

        let compare = ButtonAvailability::for_refresh(
            self.active_git_ready() && compare_target.is_some() && head_oid.is_some(),
            compare_target.is_some() && checking_head,
        );
        let compare_target = compare_target.filter(|_| compare.enabled());

        let fav_target = match selected {
            Some(BranchTreeRow::LocalBranch {
                ref_str,
                is_favorite,
                ..
            })
            | Some(BranchTreeRow::RemoteBranch {
                ref_str,
                is_favorite,
                ..
            })
            | Some(BranchTreeRow::Tag {
                ref_str,
                is_favorite,
                ..
            }) => Some((ref_str.clone(), *is_favorite)),
            _ => None,
        };
        let selected_is_fav = fav_target.as_ref().is_some_and(|(_, fav)| *fav);

        let hdr_btn = |name: &'static str,
                       kind: Icon,
                       tip: &str,
                       availability: ButtonAvailability,
                       active: bool,
                       tint: Option<u32>| {
            let enabled = availability.enabled();
            let color = if availability == ButtonAvailability::Disabled {
                theme().subtle
            } else if let Some(c) = tint {
                c
            } else if active {
                theme().brand_text
            } else {
                theme().muted
            };
            div()
                .id(SharedString::from(format!("{scope}-{name}")))
                .role(Role::Button)
                .aria_label(tip.to_owned())
                .map(|b| {
                    if availability == ButtonAvailability::Checking {
                        availability.describe(b)
                    } else {
                        b.tooltip(tooltip(tip.to_owned()))
                    }
                })
                .size(px(22.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .when(active && enabled, |b| b.bg(rgb(theme().brand_bg)))
                .when(enabled, |b| {
                    b.tab_index(0).selectable_button_feedback(active)
                })
                .child(icon(kind, color))
        };

        div()
            .h(rems(if standalone { 2.125 } else { 1.6875 }))
            .px(px(8.))
            .gap(px(2.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .when(standalone, |h| {
                h.border_b_1().border_color(rgb(theme().border))
            })
            .child(
                elide(title.to_owned())
                    .flex_1()
                    .text_size(rems(0.75))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().muted)),
            )
            .child({
                let snap = snapshot.cloned();
                hdr_btn(
                    "branches-new",
                    Icon::Add,
                    tr!(COMMON_NEW_BRANCH_ACTION),
                    create,
                    false,
                    None,
                )
                .when(create.enabled(), |btn| {
                    btn.on_click(cx.listener(move |view, _, window, cx| {
                        if let Some((oid, name)) = &create_origin {
                            view.open_create_branch_at_dialog(
                                oid.clone(),
                                name.clone(),
                                window,
                                cx,
                            );
                        } else if let Some(snap) = &snap {
                            view.open_branch_form(snap.clone(), window, cx);
                        }
                    }))
                })
            })
            .child({
                let head_oid_for_cmp = head_oid.clone();
                let current_name = snapshot
                    .and_then(|s| s.branch_ref())
                    .map(|r| short_branch_display(&r.to_string_lossy()).to_owned())
                    .unwrap_or_else(|| "HEAD".to_owned());
                hdr_btn(
                    "branches-compare",
                    Icon::Compare,
                    tr!(BRANCH_MENU_COMPARE_CURRENT_BRANCH),
                    compare,
                    false,
                    None,
                )
                .when_some(compare_target, |btn, (oid, name)| {
                    btn.on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(from) = &head_oid_for_cmp {
                            view.open_compare_revisions_labeled(
                                from.clone(),
                                oid.clone(),
                                Some(current_name.clone()),
                                Some(name.clone()),
                                window,
                                cx,
                            );
                        }
                    }))
                })
            })
            .child({
                let fav_enabled = fav_target.is_some();
                let tip = if selected_is_fav {
                    tr!(BRANCH_MENU_REMOVE_SELECTED_FAVORITES)
                } else if fav_enabled {
                    tr!(BRANCH_MENU_ADD_SELECTED_FAVORITES)
                } else {
                    tr!(BRANCH_MENU_TOGGLE_FAVORITES_FILTER_SELECT_BRANCH_STAR)
                };
                hdr_btn(
                    "branches-favorite",
                    if selected_is_fav || self.branches_only_favorites {
                        Icon::StarFilled
                    } else {
                        Icon::Star
                    },
                    tip,
                    ButtonAvailability::Enabled,
                    self.branches_only_favorites && !fav_enabled,
                    if selected_is_fav || self.branches_only_favorites {
                        Some(theme().warning)
                    } else {
                        None
                    },
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some((ref_str, _)) = &fav_target {
                        view.toggle_favorite_ref(ref_str, cx);
                    } else {
                        view.branches_only_favorites = !view.branches_only_favorites;
                        view.save_preferences();
                        cx.notify();
                    }
                }))
            })
            .child(
                hdr_btn(
                    "branches-settings",
                    Icon::More,
                    tr!(BRANCH_MENU_BRANCH_VIEW_OPTIONS_ACTIONS_ACTION),
                    ButtonAvailability::Enabled,
                    false,
                    None,
                )
                .on_click(cx.listener(
                    |view, event: &gpui::ClickEvent, window, cx| {
                        view.open_menu(MenuKind::BranchTreeSettings, event.position(), window, cx);
                    },
                )),
            )
            .child(
                hdr_btn(
                    "branches-close-drawer",
                    Icon::Close,
                    tr!(BRANCH_MENU_HIDE_BRANCHES_DRAWER),
                    ButtonAvailability::Enabled,
                    false,
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.set_branches_drawer(false, cx);
                })),
            )
    }

    fn move_branch_tree(
        &mut self,
        key: &super::list_keys::Move,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::list_keys::{Move, page};
        if self.overlay.is_some() {
            return;
        }
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let rows =
            self.cached_branch_tree_rows(Some(&snapshot), self.branches_ui.search.read(cx).text());
        let current = rows
            .iter()
            .position(|row| self.branches_ui.selected_key.as_deref() == Some(row.key()));
        let Some(mut index) = key.target(current, rows.len(), page(&self.branches_ui.scroll))
        else {
            return;
        };
        let row = &rows[index];
        let depth = |row: &BranchTreeRow| match row {
            BranchTreeRow::Folder { depth, .. } => *depth,
            _ => row.leaf_depth().unwrap_or(0),
        };
        let toggle = matches!(row, BranchTreeRow::Section { expanded, .. } | BranchTreeRow::Folder { expanded, .. }
            if (*key == Move::Left && *expanded) || (*key == Move::Right && !expanded));
        if *key == Move::Open || toggle {
            self.handle_branch_row_click(row, 1, false, window, cx);
            return;
        }
        if *key == Move::Left
            && let Some(parent) = rows[..index].iter().rposition(|r| depth(r) < depth(row))
        {
            index = parent;
        } else if *key == Move::Right && rows.get(index + 1).is_some_and(|r| depth(r) > depth(row))
        {
            index += 1;
        }
        self.branches_ui.selected_key = Some(rows[index].key().to_owned());
        self.branches_ui
            .scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step_branch_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let query = self.branches_ui.search.read(cx).text();
        let snapshot = self.active_branch_snapshot();
        let rows = self.cached_branch_tree_rows(snapshot.as_ref(), query);
        let (current, total) = self.branch_match_position(&rows);
        let Some(next) = super::search_nav::next(current, total, forward) else {
            return;
        };
        if let Some((index, row)) = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.leaf_depth().is_some())
            .nth(next)
        {
            self.branches_ui.selected_key = Some(row.key().to_owned());
            self.branches_ui
                .scroll
                .scroll_to_item(index, ScrollStrategy::Center);
            cx.notify();
        }
    }

    fn branch_match_position(&self, rows: &[BranchTreeRow]) -> (Option<usize>, usize) {
        let mut current = None;
        let mut count = 0;
        for row in rows.iter().filter(|row| row.leaf_depth().is_some()) {
            if self.branches_ui.selected_key.as_deref() == Some(row.key()) {
                current = Some(count);
            }
            count += 1;
        }
        (current, count)
    }

    fn branches_tree_body(
        &self,
        list_id: &'static str,
        snapshot: Option<&Arc<BranchSnapshot>>,
        rows: Rc<Vec<BranchTreeRow>>,
        query_text: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let has_query = !query_text.trim().is_empty();
        let search_bar =
            div()
                .px(px(6.))
                .py(px(4.))
                .flex_shrink_0()
                .child(super::search_nav::filter_row(
                    "branches-nav",
                    &self.branches_ui.search,
                    if has_query {
                        let (current, total) = self.branch_match_position(&rows);
                        super::search_nav::Status::at(current, total)
                    } else {
                        super::search_nav::Status::Idle
                    },
                    Self::step_branch_match,
                    cx,
                ));

        let fav_banner = self.branches_only_favorites.then(|| {
            div()
                .h(px(24.))
                .px(px(8.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .bg(rgb(theme().warn_bg))
                .border_b_1()
                .border_color(rgb(theme().warn_border))
                .text_size(px(11.))
                .text_color(rgb(theme().warning))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(icon(Icon::StarFilled, theme().warning))
                        .child(tr!(BRANCH_MENU_FAVORITES_ONLY)),
                )
                .child(
                    div()
                        .id("clear-only-favs")
                        .px(px(4.))
                        .rounded(px(3.))
                        .button_feedback()
                        .child("×")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.branches_only_favorites = false;
                            view.save_preferences();
                            cx.notify();
                        })),
                )
        });

        let list_content: AnyElement = if self.workspace.selected.is_none() {
            empty(tr!(BRANCH_MENU_SELECT_REPOSITORY)).into_any_element()
        } else if rows.is_empty() && snapshot.is_none() && self.workspace.daily.branches_loading {
            empty(tr!(BRANCH_MENU_LOADING_BRANCHES_ACTION)).into_any_element()
        } else if rows.is_empty() {
            empty(if has_query {
                tr!(BRANCH_MENU_NO_MATCHING_BRANCHES_OR_TAGS)
            } else if self.branches_only_favorites {
                tr!(BRANCH_MENU_NO_FAVORITE_BRANCHES)
            } else {
                tr!(BRANCH_MENU_NO_BRANCHES_REPOSITORY)
            })
            .into_any_element()
        } else {
            let count = rows.len();
            let view = cx.weak_entity();
            let snap_arc = snapshot.cloned();
            let active_filter = self.workspace.branch_filter.clone();
            let selected_key = self.branches_ui.selected_key.clone();
            let writable = snapshot.is_some() && self.daily_can_write();
            uniform_list(list_id, count, move |range, window, _cx| {
                let Some(entity) = view.upgrade() else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| {
                        let row = rows.get(index)?.clone();
                        let is_selected = selected_key.as_deref() == Some(row.key());
                        Some(render_branch_row(
                            index,
                            row,
                            BranchRowCtx {
                                is_selected,
                                writable,
                                active_filter: active_filter.as_deref(),
                                snapshot: snap_arc.as_ref(),
                            },
                            &entity,
                            window,
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .track_scrollbar(&self.branches_ui.scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(search_bar)
            .children(fav_banner)
            .child(
                div()
                    .relative()
                    .key_context("BranchesTree RowList RowTree")
                    .tab_index(0)
                    .on_action(cx.listener(Self::move_branch_tree))
                    .on_action(cx.listener(|view, _: &super::workflow::FilePopup, w, cx| {
                        if view.overlay.is_none()
                            && let Some((index, kind)) = view.selected_branch_menu()
                        {
                            view.open_menu(
                                kind,
                                row_menu_anchor(&view.branches_ui.scroll, index),
                                w,
                                cx,
                            );
                        }
                    }))
                    .track_focus(&self.branches_ui.focus)
                    .flex_1()
                    .min_h_0()
                    .py(px(3.))
                    .flex()
                    .flex_col()
                    .on_action(cx.listener(|view, _: &RenameSelectedBranch, window, cx| {
                        view.run_selected_branch(Command::BranchRename, window, cx);
                    }))
                    .on_action(cx.listener(|view, _: &DeleteSelectedBranch, window, cx| {
                        view.trigger_delete_selected_branch(window, cx);
                    }))
                    .child(list_content)
                    .when(snapshot.is_none(), |panel| {
                        panel.child(div().absolute().inset_0().occlude())
                    }),
            )
    }

    pub(super) fn selected_reference(&self) -> Option<&std::ffi::OsStr> {
        Some(std::ffi::OsStr::new(
            self.branches_ui
                .selected_key
                .as_deref()?
                .strip_prefix("ref:")?,
        ))
    }

    pub(super) fn can_push_current_to(&self) -> bool {
        !self.workspace.daily.branches_loading
            && self.active_branch_snapshot().is_some_and(|s| {
                !s.remotes().is_empty()
                    && s.branches()
                        .iter()
                        .any(|b| Some(b.reference.as_os_str()) == s.branch_ref())
            })
    }

    pub(super) fn push_current_to(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.active_branch_snapshot()
            && let Some(local) = snapshot
                .branches()
                .iter()
                .find(|b| Some(b.reference.as_os_str()) == snapshot.branch_ref())
        {
            self.branch_destination(&snapshot, local, BranchDestination::Push, window, cx);
        }
    }

    fn branch_destination(
        &mut self,
        snapshot: &Arc<BranchSnapshot>,
        local: &LocalBranch,
        mode: BranchDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let upstream = local
            .upstream
            .as_ref()
            .map(|u| short_branch_display(&u.to_string_lossy()).to_owned());
        self.open_branch_destination(
            snapshot.clone(),
            local.reference.clone(),
            local.name.to_string_lossy().into_owned(),
            upstream,
            mode,
            window,
            cx,
        );
    }

    fn export_branch_tip(
        &self,
        snapshot: Arc<BranchSnapshot>,
        branch: &LocalBranch,
        cx: &mut Context<Self>,
    ) {
        let reference = branch.reference.clone();
        let suggested = format!("{}.patch", &branch.oid[..12]);
        let prompt = cx.prompt_for_new_path(&snapshot.worktree().root, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest))) = prompt.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    githalo::branch_ops::format_branch_patch(&snapshot, &reference, &dest).map(
                        |()| {
                            tr_format!(ChangeSavedPatch, dest = githalo::platform::path_text(&dest))
                        },
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.notice = Some(result.unwrap_or_else(|e| e));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn branch_command_available(&self, action: Command) -> bool {
        let Some(reference) = self.selected_reference() else {
            return false;
        };
        self.branch_action_available(action, reference)
    }

    fn branch_action_available(&self, action: Command, reference: &OsStr) -> bool {
        if action != Command::CopyBranch && !self.active_git_ready() {
            return false;
        }
        let Some(snapshot) = self.active_branch_snapshot() else {
            return false;
        };
        if self.workspace.daily.branches_loading {
            return false;
        }
        let local = snapshot
            .branches()
            .iter()
            .find(|b| b.reference == reference);
        let remote = snapshot
            .remote_branches()
            .iter()
            .any(|b| b.reference == reference);
        if local.is_none() && !remote {
            return false;
        }
        match action {
            Command::CopyBranch | Command::BranchLog => true,
            Command::BranchPush => self.daily_can_write() && local.is_some(),
            Command::BranchPushTo => {
                self.daily_can_write() && local.is_some() && !snapshot.remotes().is_empty()
            }
            Command::BranchRename | Command::SetTracked => {
                self.daily_can_write() && local.is_some()
            }
            Command::StopTracking => {
                self.daily_can_write() && local.is_some_and(|b| b.upstream.is_some())
            }
            Command::FormatPatch => local.is_some(),
            Command::FastForward => {
                self.daily_can_write()
                    && local
                        .and_then(|b| snapshot.fast_forward_target(b))
                        .is_some()
            }
            Command::BranchDelete => {
                self.daily_can_write()
                    && snapshot.branch_ref() != Some(reference)
                    && local.is_some_and(|b| b.worktree_path.is_none())
            }
            Command::Reset | Command::ResetAdvanced => self.can_start_repo_op(),
            Command::Checkout => {
                self.daily_can_write()
                    && snapshot.branch_ref() != Some(reference)
                    && local
                        .and_then(|b| b.worktree_path.as_ref())
                        .is_none_or(|p| p == &snapshot.worktree().root)
            }
            Command::Rebase | Command::Merge => {
                self.can_start_repo_op() && snapshot.branch_ref() != Some(reference)
            }
            _ => false,
        }
    }

    pub(super) fn run_selected_branch(
        &mut self,
        action: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(reference) = self.selected_reference().map(OsStr::to_owned) else {
            return;
        };
        self.run_branch_action(action, &reference, window, cx);
    }

    fn run_branch_action(
        &mut self,
        action: Command,
        reference: &OsStr,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() || !self.branch_action_available(action, reference) {
            return;
        }
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let local = snapshot
            .branches()
            .iter()
            .find(|b| b.reference == reference);
        let remote = snapshot
            .remote_branches()
            .iter()
            .find(|b| b.reference == reference);
        match action {
            Command::BranchLog => {
                self.open_branch_log(reference.to_string_lossy().into_owned(), cx)
            }
            Command::BranchPush => {
                // HEAD can change before the background worker prepares the preview.
                self.prepare_remote_for_branch(
                    RemoteOperation::Push,
                    Some(reference.to_owned()),
                    window,
                    cx,
                );
            }
            Command::CopyBranch => {
                if let Some(name) = local
                    .map(|b| b.name.to_string_lossy().into_owned())
                    .or_else(|| remote.map(|b| b.name.clone()))
                {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(name));
                }
            }
            Command::BranchDelete => self.delete_reference(reference, window, cx),
            Command::BranchRename => {
                if let Some(b) = local {
                    let name = b.name.to_string_lossy().into_owned();
                    self.open_rename_branch_dialog(
                        snapshot,
                        reference.to_owned(),
                        name,
                        window,
                        cx,
                    );
                }
            }
            Command::SetTracked | Command::StopTracking | Command::BranchPushTo => {
                if let Some(b) = local {
                    let mode = match action {
                        Command::SetTracked => BranchDestination::Track,
                        Command::StopTracking => BranchDestination::Stop,
                        _ => BranchDestination::Push,
                    };
                    self.branch_destination(&snapshot, b, mode, window, cx);
                }
            }
            Command::FormatPatch => {
                if let Some(b) = local {
                    self.export_branch_tip(snapshot.clone(), b, cx);
                }
            }
            Command::FastForward => self.dispatch_repo_op(
                RepoOpAction::FastForwardTracked {
                    snapshot,
                    reference: reference.to_owned(),
                },
                cx,
            ),
            Command::Reset | Command::ResetAdvanced => {
                if let Some(oid) = local.map(|b| &b.oid).or_else(|| remote.map(|b| &b.oid)) {
                    self.open_branch_reset(
                        oid.clone(),
                        action == Command::ResetAdvanced || remote.is_some(),
                        window,
                        cx,
                    );
                }
            }
            Command::Checkout => {
                if let Some(b) = remote {
                    self.open_checkout_remote_dialog(
                        snapshot.clone(),
                        b.reference.clone(),
                        b.name.clone(),
                        b.short_name.clone(),
                        window,
                        cx,
                    );
                } else if let Some(b) = local
                    && b.worktree_path
                        .as_ref()
                        .is_none_or(|p| p == &snapshot.worktree().root)
                {
                    self.dispatch_daily(
                        DailyAction::SwitchBranch {
                            snapshot: snapshot.clone(),
                            reference: b.reference.clone(),
                        },
                        cx,
                    );
                }
            }
            Command::Merge => self.open_merge_dialog(reference.to_owned(), window, cx),
            Command::Rebase => self.open_rebase_dialog(reference.to_owned(), window, cx),
            _ => {}
        }
    }

    fn trigger_delete_selected_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reference) = self.selected_reference().map(OsStr::to_owned) {
            self.delete_reference(&reference, window, cx);
        }
    }

    fn delete_reference(&mut self, reference: &OsStr, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || !self.daily_can_write() {
            return;
        }
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let current_ref = snapshot.branch_ref();
        let root = &snapshot.worktree().root;
        if let Some(branch) = snapshot
            .branches()
            .iter()
            .find(|b| b.reference == reference)
        {
            let is_current = current_ref == Some(branch.reference.as_os_str());
            let occupied = branch
                .worktree_path
                .as_ref()
                .is_some_and(|path| path != root);
            if !is_current && !occupied {
                let name = branch.name.to_string_lossy().into_owned();
                let reference = branch.reference.clone();
                self.open_delete_branch_dialog(snapshot, reference, name, window, cx);
            }
            return;
        }
        if let Some(remote) = snapshot
            .remote_branches()
            .iter()
            .find(|b| b.reference == reference)
        {
            let target = snapshot.worktree().clone();
            self.open_delete_remote_branch_dialog(
                target,
                remote.remote.clone(),
                remote.short_name.clone(),
                window,
                cx,
            );
            return;
        }
        if let Some(tag) = snapshot.tags().iter().find(|t| t.reference == reference) {
            let target = snapshot.worktree().clone();
            let name = tag.name.clone();
            self.open_delete_tag_dialog(target, name, window, cx);
        }
    }

    /// Context menu for the Branches Settings gear button.
    pub(super) fn branch_tree_settings_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let filter_mode = self.branches_click_mode == BranchClickMode::Filter;
        let mut items = vec![
            super::overlay::marked_menu_item(
                "bt-setting-group",
                tr!(BRANCH_MENU_GROUP_DIRECTORY),
                self.branches_group_by_dir,
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_group_by_dir = !view.branches_group_by_dir;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            super::overlay::marked_menu_item(
                "bt-setting-tags",
                tr!(BRANCH_MENU_SHOW_TAGS),
                self.branches_show_tags,
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_show_tags = !view.branches_show_tags;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            super::overlay::marked_menu_item(
                "bt-setting-stashes",
                tr!(BRANCH_MENU_SHOW_STASHES),
                self.branches_show_stashes,
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_show_stashes = !view.branches_show_stashes;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            super::overlay::marked_menu_item(
                "bt-setting-favs",
                tr!(BRANCH_MENU_SHOW_ONLY_FAVORITES),
                self.branches_only_favorites,
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_only_favorites = !view.branches_only_favorites;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
            super::overlay::marked_menu_item(
                "bt-setting-mode-filter",
                tr!(BRANCH_MENU_FILTER_LOG_BRANCH_SELECTION),
                filter_mode,
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_click_mode = BranchClickMode::Filter;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            super::overlay::marked_menu_item(
                "bt-setting-mode-navigate",
                tr!(BRANCH_MENU_NAVIGATE_LOG_BRANCH_SELECTION),
                !filter_mode,
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_click_mode = BranchClickMode::Navigate;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
        ];
        items.push(menu_rule());
        items.push(menu_item(
            "bt-setting-expand-all",
            tr!(BRANCH_MENU_EXPAND_ALL_DIRECTORIES),
            None,
            cx,
            |view, _, window, cx| {
                view.branches_ui.collapsed.clear();
                view.branches_ui.collapsed_version =
                    view.branches_ui.collapsed_version.wrapping_add(1);
                view.close_overlay(window, cx);
            },
        ));
        items.push(menu_item(
            "bt-setting-collapse-all",
            tr!(BRANCH_MENU_COLLAPSE_ALL_DIRECTORIES),
            None,
            cx,
            |view, _, window, cx| {
                if let Some(snap) = view.active_branch_snapshot() {
                    let query = view.branches_ui.search.read(cx).text().to_owned();
                    let empty = HashSet::new();
                    let all_rows = build_branch_tree_rows(
                        &snap,
                        &TreeBuildOptions {
                            query: &query,
                            group_by_dir: view.branches_group_by_dir,
                            show_tags: view.branches_show_tags,
                            only_favorites: view.branches_only_favorites,
                            favorites: &view.favorite_branches,
                            collapsed: &empty,
                        },
                    );
                    view.branches_ui.collapsed.insert(STASH_SECTION.into());
                    for row in all_rows {
                        if let BranchTreeRow::Section { key, .. }
                        | BranchTreeRow::Folder { key, .. } = row
                        {
                            view.branches_ui.collapsed.insert(key);
                        }
                    }
                    view.branches_ui.collapsed_version =
                        view.branches_ui.collapsed_version.wrapping_add(1);
                }
                view.close_overlay(window, cx);
            },
        ));
        if self.daily_can_write()
            && self
                .branches_ui
                .selected_key
                .as_deref()
                .is_some_and(|k| k.starts_with("ref:"))
        {
            items.push(menu_item_shortcut(
                "bt-setting-delete-sel",
                tr!(BRANCH_MENU_DELETE_SELECTED_BRANCH_OR_TAG_ACTION),
                "⌫",
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.trigger_delete_selected_branch(window, cx);
                },
            ));
        }
        if self.workspace.branch_filter.is_some() {
            items.push(menu_rule());
            items.push(self.active_git_menu_item(
                "bt-setting-clear-filter",
                tr!(BRANCH_MENU_CLEAR_ACTIVE_BRANCH_FILTER),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch(Action::SetBranchFilter(None), cx);
                },
            ));
        }
        items.push(menu_rule());
        items.push(self.active_git_menu_item(
            "bt-setting-refresh",
            tr!(BRANCH_MENU_REFRESH_BRANCHES),
            None,
            cx,
            |view, _, window, cx| {
                view.close_overlay(window, cx);
                view.dispatch_daily(DailyAction::LoadBranches, cx);
            },
        ));
        items
    }

    /// Context menu for a node in the Branches tree (matching Figure 3).
    pub(super) fn selected_branch_menu(&self) -> Option<(usize, MenuKind)> {
        let cache = self.branches_ui.tree_cache.borrow();
        let snapshot = cache.snapshot.as_ref()?;
        if !self
            .active_branch_snapshot()
            .is_some_and(|s| Arc::ptr_eq(&s, snapshot))
        {
            return None;
        }
        let key = self.branches_ui.selected_key.as_deref()?;
        let (index, row) = cache
            .rows
            .iter()
            .enumerate()
            .find(|(_, row)| row.key() == key)?;
        let target = match row {
            BranchTreeRow::LocalBranch {
                reference,
                ref_str,
                full_name,
                oid,
                upstream,
                behind,
                upstream_gone,
                is_current,
                occupied_path,
                ..
            } => BranchMenuTarget::Local {
                snapshot: snapshot.clone(),
                reference: reference.clone(),
                ref_str: ref_str.clone(),
                name: full_name.clone(),
                oid: oid.clone(),
                upstream: upstream.clone(),
                behind: *behind,
                upstream_gone: *upstream_gone,
                is_current: *is_current,
                occupied: occupied_path.is_some(),
            },
            BranchTreeRow::RemoteBranch {
                reference,
                ref_str,
                full_name,
                remote,
                short_name,
                oid,
                ..
            } => BranchMenuTarget::Remote {
                snapshot: snapshot.clone(),
                reference: reference.clone(),
                ref_str: ref_str.clone(),
                full_name: full_name.clone(),
                remote: remote.clone(),
                short_name: short_name.clone(),
                oid: oid.clone(),
            },
            BranchTreeRow::Head { branch_label, .. } => BranchMenuTarget::Head {
                snapshot: snapshot.clone(),
                current_label: branch_label.clone(),
            },
            BranchTreeRow::Tag {
                ref_str,
                full_name,
                oid,
                ..
            } => BranchMenuTarget::Tag {
                target: snapshot.worktree().clone(),
                ref_str: ref_str.clone(),
                name: full_name.clone(),
                oid: oid.clone(),
            },
            BranchTreeRow::Section { key, .. } if key == "section:local" => {
                return Some((index, MenuKind::Workflow(&[Command::NewBranch])));
            }
            BranchTreeRow::Section {
                is_remote_section: true,
                ..
            } => BranchMenuTarget::RemoteRoot {
                target: snapshot.worktree().clone(),
                remote_name: None,
            },
            BranchTreeRow::Folder {
                remote_name: Some(name),
                ..
            } => BranchMenuTarget::RemoteRoot {
                target: snapshot.worktree().clone(),
                remote_name: Some(name.clone()),
            },
            _ => return None,
        };
        Some((index, MenuKind::BranchTreeItem(target)))
    }

    pub(super) fn branch_tree_item_menu(
        &self,
        target: &BranchMenuTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if let BranchMenuTarget::Local {
            snapshot,
            reference,
            ..
        }
        | BranchMenuTarget::Remote {
            snapshot,
            reference,
            ..
        } = target
            && (self.selected_reference() != Some(reference.as_os_str())
                || !self
                    .workspace
                    .matches_branch_selection(snapshot, Some(reference)))
        {
            return vec![];
        }
        let writable = self.daily_can_write();
        let can_repo_op = self.can_start_repo_op();
        match target {
            BranchMenuTarget::Head {
                snapshot,
                current_label,
            } => {
                let mut items = Vec::new();
                if writable && snapshot.head_oid().is_some() {
                    let snap = snapshot.clone();
                    items.push(menu_item(
                        "bt-head-new-branch",
                        tr_format!(BranchMenuNewBranchAction, current_label),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_branch_form(snap.clone(), window, cx);
                        },
                    ));
                }
                if self.workspace.branch_filter.is_some() {
                    items.push(self.active_git_menu_item(
                        "bt-head-clear-filter",
                        tr!(BRANCH_MENU_SHOW_ALL_BRANCHES_LOG),
                        None,
                        cx,
                        |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(Action::SetBranchFilter(None), cx);
                        },
                    ));
                }
                if let Some(oid) = snapshot.head_oid().map(ToOwned::to_owned) {
                    items.push(menu_item(
                        "bt-head-jump",
                        tr!(BRANCH_MENU_JUMP_HEAD_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&oid, cx);
                        },
                    ));
                }
                items
            }
            BranchMenuTarget::RemoteRoot {
                target,
                remote_name,
            } => {
                if self.active_worktree() != Some(target) {
                    return vec![];
                }
                use super::admin::RemoteCommand;
                use super::commands::disabled_item;
                let target_clone = target.clone();
                let mut items = Vec::new();
                if let Some(name) = remote_name {
                    items.push(disabled_item(
                        "remote-push-to",
                        tr!(WORKFLOW_PUSH_TO).into(),
                        Command::BranchPushTo.hint(self.workflow_keys),
                        true,
                    ));
                    items.push(disabled_item(
                        "remote-pull",
                        tr!(WORKFLOW_PULL).into(),
                        Command::Pull.hint(self.workflow_keys),
                        true,
                    ));
                    items.push(disabled_item(
                        "remote-fetch-more",
                        tr!(WORKFLOW_FETCH_MORE).into(),
                        "",
                        true,
                    ));
                    items.push(menu_rule());
                    items.push(disabled_item(
                        "remote-rename",
                        tr!(COMMON_RENAME_ACTION).into(),
                        "F2",
                        true,
                    ));
                    for (id, label, command) in [
                        ("remote-delete", tr!(WORKFLOW_DELETE), RemoteCommand::Delete),
                        ("remote-url", tr!(WORKFLOW_COPY_URL), RemoteCommand::CopyUrl),
                        (
                            "remote-properties",
                            tr!(WORKFLOW_PROPERTIES),
                            RemoteCommand::Properties,
                        ),
                    ] {
                        let name = name.clone();
                        let target = target.clone();
                        if matches!(command, RemoteCommand::Properties) {
                            items.push(disabled_item(
                                "remote-depth",
                                tr!(WORKFLOW_DEPTH).into(),
                                "",
                                true,
                            ));
                        }
                        if !self.active_git_ready()
                            || (!writable && matches!(command, RemoteCommand::Delete))
                        {
                            items.push(disabled_item(id, label.into(), "", false));
                        } else {
                            items.push(menu_item(id, label, None, cx, move |v, _, w, cx| {
                                v.close_overlay(w, cx);
                                v.request_remote_command(
                                    target.clone(),
                                    name.clone(),
                                    command,
                                    w,
                                    cx,
                                );
                            }));
                        }
                    }
                    items.push(menu_rule());
                }
                items.push(self.active_git_menu_item(
                    "bt-manage-remotes",
                    if let Some(name) = remote_name {
                        tr_format!(BranchMenuManageRemoteRemotesAction, name)
                    } else {
                        tr!(BRANCH_MENU_MANAGE_REMOTES_ACTION).to_owned()
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_remotes_dialog(target_clone.clone(), window, cx);
                    },
                ));
                if let Some(id) = self.workspace.selected {
                    items.push(self.git_menu_item(
                        "bt-fetch-remotes",
                        tr!(BRANCH_MENU_FETCH_ALL_REMOTES),
                        "",
                        move |v| v.repo_git_ready(id),
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(Action::FetchRepo(id), cx);
                        },
                    ));
                }
                items
            }
            BranchMenuTarget::Local {
                snapshot,
                reference,
                ref_str,
                name,
                oid,
                upstream,
                behind,
                upstream_gone,
                is_current,
                occupied,
            } => {
                let active_matches = self.active_worktree() == Some(snapshot.worktree());
                let enabled = writable && active_matches;
                let current_ref = snapshot.branch_ref().map(OsString::from);
                let current_name = snapshot
                    .branch_ref()
                    .map(|r| short_branch_display(&r.to_string_lossy()).to_owned())
                    .unwrap_or_else(|| "HEAD".to_owned());
                let head_oid = snapshot.head_oid().map(ToOwned::to_owned);
                let is_fav = self.favorite_branches.contains(ref_str);
                let is_filtered = self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());

                let mut items = self.workflow_items(super::commands::LOCAL_BRANCH_MENU, cx);
                if enabled {
                    items.push(menu_rule());
                    let oid_c = oid.clone();
                    let name_c = name.clone();
                    items.push(menu_item(
                        "bt-new-from",
                        tr_format!(BranchMenuNewBranchActionName, name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_branch_at_dialog(
                                oid_c.clone(),
                                name_c.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                if enabled
                    && !*is_current
                    && !*occupied
                    && can_repo_op
                    && let Some(onto_ref) = current_ref.clone()
                {
                    let target = snapshot.worktree().clone();
                    let b_ref = reference.clone();
                    let b_name = name.clone();
                    let o_name = current_name.clone();
                    items.push(menu_item(
                        "bt-checkout-rebase",
                        tr_format!(BranchMenuCheckoutRebaseOnto, current_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_checkout_and_rebase_dialog(
                                target.clone(),
                                b_ref.clone(),
                                b_name.clone(),
                                onto_ref.clone(),
                                o_name.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                if enabled {
                    items.push(menu_rule());
                }
                if !*is_current && let Some(from_oid) = head_oid.clone() {
                    let to_oid = oid.clone();
                    let cur_label = current_name.clone();
                    let target_label = name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-compare-current",
                        tr_format!(BranchMenuCompare, current_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_revisions_labeled(
                                from_oid.clone(),
                                to_oid.clone(),
                                Some(cur_label.clone()),
                                Some(target_label.clone()),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let from_oid = oid.clone();
                    let label = name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-diff-working-tree",
                        tr!(BRANCH_MENU_SHOW_DIFF_WORKING_TREE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_working_tree_dialog(
                                from_oid.clone(),
                                label.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                // Group 4: New Worktree from branch
                items.push(menu_rule());
                {
                    let wt_branch = name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-new-worktree",
                        tr_format!(BranchMenuNewWorktreeAction, name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_worktree_dialog(Some(wt_branch.clone()), window, cx);
                        },
                    ));
                }

                // Group 5: Pull / Push / Upstream / Filter / Favorite / Copy
                items.push(menu_rule());
                if enabled
                    && !*occupied
                    && let Some(up) = upstream.as_deref()
                {
                    if *is_current {
                        items.push(menu_item_shortcut(
                            "bt-pull",
                            tr!(COMMON_PULL_ACTION),
                            Command::Pull.hint(self.workflow_keys),
                            cx,
                            |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.prepare_remote(RemoteOperation::Pull, window, cx);
                            },
                        ));
                    } else {
                        let pull_ref = reference.clone();
                        let subtitle = if *upstream_gone {
                            tr_format!(CommonUpstreamGone, up)
                        } else if *behind > 0 {
                            tr_format!(CommonFastForwardBehindNoCheckout, up, behind)
                        } else {
                            tr_format!(CommonFastForwardWithoutCheckout, up)
                        };
                        items.push(menu_item(
                            "bt-pull-ff",
                            tr!(COMMON_FAST_FORWARD_UPDATE_ACTION),
                            Some(subtitle),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.prepare_remote_for_branch(
                                    RemoteOperation::Pull,
                                    Some(pull_ref.clone()),
                                    window,
                                    cx,
                                );
                            },
                        ));
                    }
                }
                {
                    let filter_ref = ref_str.clone();
                    let jump_oid = oid.clone();
                    let fav_ref = ref_str.clone();
                    items.push(self.active_git_menu_item(
                        "bt-filter-log",
                        if is_filtered {
                            tr!(BRANCH_MENU_CLEAR_LOG_BRANCH_FILTER).to_owned()
                        } else {
                            tr_format!(BranchMenuFilterLog, name)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if is_filtered {
                                view.dispatch(Action::SetBranchFilter(None), cx);
                            } else {
                                view.dispatch(
                                    Action::SetBranchFilter(Some(filter_ref.clone())),
                                    cx,
                                );
                            }
                        },
                    ));
                    items.push(menu_item(
                        "bt-jump-commit",
                        tr!(BRANCH_MENU_NAVIGATE_BRANCH_TIP_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&jump_oid, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-toggle-fav",
                        if is_fav {
                            tr!(BRANCH_MENU_REMOVE_FAVORITES)
                        } else {
                            tr!(BRANCH_MENU_ADD_FAVORITES)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.toggle_favorite_ref(&fav_ref, cx);
                        },
                    ));
                }

                items
            }
            BranchMenuTarget::Remote {
                snapshot,
                reference: _,
                ref_str,
                full_name,
                remote,
                short_name,
                oid,
            } => {
                let active_matches = self.active_worktree() == Some(snapshot.worktree());
                let enabled = writable && active_matches;
                let current_name = snapshot
                    .branch_ref()
                    .map(|r| short_branch_display(&r.to_string_lossy()).to_owned())
                    .unwrap_or_else(|| "HEAD".to_owned());
                let head_oid = snapshot.head_oid().map(ToOwned::to_owned);
                let is_fav = self.favorite_branches.contains(ref_str);
                let is_filtered = self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());

                let mut items = self.workflow_items(super::commands::BRANCH_MENU, cx);
                items.push(menu_rule());
                if enabled {
                    let n_oid = oid.clone();
                    let n_name = full_name.clone();
                    items.push(menu_item(
                        "bt-remote-new-branch",
                        tr_format!(BranchMenuNewBranchActionFullName, full_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_branch_at_dialog(
                                n_oid.clone(),
                                n_name.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                items.push(menu_rule());
                if let Some(from_oid) = head_oid {
                    let to_oid = oid.clone();
                    let cur_label = current_name.clone();
                    let target_label = full_name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-remote-compare",
                        tr_format!(BranchMenuCompare, current_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_revisions_labeled(
                                from_oid.clone(),
                                to_oid.clone(),
                                Some(cur_label.clone()),
                                Some(target_label.clone()),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let from_oid = oid.clone();
                    let label = full_name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-remote-diff-wt",
                        tr!(BRANCH_MENU_SHOW_DIFF_WORKING_TREE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_working_tree_dialog(
                                from_oid.clone(),
                                label.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                items.push(menu_rule());
                {
                    let wt_branch = full_name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-remote-worktree",
                        tr_format!(BranchMenuNewWorktreeActionFullName, full_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_worktree_dialog(Some(wt_branch.clone()), window, cx);
                        },
                    ));
                }

                items.push(menu_rule());
                {
                    let filter_ref = ref_str.clone();
                    let jump_oid = oid.clone();
                    let fav_ref = ref_str.clone();
                    items.push(self.active_git_menu_item(
                        "bt-remote-filter",
                        if is_filtered {
                            tr!(BRANCH_MENU_CLEAR_LOG_BRANCH_FILTER).to_owned()
                        } else {
                            tr_format!(BranchMenuFilterLogFullName, full_name)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if is_filtered {
                                view.dispatch(Action::SetBranchFilter(None), cx);
                            } else {
                                view.dispatch(
                                    Action::SetBranchFilter(Some(filter_ref.clone())),
                                    cx,
                                );
                            }
                        },
                    ));
                    items.push(menu_item(
                        "bt-remote-jump",
                        tr!(BRANCH_MENU_NAVIGATE_BRANCH_TIP_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&jump_oid, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-remote-fav",
                        if is_fav {
                            tr!(BRANCH_MENU_REMOVE_FAVORITES)
                        } else {
                            tr!(BRANCH_MENU_ADD_FAVORITES)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.toggle_favorite_ref(&fav_ref, cx);
                        },
                    ));
                }

                if enabled {
                    items.push(menu_rule());
                    let d_target = snapshot.worktree().clone();
                    let d_remote = remote.clone();
                    let d_branch = short_name.clone();
                    items.push(menu_item_shortcut(
                        "bt-remote-delete",
                        tr!(BRANCH_MENU_DELETE_REMOTE_BRANCH_ACTION),
                        if cfg!(windows) { "Delete" } else { "⌫" },
                        cx,
                        move |view, _, window, cx| {
                            view.open_delete_remote_branch_dialog(
                                d_target.clone(),
                                d_remote.clone(),
                                d_branch.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                items
            }
            BranchMenuTarget::Tag {
                target,
                ref_str,
                name,
                oid,
            } => {
                let is_fav = self.favorite_branches.contains(ref_str);
                let is_filtered = self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());
                let head_oid = self
                    .active_branch_snapshot()
                    .and_then(|s| s.head_oid().map(ToOwned::to_owned));
                let mut items = Vec::new();
                if writable {
                    let n_oid = oid.clone();
                    let n_name = name.clone();
                    items.push(menu_item(
                        "bt-tag-new-branch",
                        tr_format!(BranchMenuNewBranchTagAction, name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_branch_at_dialog(
                                n_oid.clone(),
                                n_name.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                if let Some(from_oid) = head_oid {
                    let to_oid = oid.clone();
                    let tag_label = name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-tag-compare",
                        tr!(BRANCH_MENU_COMPARE_CURRENT_HEAD),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_revisions_labeled(
                                from_oid.clone(),
                                to_oid.clone(),
                                Some("HEAD".to_owned()),
                                Some(tag_label.clone()),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let from_oid = oid.clone();
                    let tag_label = name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-tag-diff-wt",
                        tr!(BRANCH_MENU_SHOW_DIFF_WORKING_TREE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_working_tree_dialog(
                                from_oid.clone(),
                                tag_label.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                items.push(menu_rule());
                {
                    let filter_ref = ref_str.clone();
                    let jump_oid = oid.clone();
                    let fav_ref = ref_str.clone();
                    let copy_name = name.clone();
                    items.push(self.active_git_menu_item(
                        "bt-tag-filter",
                        if is_filtered {
                            tr!(BRANCH_MENU_CLEAR_LOG_TAG_FILTER).to_owned()
                        } else {
                            tr_format!(BranchMenuFilterLog, name)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if is_filtered {
                                view.dispatch(Action::SetBranchFilter(None), cx);
                            } else {
                                view.dispatch(
                                    Action::SetBranchFilter(Some(filter_ref.clone())),
                                    cx,
                                );
                            }
                        },
                    ));
                    items.push(menu_item(
                        "bt-tag-jump",
                        tr!(BRANCH_MENU_NAVIGATE_TAG_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&jump_oid, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-tag-fav",
                        if is_fav {
                            tr!(BRANCH_MENU_REMOVE_FAVORITES)
                        } else {
                            tr!(BRANCH_MENU_ADD_FAVORITES)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.toggle_favorite_ref(&fav_ref, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-tag-copy",
                        tr!(BRANCH_MENU_COPY_TAG_NAME),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_name.clone()));
                            view.close_overlay(window, cx);
                        },
                    ));
                }
                if writable {
                    items.push(menu_rule());
                    let t_manage = target.clone();
                    let name_manage = name.clone();
                    let t_del = target.clone();
                    let name_del = name.clone();
                    items.push(menu_item(
                        "bt-tag-manage",
                        tr!(BRANCH_MENU_PUSH_MANAGE_TAGS_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_tags_dialog(
                                t_manage.clone(),
                                Some(name_manage.clone()),
                                window,
                                cx,
                            );
                        },
                    ));
                    items.push(menu_item_shortcut(
                        "bt-tag-delete",
                        tr!(BRANCH_MENU_DELETE_LOCAL_TAG_ACTION),
                        "⌫",
                        cx,
                        move |view, _, window, cx| {
                            view.open_delete_tag_dialog(
                                t_del.clone(),
                                name_del.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                items
            }
        }
    }

    pub(super) fn open_checkout_remote_dialog(
        &mut self,
        snapshot: Arc<BranchSnapshot>,
        remote_ref: OsString,
        remote_display: String,
        suggested_local: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            TextField::new(
                msg::BRANCH_MENU_LOCAL_BRANCH_NAME,
                suggested_local,
                false,
                cx,
            )
        });
        self.open_confirmation(
            Dialog::CheckoutRemote(CheckoutRemoteForm {
                snapshot,
                remote_ref,
                remote_display,
                input: input.clone(),
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn blocked_checkout_dialog(
        &self,
        request: &BlockedCheckout,
        confirm_discard: bool,
        auto_stash: bool,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(request.worktree());
        let explanation = if confirm_discard {
            tr!(CHECKOUT_CONFIRM_DISCARD)
        } else if request.includes_untracked() {
            tr!(CHECKOUT_STASH_UNTRACKED)
        } else {
            tr!(CHECKOUT_STASH_TRACKED)
        };
        let cancel = text_button("cancel-checkout", tr!(COMMON_CANCEL), false)
            .w(px(104.))
            .justify_center()
            .on_click(cx.listener(|view, _, window, cx| view.close_overlay(window, cx)));
        let buttons = div().flex().flex_wrap().justify_end().gap(px(8.));
        let buttons = if confirm_discard {
            buttons.child(cancel).child(
                danger_button("confirm-checkout-discard", tr!(CHECKOUT_DISCARD), enabled)
                    .w(px(104.))
                    .justify_center()
                    .when(enabled, |b| {
                        b.on_click(cx.listener(|view, _, window, cx| {
                            view.resolve_checkout(CheckoutChoice::Discard, window, cx)
                        }))
                    }),
            )
        } else {
            buttons
                .child(
                    command_button("checkout-save-stash", tr!(COMMON_SAVE_STASH), true, enabled)
                        .w(px(104.))
                        .justify_center()
                        .when(enabled, |b| {
                            b.on_click(cx.listener(|view, _, window, cx| {
                                view.resolve_checkout(CheckoutChoice::SaveStash, window, cx)
                            }))
                        }),
                )
                .child(
                    danger_button("checkout-discard", tr!(CHECKOUT_DISCARD), enabled)
                        .w(px(104.))
                        .justify_center()
                        .when(enabled, |b| {
                            b.on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::BlockedCheckout {
                                    confirm_discard,
                                    ..
                                })) = &mut view.overlay
                                {
                                    *confirm_discard = true;
                                    cx.notify();
                                }
                            }))
                        }),
                )
                .child(cancel)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(tr!(BRANCH_MENU_CHECKOUT)))
            .child(tr_format!(CheckoutBlocked, branch = request.branch()))
            .child(
                div()
                    .id("checkout-paths")
                    .max_h((height - px(360.)).clamp(px(48.), px(200.)))
                    .overflow_x_scroll()
                    .scrollable_y()
                    .p(px(8.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .rounded(px(4.))
                    .children(
                        request.paths().map(|path| {
                            div().whitespace_nowrap().child(path.display().to_string())
                        }),
                    ),
            )
            .child(
                div()
                    .when(confirm_discard, |d| d.text_color(rgb(theme().error)))
                    .child(explanation),
            )
            .when(!confirm_discard, |dialog| {
                dialog.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            super::repository_settings::setting_checkbox(
                                "checkout-auto-stash",
                                tr!(CHECKOUT_AUTO_STASH),
                                auto_stash,
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::BlockedCheckout {
                                    auto_stash,
                                    ..
                                })) = &mut view.overlay
                                {
                                    *auto_stash = !*auto_stash;
                                    cx.notify();
                                }
                            })),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme().muted))
                                .child(tr!(CHECKOUT_AUTO_STASH_HINT)),
                        ),
                )
            })
            .child(buttons)
    }

    fn resolve_checkout(
        &mut self,
        choice: CheckoutChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::BlockedCheckout {
            request,
            confirm_discard,
            auto_stash,
        })) = &self.overlay
        else {
            return;
        };
        if !self.daily_can_write()
            || self.active_worktree() != Some(request.worktree())
            || *confirm_discard != (choice == CheckoutChoice::Discard)
        {
            return;
        }
        let request = request.clone();
        let choice = if *auto_stash && choice == CheckoutChoice::SaveStash {
            CheckoutChoice::SaveStashAndRemember
        } else {
            choice
        };
        self.dismiss_overlay_after_submit(window, cx);
        self.dispatch_daily(DailyAction::ResolveCheckout { request, choice }, cx);
    }

    pub(super) fn checkout_remote_dialog(
        &self,
        form: &CheckoutRemoteForm,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled =
            self.daily_can_write() && self.active_worktree() == Some(form.snapshot.worktree());
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| {
                    view.submit_checkout_remote(window, cx)
                }),
            )
            .child(dialog_heading(tr!(BRANCH_MENU_CHECKOUT_REMOTE_BRANCH)))
            .child(review_detail(
                tr!(COMMON_REMOTE_BRANCH),
                form.remote_display.clone(),
            ))
            .child(form.input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-checkout-remote",
                tr!(BRANCH_MENU_CHECKOUT_TRACK),
                enabled,
                Self::submit_checkout_remote,
                cx,
            ))
    }

    fn submit_checkout_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::CheckoutRemote(form))) = &mut self.overlay else {
            return;
        };
        if active_target.as_ref() != Some(form.snapshot.worktree()) {
            return;
        }
        if form.input.read(cx).is_composing() {
            return;
        }
        let local_name = form.input.read(cx).text().trim().to_owned();
        if local_name.is_empty() {
            form.error = Some(tr!(BRANCH_MENU_ENTER_LOCAL_BRANCH_NAME).into());
            cx.notify();
            return;
        }
        let action = RepoOpAction::CheckoutRemoteBranch {
            snapshot: form.snapshot.clone(),
            remote_ref: form.remote_ref.clone(),
            local_name,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn open_delete_remote_branch_dialog(
        &mut self,
        target: WorktreeTarget,
        remote: String,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_confirmation(
            Dialog::DeleteRemoteBranch(DeleteRemoteBranchDialog {
                target,
                remote,
                branch,
            }),
            window,
            cx,
        );
    }

    pub(super) fn delete_remote_branch_dialog(
        &self,
        dialog: &DeleteRemoteBranchDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(&dialog.target);
        let full = format!("{}/{}", dialog.remote, dialog.branch);
        let target = dialog.target.clone();
        let remote = dialog.remote.clone();
        let branch = dialog.branch.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(BRANCH_MENU_DELETE_REMOTE_BRANCH)))
            .child(review_detail(tr!(COMMON_REMOTE), dialog.remote.clone()))
            .child(review_detail(tr!(BRANCH_MENU_BRANCH), full))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme().warning))
                    .child(tr!(
                        BRANCH_MENU_RUNS_GIT_PUSH_DELETE_REMOVES_BRANCH_REMOTE_REPOSITORY
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-del-remote", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| {
                                view.close_overlay(window, cx);
                            }),
                        ),
                    )
                    .child(
                        danger_button(
                            "confirm-del-remote",
                            tr!(BRANCH_MENU_DELETE_REMOTE_BRANCH),
                            enabled,
                        )
                        .when(enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_repo_op(
                                    RepoOpAction::DeleteRemoteBranch {
                                        target: target.clone(),
                                        remote: remote.clone(),
                                        branch: branch.clone(),
                                    },
                                    cx,
                                );
                            }))
                        }),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_checkout_and_rebase_dialog(
        &mut self,
        target: WorktreeTarget,
        branch_ref: OsString,
        branch_name: String,
        onto_ref: OsString,
        onto_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_confirmation(
            Dialog::CheckoutAndRebase(CheckoutAndRebaseDialog {
                target,
                branch_ref,
                branch_name,
                onto_ref,
                onto_name,
                autostash: false,
            }),
            window,
            cx,
        );
    }

    pub(super) fn checkout_and_rebase_dialog(
        &self,
        dialog: &CheckoutAndRebaseDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.can_start_repo_op() && self.active_worktree() == Some(&dialog.target);
        let autostash = dialog.autostash;
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(BRANCH_MENU_CHECKOUT_REBASE)))
            .child(review_detail(
                tr!(BRANCH_MENU_CHECKOUT_BRANCH),
                dialog.branch_name.clone(),
            ))
            .child(review_detail(
                tr!(BRANCH_MENU_REBASE_ONTO_BRANCH_MENU),
                dialog.onto_name.clone(),
            ))
            .child(
                div()
                    .id("checkout-rebase-autostash")
                    .role(Role::CheckBox)
                    .selectable_button_feedback(autostash)
                    .aria_toggled(if autostash {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(check_indicator(autostash))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme().text))
                            .child(tr!(
                                BRANCH_MENU_AUTOMATICALLY_STASH_POP_LOCAL_CHANGES_AUTOSTASH
                            )),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(Overlay::Dialog(Dialog::CheckoutAndRebase(d))) =
                            &mut view.overlay
                        {
                            d.autostash = !d.autostash;
                            cx.notify();
                        }
                    })),
            )
            .child(self.review_buttons(
                "confirm-checkout-rebase",
                tr!(BRANCH_MENU_CHECKOUT_REBASE_BRANCH_MENU),
                enabled,
                Self::submit_checkout_and_rebase,
                cx,
            ))
    }

    fn submit_checkout_and_rebase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(Overlay::Dialog(Dialog::CheckoutAndRebase(dialog))) = &self.overlay else {
            return;
        };
        if self.active_worktree() != Some(&dialog.target) {
            return;
        }
        let action = RepoOpAction::CheckoutAndRebase {
            target: dialog.target.clone(),
            branch_ref: dialog.branch_ref.clone(),
            onto_ref: dialog.onto_ref.clone(),
            autostash: dialog.autostash,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }
}

pub(super) fn menu_item_shortcut(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    shortcut: &'static str,
    cx: &mut Context<DesktopView>,
    on_click: impl Fn(&mut DesktopView, &gpui::ClickEvent, &mut Window, &mut Context<DesktopView>)
    + 'static,
) -> AnyElement {
    marked_menu_item_shortcut(id, label, shortcut, false, cx, on_click)
}

pub(super) fn marked_menu_item_shortcut(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    shortcut: &'static str,
    checked: bool,
    cx: &mut Context<DesktopView>,
    on_click: impl Fn(&mut DesktopView, &gpui::ClickEvent, &mut Window, &mut Context<DesktopView>)
    + 'static,
) -> AnyElement {
    let on_click = std::rc::Rc::new(on_click);
    super::window_menu::shortcut_row(id, label.into(), shortcut, checked)
        .on_click(cx.listener(move |view, event, window, cx| {
            cx.stop_propagation();
            view.run_menu_action(event, window, cx, std::rc::Rc::clone(&on_click));
        }))
        .into_any_element()
}

struct BranchRowCtx<'a> {
    is_selected: bool,
    writable: bool,
    active_filter: Option<&'a str>,
    snapshot: Option<&'a Arc<BranchSnapshot>>,
}

fn favorite_branch_star() -> Div {
    div()
        .flex_shrink_0()
        .child(icon(Icon::StarFilled, theme().warning))
}

fn render_branch_row(
    index: usize,
    row: BranchTreeRow,
    ctx: BranchRowCtx<'_>,
    entity: &Entity<DesktopView>,
    window: &mut Window,
) -> AnyElement {
    let BranchRowCtx {
        is_selected,
        writable,
        active_filter,
        snapshot,
    } = ctx;
    let click_row = row.clone();
    let base = div()
        .id(("branch-tree-row", index))
        .role(Role::ListItem)
        .aria_selected(is_selected)
        .h(rems(1.625))
        .mx(px(4.))
        .px(px(6.))
        .when_some(row.leaf_depth(), |r, depth| {
            r.pl(px(depth as f32 * 14. + 18.))
        })
        .rounded(px(5.))
        .flex()
        .items_center()
        .gap(px(5.))
        .when(is_selected, |el| el.bg(rgb(theme().active)))
        .hover(move |s| {
            s.bg(rgb(if is_selected {
                theme().active
            } else {
                theme().hover
            }))
        });

    #[cfg(all(test, windows))]
    let base = if let BranchTreeRow::LocalBranch { full_name, .. } = &row {
        super::repo_tabs::native_test::track_as(base, format!("branch-{full_name}").into())
    } else {
        base
    };
    match row {
        BranchTreeRow::Stash { key, entry } => {
            let (label, hint) = stash_row_labels(&entry);
            base.aria_label(hint.clone())
                .tooltip(tooltip(hint))
                .child(icon(Icon::Stash, theme().warning))
                .child(elide(label).flex_1().text_size(rems(0.8125)))
                .on_click(
                    window.listener_for(entity, move |v, e: &gpui::ClickEvent, w, cx| {
                        v.handle_branch_row_click(&click_row, e.click_count(), false, w, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(entity, move |v, e: &gpui::MouseDownEvent, w, cx| {
                        if v.select_tree_stash(&entry, cx) {
                            v.branches_ui.selected_key = Some(key.clone());
                            v.open_menu(
                                MenuKind::StashActions(Box::new(entry.clone())),
                                e.position,
                                w,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    }),
                )
                .into_any_element()
        }
        BranchTreeRow::Head { branch_label, .. } => {
            let menu_snap = snapshot.cloned();
            let menu_label = branch_label.clone();
            let is_filtered = active_filter.is_some_and(|refs| refs.lines().any(|r| r == "HEAD"));
            base.when(is_filtered && !is_selected, |el| {
                el.bg(rgb(theme().brand_bg))
            })
            .child(icon(Icon::HeadTag, theme().brand))
            .child(
                elide(tr!(BRANCH_MENU_HEAD_CURRENT_BRANCH))
                    .flex_1()
                    .text_size(rems(0.8125))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if is_filtered {
                        theme().brand_text
                    } else {
                        theme().text
                    })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().subtle))
                    .child(branch_label),
            )
            .when(is_filtered, |el| {
                el.child(
                    div()
                        .size(px(5.5))
                        .flex_shrink_0()
                        .rounded(px(999.))
                        .bg(rgb(theme().brand)),
                )
            })
            .on_click(window.listener_for(
                entity,
                move |view, event: &gpui::ClickEvent, window, cx| {
                    view.handle_branch_row_click(
                        &click_row,
                        event.click_count(),
                        event.modifiers().secondary(cx),
                        window,
                        cx,
                    );
                },
            ))
            .on_mouse_down(
                MouseButton::Right,
                window.listener_for(
                    entity,
                    move |view, event: &gpui::MouseDownEvent, window, cx| {
                        view.branches_ui.selected_key = Some("head".to_owned());
                        if let Some(snap) = &menu_snap {
                            view.open_menu(
                                MenuKind::BranchTreeItem(BranchMenuTarget::Head {
                                    snapshot: snap.clone(),
                                    current_label: menu_label.clone(),
                                }),
                                event.position,
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    },
                ),
            )
            .into_any_element()
        }
        BranchTreeRow::AllBranches { .. } => {
            let is_filtered = active_filter.is_none();
            base.when(is_filtered && !is_selected, |el| {
                el.bg(rgb(theme().brand_bg))
            })
            .child(icon(
                Icon::AllBranches,
                if is_filtered {
                    theme().brand
                } else {
                    theme().subtle
                },
            ))
            .child(
                elide(tr!(BRANCH_MENU_ALL_BRANCHES))
                    .flex_1()
                    .text_size(rems(0.8125))
                    .font_weight(if is_filtered {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if is_filtered {
                        theme().brand_text
                    } else {
                        theme().muted
                    })),
            )
            .when(is_filtered, |el| {
                el.child(
                    div()
                        .size(px(5.5))
                        .flex_shrink_0()
                        .rounded(px(999.))
                        .bg(rgb(theme().brand)),
                )
            })
            .on_click(window.listener_for(
                entity,
                move |view, event: &gpui::ClickEvent, window, cx| {
                    view.handle_branch_row_click(
                        &click_row,
                        event.click_count(),
                        event.modifiers().secondary(cx),
                        window,
                        cx,
                    );
                },
            ))
            .into_any_element()
        }
        BranchTreeRow::Section {
            key,
            title,
            count,
            expanded,
            is_remote_section,
        } => {
            let menu_snap = snapshot.cloned();
            let row_el = base
                .child(icon(
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    theme().subtle,
                ))
                .child(
                    elide(title)
                        .flex_1()
                        .text_size(rems(0.8125))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme().text)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.7))
                        .text_color(rgb(theme().subtle))
                        .child(count.to_string()),
                )
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(
                            &click_row,
                            event.click_count(),
                            event.modifiers().secondary(cx),
                            window,
                            cx,
                        );
                    },
                ));
            if is_remote_section {
                row_el
                    .on_mouse_down(
                        MouseButton::Right,
                        window.listener_for(
                            entity,
                            move |view, event: &gpui::MouseDownEvent, window, cx| {
                                view.branches_ui.selected_key = Some(key.clone());
                                if let Some(snap) = &menu_snap {
                                    view.open_menu(
                                        MenuKind::BranchTreeItem(BranchMenuTarget::RemoteRoot {
                                            target: snap.worktree().clone(),
                                            remote_name: None,
                                        }),
                                        event.position,
                                        window,
                                        cx,
                                    );
                                }
                                cx.stop_propagation();
                            },
                        ),
                    )
                    .into_any_element()
            } else if key == "section:local" {
                row_el
                    .on_mouse_down(
                        MouseButton::Right,
                        window.listener_for(entity, move |v, e: &gpui::MouseDownEvent, w, cx| {
                            v.open_menu(
                                MenuKind::Workflow(&[Command::NewBranch]),
                                e.position,
                                w,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element()
            } else {
                row_el.into_any_element()
            }
        }
        BranchTreeRow::Folder {
            key,
            label,
            depth,
            count,
            expanded,
            remote_name,
        } => {
            let indent = px((depth as f32) * 14.);
            let menu_snap = snapshot.cloned();
            let row_el = base
                .pl(indent + px(5.))
                .child(icon(
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    theme().subtle,
                ))
                .child(icon(Icon::Folder, theme().muted))
                .child(
                    elide(label)
                        .flex_1()
                        .text_size(rems(0.8125))
                        .text_color(rgb(theme().text)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.7))
                        .text_color(rgb(theme().subtle))
                        .child(count.to_string()),
                )
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(
                            &click_row,
                            event.click_count(),
                            event.modifiers().secondary(cx),
                            window,
                            cx,
                        );
                    },
                ));
            if let Some(remote) = remote_name {
                row_el
                    .on_mouse_down(
                        MouseButton::Right,
                        window.listener_for(
                            entity,
                            move |view, event: &gpui::MouseDownEvent, window, cx| {
                                view.branches_ui.selected_key = Some(key.clone());
                                if let Some(snap) = &menu_snap {
                                    view.open_menu(
                                        MenuKind::BranchTreeItem(BranchMenuTarget::RemoteRoot {
                                            target: snap.worktree().clone(),
                                            remote_name: Some(remote.clone()),
                                        }),
                                        event.position,
                                        window,
                                        cx,
                                    );
                                }
                                cx.stop_propagation();
                            },
                        ),
                    )
                    .into_any_element()
            } else {
                row_el.into_any_element()
            }
        }
        BranchTreeRow::LocalBranch {
            key,
            depth: _,
            label,
            full_name,
            reference,
            ref_str,
            oid: _,
            upstream,
            ahead,
            behind,
            upstream_gone,
            is_current,
            is_favorite,
            occupied_path,
        } => {
            let is_filtered = active_filter.is_some_and(|refs| refs.lines().any(|r| r == ref_str));
            let icon_color = if is_current {
                theme().brand
            } else {
                theme().muted
            };
            let occupied = occupied_path.is_some();
            let has_counts = !occupied && (behind > 0 || ahead > 0);
            let target_branch_arg = (!is_current).then(|| reference.clone());

            let sync_badges = has_counts.then(|| {
                let mut container = div().flex().items_center().flex_shrink_0().gap(px(3.));
                if behind > 0 {
                    let up_desc = upstream.as_deref().unwrap_or("");
                    let tip = match (is_current, up_desc.is_empty()) {
                        (true, false) => {
                            tr_format!(BranchMenuPullBehind, full_name, up_desc, behind)
                        }
                        (true, true) => {
                            tr_format!(BranchMenuPullBehindFullNameBehind, full_name, behind)
                        }
                        (false, false) => tr_format!(
                            BranchMenuFastForwardBehindWithoutCheckout,
                            full_name,
                            up_desc,
                            behind
                        ),
                        (false, true) => tr_format!(
                            BranchMenuFastForwardBehindWithoutCheckoutFullNameBehind,
                            full_name,
                            behind
                        ),
                    };
                    container = container.child(local_branch_sync_pill(
                        ("bt-pull-badge", index),
                        format!("↓{behind}"),
                        tip,
                        writable,
                        target_branch_arg.clone(),
                        SyncDirection::Pull,
                        entity,
                        window,
                    ));
                }
                if ahead > 0 {
                    let up_desc = upstream.as_deref().unwrap_or("");
                    let tip = match (is_current, up_desc.is_empty()) {
                        (true, false) => tr_format!(BranchMenuPushAhead, full_name, up_desc, ahead),
                        (true, true) => {
                            tr_format!(BranchMenuPushAheadFullNameAhead, full_name, ahead)
                        }
                        (false, false) => tr_format!(
                            BranchMenuPushAheadWithoutCheckout,
                            full_name,
                            up_desc,
                            ahead
                        ),
                        (false, true) => tr_format!(
                            BranchMenuPushAheadWithoutCheckoutFullNameAhead,
                            full_name,
                            ahead
                        ),
                    };
                    container = container.child(local_branch_sync_pill(
                        ("bt-push-badge", index),
                        format!("↑{ahead}"),
                        tip,
                        writable,
                        target_branch_arg.clone(),
                        SyncDirection::Push,
                        entity,
                        window,
                    ));
                }
                container
            });

            base.child(icon(Icon::Branch, icon_color))
                .child(
                    elide(label)
                        .flex_shrink(0.5)
                        .text_size(rems(0.8125))
                        .when(is_current, |t| t.font_weight(FontWeight::SEMIBOLD))
                        .text_color(rgb(if is_filtered {
                            theme().brand_text
                        } else {
                            theme().text
                        })),
                )
                .when(is_favorite, |row| row.child(favorite_branch_star()))
                .children(sync_badges)
                .when_some(upstream, |r, up| {
                    let text = if upstream_gone {
                        tr_format!(BranchMenuGone, up)
                    } else {
                        up
                    };
                    r.child(
                        elide(text.clone())
                            .id(("branch-upstream", index))
                            .tooltip(tooltip(text))
                            .text_size(rems(0.66))
                            .text_color(rgb(if upstream_gone {
                                theme().warning
                            } else {
                                theme().subtle
                            })),
                    )
                })
                .when(is_filtered, |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .size(px(6.))
                            .rounded(px(999.))
                            .bg(rgb(theme().brand)),
                    )
                })
                .when(occupied, |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .text_color(rgb(theme().subtle))
                            .child("wt"),
                    )
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(
                            &click_row,
                            event.click_count(),
                            event.modifiers().secondary(cx),
                            window,
                            cx,
                        );
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.branches_ui.focus.focus(window, cx);
                            view.branches_ui.selected_key = Some(key.clone());
                            if let Some((_, kind)) = view.selected_branch_menu() {
                                view.open_menu(kind, event.position, window, cx);
                            }
                            cx.stop_propagation();
                        },
                    ),
                )
                .into_any_element()
        }
        BranchTreeRow::RemoteBranch {
            key,
            label,
            ref_str,
            is_favorite,
            ..
        } => {
            let is_filtered = active_filter.is_some_and(|refs| refs.lines().any(|r| r == ref_str));
            base.child(icon(Icon::Branch, theme().remote_text))
                .child(
                    elide(label)
                        .flex_shrink(0.5)
                        .text_size(rems(0.8125))
                        .text_color(rgb(if is_filtered {
                            theme().brand_text
                        } else {
                            theme().text
                        })),
                )
                .when(is_favorite, |row| row.child(favorite_branch_star()))
                .when(is_filtered, |r| {
                    r.child(div().size(px(6.)).rounded(px(999.)).bg(rgb(theme().brand)))
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(
                            &click_row,
                            event.click_count(),
                            event.modifiers().secondary(cx),
                            window,
                            cx,
                        );
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.branches_ui.selected_key = Some(key.clone());
                            if let Some((_, kind)) = view.selected_branch_menu() {
                                view.open_menu(kind, event.position, window, cx);
                            }
                            cx.stop_propagation();
                        },
                    ),
                )
                .into_any_element()
        }
        BranchTreeRow::Tag {
            key,
            label,
            full_name,
            ref_str,
            oid,
            is_favorite,
            ..
        } => {
            let is_filtered = active_filter.is_some_and(|refs| refs.lines().any(|r| r == ref_str));
            let (kind, icon_color) = if is_favorite {
                (Icon::StarFilled, theme().warning)
            } else {
                (Icon::Tag, theme().warning)
            };
            let menu_snap = snapshot.cloned();
            base.child(icon(kind, icon_color))
                .child(
                    elide(label)
                        .flex_1()
                        .text_size(rems(0.8125))
                        .text_color(rgb(if is_filtered {
                            theme().brand_text
                        } else {
                            theme().text
                        })),
                )
                .when(is_filtered, |r| {
                    r.child(div().size(px(6.)).rounded(px(999.)).bg(rgb(theme().brand)))
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(
                            &click_row,
                            event.click_count(),
                            event.modifiers().secondary(cx),
                            window,
                            cx,
                        );
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.branches_ui.selected_key = Some(key.clone());
                            if let Some(snap) = &menu_snap {
                                view.open_menu(
                                    MenuKind::BranchTreeItem(BranchMenuTarget::Tag {
                                        target: snap.worktree().clone(),
                                        ref_str: ref_str.clone(),
                                        name: full_name.clone(),
                                        oid: oid.clone(),
                                    }),
                                    event.position,
                                    window,
                                    cx,
                                );
                            }
                            cx.stop_propagation();
                        },
                    ),
                )
                .into_any_element()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn local_branch_sync_pill(
    id: (&'static str, usize),
    label: String,
    tip: String,
    writable: bool,
    branch_ref: Option<OsString>,
    direction: SyncDirection,
    entity: &Entity<DesktopView>,
    window: &mut Window,
) -> AnyElement {
    sync_badge_action(
        sync_count_badge(id, label, direction.colors()),
        tip,
        writable,
    )
    .when(writable, |badge| {
        badge.on_click(window.listener_for(entity, move |view, _, window, cx| {
            cx.stop_propagation();
            view.prepare_remote_for_branch(direction.operation(), branch_ref.clone(), window, cx);
        }))
    })
    .into_any_element()
}

use super::commands::Command;

#[cfg(test)]
impl GraphBranch {
    pub(super) fn assert_actions(&self, reference: &str) {
        use Command::*;
        let full = OsStr::new(reference);
        let (namespace, name) = reference
            .strip_prefix("refs/")
            .unwrap()
            .split_once('/')
            .unwrap();
        assert_eq!(
            self.action(BranchLog),
            Some(GraphBranchAction::Log(reference))
        );
        assert_eq!(
            self.action(CopyBranch),
            Some(GraphBranchAction::CopyName(name))
        );
        assert_eq!(
            self.action(BranchDelete),
            Some(GraphBranchAction::Delete(full))
        );
        for command in [Checkout, Merge, Rebase] {
            assert_eq!(
                self.action(command),
                Some(GraphBranchAction::Branch(command, full))
            );
        }
        for command in [BranchPush, BranchPushTo, BranchRename] {
            assert_eq!(
                self.action(command),
                (namespace == "heads").then_some(GraphBranchAction::Branch(command, full))
            );
        }
    }
}

#[cfg(test)]
pub(super) use tests::git as test_git;

#[cfg(all(test, windows))]
mod native_conflicts;

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::branch_ops::read_branches;
    use githalo::worktree::WorktreeId;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn branch_column_saves_the_same_limit_it_renders() {
        for (window, maximum) in [(800., 400.), (1120., 560.), (1500., 750.)] {
            let limits = BranchesPanelUi::limits(px(window));
            assert_eq!(limits.clamp(px(950.)), px(maximum));
            assert_eq!(limits.value(px(950.)), maximum as u16);
        }
    }

    #[test]
    fn short_windows_keep_repository_space_without_overwriting_preference() {
        assert_eq!(drawer_height(px(519.), 1., px(236.)), px(183.));
        assert_eq!(drawer_height(px(460.), 1., px(236.)), px(124.));
        assert_eq!(drawer_height(px(810.), 1., px(236.)), px(236.));
        assert_eq!(drawer_height(px(810.), 1., px(154.)), px(154.));
        assert!(drawer_height(px(610.), 1.3, px(236.)) < px(180.));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Requires a Windows desktop and a separate GPUI process"]
    fn native_stash_tree_review_and_conflict_buttons() {
        use crate::ui::repo_tabs::native_test::{click, control_center, drag_right};
        use githalo::conflict_ops::ConflictAction::*;
        use githalo::workspace::Panel;
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            time::Duration,
        };

        let (_repo, target) = crate::ui::daily::tests::init_test_repo();
        let root = target.root;
        let file = root.join("new2.txt");
        fs::write(&file, "base\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "base"]);
        for value in ["older", "newer"] {
            fs::write(&file, value).unwrap();
            git(&root, &["stash", "push", "-m", value]);
        }
        fs::write(&file, "ours\n").unwrap();
        git(&root, &["commit", "-am", "ours"]);
        let apply = Command::new("git")
            .current_dir(&root)
            .args(["stash", "apply"])
            .output()
            .unwrap();
        assert!(!apply.status.success());
        git(&root, &["init", "-q", "submodule2"]);
        let dir = tempfile::tempdir().unwrap();
        // This test runs in a dedicated process with an isolated workspace.
        unsafe {
            std::env::set_var("GITHALO_DB", dir.path().join("stash.sqlite3"));
            std::env::set_var("GIT_CONFIG_GLOBAL", dir.path().join("global"));
        }
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        gpui_platform::application().with_quit_mode(gpui::QuitMode::Explicit).run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(crate::ui::detached::options("GitHalo · Stash".into(), None, cx),
                |w, cx| cx.new(|cx| DesktopView::new(w, Default::default(), None, cx)));
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                let mut grip_x = px(0.);
                for _ in 0..200 {
                    bg.timer(Duration::from_millis(100)).await;
                    handle.update(cx, |v, w, cx| {
                        match step {
                            0 if v.workspace.ready => v.dispatch(Action::AddRepo {path: root.clone(), group: None}, cx),
                            1 | 2 if v.stash_can_write() && v.active_branch_snapshot().is_some() => {
                                let snapshot = v.active_branch_snapshot();
                                let rows = v.cached_branch_tree_rows(snapshot.as_ref(), "");
                                let Some(row) = rows.iter().find(|row| matches!(row, BranchTreeRow::Stash {entry,..} if entry.index == 1)) else { return };
                                v.handle_branch_row_click(row, step, false, w, cx);
                                assert!(v.stash_patch_available());
                                assert_eq!(v.workspace.stashes.selected.as_ref().unwrap().index, 1);
                                assert_eq!(v.overlay.is_some(), step == 2);
                            }
                            3 if matches!(&v.overlay, Some(Overlay::Dialog(Dialog::ReviewStash(_)))) => {
                                v.close_overlay(w, cx);
                                v.show_repo_view(Panel::Commit, cx);
                            }
                            4 if v.conflict_action_enabled(TakeTheirs) => {
                                assert!(v.conflict_action_enabled(TakeOurs));
                                assert!(!v.conflict_action_enabled(Stage));
                                assert_eq!(v.conflict_menu_items(Path::new("new2.txt"), cx).len(), 3);
                                let grip = control_center("working-state-size");
                                grip_x = grip.x;
                                drag_right(grip, px(16.), w, cx);
                            }
                            5 => {
                                assert!(control_center("working-state-size").x > grip_x + px(10.));
                                assert!(!v.panes.dragging());
                                v.run_workflow(crate::ui::commands::Command::Delete, w, cx);
                                assert!(matches!(&v.overlay, Some(Overlay::Dialog(Dialog::Local(_)))));
                                v.close_overlay(w, cx);
                                v.select_all_working(cx);
                                assert_eq!(v.working_group().unwrap().len(), 2);
                                v.run_workflow(crate::ui::commands::Command::Delete, w, cx);
                                assert!(matches!(&v.overlay, Some(Overlay::Dialog(Dialog::Local(_)))));
                                v.close_overlay(w, cx);
                                v.clear_working_group(cx);
                                assert!(root.join("new2.txt").exists());
                                assert!(root.join("submodule2/.git").exists());
                                v.run_workflow(crate::ui::commands::Command::Discard, w, cx);
                                assert!(matches!(&v.overlay, Some(Overlay::Dialog(Dialog::ConfirmConflict(_)))));
                                v.close_overlay(w, cx);
                                assert!(!v.workspace.writing(v.workspace.selected.unwrap()));
                                assert!(fs::read_to_string(root.join("new2.txt")).unwrap().contains("<<<<<<<"));
                                click("take-theirs", MouseButton::Left, false, w, cx);
                            }
                            6 if matches!(&v.overlay, Some(Overlay::Dialog(Dialog::ConfirmConflict(_)))) => {
                                v.dispatch(Action::RefreshActive, cx);
                                click("confirm-conflict", MouseButton::Left, false, w, cx);
                            }
                            7 if v.conflict_action_enabled(TakeOurs) && !v.conflict_action_enabled(TakeTheirs) => {
                                assert!(v.conflict_action_enabled(Stage));
                            }
                            8 => click("stage-resolution", MouseButton::Left, false, w, cx),
                            9 if v.daily_can_write() && !v.workspace.daily.changes_loading && !v.workspace.daily.changes_summary.has_conflicts => {
                                assert_eq!(v.stash_snapshot().unwrap().entries().len(), 2);
                                finished.store(true, Ordering::Relaxed);
                            }
                            _ => return,
                        }
                        step += 1;
                    }).unwrap();
                    if step == 10 { break; }
                }
                eprintln!("Stash and conflict phases: {step}/10");
                cx.update(|cx| cx.quit());
            }).detach();
        });
        assert!(done.load(Ordering::Relaxed));
        assert_eq!(fs::read_to_string(file).unwrap(), "newer");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Requires a Windows desktop and a separate GPUI process"]
    fn native_checkout_auto_stash_requires_save_and_escape_preserves_edits() {
        use crate::ui::repo_tabs::native_test::click;
        use githalo::repository_settings::{Key, Settings};
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            time::Duration,
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.name", "Test"]);
        git(&root, &["config", "user.email", "test@example.invalid"]);
        let file = root.join("new2.txt");
        fs::write(&file, "one\n2\n3\n4\n5\nlast\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "one"]);
        git(&root, &["switch", "-c", "other"]);
        fs::write(&file, "two\n2\n3\n4\n5\nlast\n").unwrap();
        git(&root, &["commit", "-qam", "two"]);
        git(&root, &["switch", "main"]);
        fs::write(&file, "one\n2\n3\n4\n5\nlocal edit\n").unwrap();
        let global = dir.path().join("global.gitconfig");
        let root = root.canonicalize().unwrap();
        fs::write(&global, "[githalo]\ncheckoutautostash = true\n").unwrap();
        // This test runs in a dedicated process with an isolated workspace.
        unsafe {
            std::env::set_var("GITHALO_DB", dir.path().join("checkout.sqlite3"));
            std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        }
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        gpui_platform::application()
            .with_quit_mode(gpui::QuitMode::Explicit)
            .run(move |cx| {
                crate::ui::bind_keys(cx);
                let opened = cx.open_window(
                    crate::ui::detached::options("GitHalo · Checkout".into(), None, cx),
                    |w, cx| cx.new(|cx| DesktopView::new(w, Default::default(), None, cx)),
                );
                let bg = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    let handle = opened.await.unwrap();
                    let mut step = 0;
                    for _ in 0..150 {
                        bg.timer(Duration::from_millis(100)).await;
                        handle
                            .update(cx, |v, w, cx| {
                                match step {
                                    0 if v.workspace.ready => v.dispatch(
                                        Action::AddRepo {
                                            path: root.clone(),
                                            group: None,
                                        },
                                        cx,
                                    ),
                                    1 | 5
                                        if v.daily_can_write()
                                            && v.workspace.daily.branches.is_some() =>
                                    {
                                        v.dispatch_daily(
                                            DailyAction::SwitchBranch {
                                                snapshot: v
                                                    .workspace
                                                    .daily
                                                    .branches
                                                    .clone()
                                                    .unwrap(),
                                                reference: "refs/heads/other".into(),
                                            },
                                            cx,
                                        );
                                    }
                                    2 | 6
                                        if matches!(
                                            &v.overlay,
                                            Some(Overlay::Dialog(Dialog::BlockedCheckout {
                                                confirm_discard: false,
                                                auto_stash: false,
                                                ..
                                            }))
                                        ) =>
                                    {
                                        assert!(v.workspace.daily.error.is_none());
                                        click(
                                            "checkout-auto-stash",
                                            MouseButton::Left,
                                            false,
                                            w,
                                            cx,
                                        );
                                    }
                                    3 if matches!(
                                        &v.overlay,
                                        Some(Overlay::Dialog(Dialog::BlockedCheckout {
                                            auto_stash: true,
                                            ..
                                        }))
                                    ) =>
                                    {
                                        w.defer(cx, |w, cx| {
                                            assert!(w.dispatch_keystroke(
                                                gpui::Keystroke::parse("escape").unwrap(),
                                                cx
                                            ));
                                        });
                                    }
                                    4 if v.overlay.is_none()
                                        && v.workspace.daily.checkout.is_none() =>
                                    {
                                        assert!(v.workspace.daily.error.is_none());
                                        assert!(
                                            !Settings::load(&root)
                                                .unwrap()
                                                .local(Key::CheckoutAutoStash)
                                        );
                                        assert!(
                                            fs::read_to_string(root.join("new2.txt"))
                                                .unwrap()
                                                .ends_with("local edit\n")
                                        );
                                    }
                                    7 if matches!(
                                        &v.overlay,
                                        Some(Overlay::Dialog(Dialog::BlockedCheckout {
                                            auto_stash: true,
                                            ..
                                        }))
                                    ) =>
                                    {
                                        v.resolve_checkout(CheckoutChoice::SaveStash, w, cx);
                                    }
                                    8 if v.overlay.is_none()
                                        && !v.workspace.has_active_writes() =>
                                    {
                                        assert!(
                                            v.workspace.daily.error.is_none(),
                                            "{:?}",
                                            v.workspace.daily.error
                                        );
                                        let settings = Settings::load(&root).unwrap();
                                        assert!(settings.local(Key::CheckoutAutoStash));
                                        assert_eq!(settings.value(Key::CheckoutAutoStash), "true");
                                        settings
                                            .save(
                                                [(Key::CheckoutAutoStash, "false".into())].into(),
                                                true,
                                            )
                                            .unwrap();
                                        finished.store(true, Ordering::Relaxed);
                                    }
                                    _ => return,
                                }
                                step += 1;
                            })
                            .unwrap();
                        if step == 9 {
                            break;
                        }
                    }
                    eprintln!("Checkout dialog phases: {step}/9");
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        assert!(done.load(Ordering::Relaxed));
        assert_eq!(
            fs::read_to_string(global).unwrap(),
            "[githalo]\ncheckoutautostash = true\n"
        );
        assert_eq!(
            fs::read_to_string(file).unwrap().replace("\r\n", "\n"),
            "two\n2\n3\n4\n5\nlocal edit\n"
        );
    }

    pub(in crate::ui) fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn make_tree_repo() -> (tempfile::TempDir, BranchSnapshot) {
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join("origin.git");
        let local = dir.path().join("repo");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&local).unwrap();
        git(&bare, &["init", "--bare", "--initial-branch=main"]);
        git(&local, &["init", "--initial-branch=main"]);
        git(&local, &["config", "user.name", "Tester"]);
        git(&local, &["config", "user.email", "tester@example.com"]);
        fs::write(local.join("a.txt"), "1\n").unwrap();
        git(&local, &["add", "a.txt"]);
        git(&local, &["commit", "-m", "init"]);
        git(&local, &["remote", "add", "origin", bare.to_str().unwrap()]);

        for name in [
            "x-branch-1",
            "gitbutler/target",
            "xsh/dev",
            "dev",
            "release",
        ] {
            git(&local, &["branch", name]);
        }
        // The tree reads local tracking refs. No remote transport is needed.
        for name in ["main", "gitbutler/target", "xsh/dev"] {
            git(
                &local,
                &["update-ref", &format!("refs/remotes/origin/{name}"), name],
            );
        }
        git(&local, &["branch", "--set-upstream-to=origin/main", "main"]);
        git(&local, &["tag", "v1.0.0"]);
        git(&local, &["checkout", "x-branch-1"]);

        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: fs::canonicalize(&local).unwrap(),
            path_revision: 1,
        };
        let snap = read_branches(&target).expect("read_branches");
        (dir, snap)
    }

    #[test]
    fn stash_section_follows_stack_order_collapse_and_search() {
        let (_dir, snapshot) = make_tree_repo();
        let target = snapshot.worktree();
        let root = &target.root;
        let mut rows = Vec::new();
        append_stash_rows(&mut rows, &[], "", false);
        assert!(rows.is_empty());
        for message in ["older work", "latest"] {
            fs::write(root.join("a.txt"), message).unwrap();
            git(root, &["stash", "push", "-m", message]);
        }
        let list = githalo::stash::read_stashes(target).unwrap();
        append_stash_rows(&mut rows, list.entries(), "", true);
        assert!(matches!(
            rows.as_slice(),
            [BranchTreeRow::Section {
                count: 2,
                expanded: false,
                ..
            }]
        ));
        rows.clear();
        append_stash_rows(&mut rows, list.entries(), "", false);
        assert!(
            matches!(&rows[1], BranchTreeRow::Stash {entry, ..} if entry.message.contains("latest"))
        );
        let key = rows[2].key().to_owned();
        assert_eq!(rows[2].leaf_depth(), Some(1));
        rows.clear();
        append_stash_rows(&mut rows, list.entries(), "OLDER", true);
        assert!(
            matches!(rows.as_slice(), [BranchTreeRow::Section {count: 1, expanded: true, ..}, BranchTreeRow::Stash {entry, ..}] if entry.index == 1)
        );
        assert_eq!(rows[1].key(), key);
        rows.clear();
        append_stash_rows(&mut rows, list.entries(), "missing stash", false);
        assert!(rows.is_empty());

        let branches = build_branch_tree_rows(
            &snapshot,
            &TreeBuildOptions {
                query: "",
                group_by_dir: true,
                show_tags: true,
                only_favorites: false,
                favorites: &BTreeSet::new(),
                collapsed: &HashSet::from(["section:local".into()]),
            },
        );
        let count = branches.len();
        let mut cache = BranchesTreeCache {
            rows: Rc::new(branches.clone()),
            branch_row_count: count,
            ..Default::default()
        };
        cache.replace_stashes(Some(&Arc::new(list)), false);
        let previous_frame = cache.rows.clone();
        git(root, &["stash", "drop"]);
        let remaining = Arc::new(githalo::stash::read_stashes(target).unwrap());
        cache.replace_stashes(Some(&remaining), false);
        assert_eq!(previous_frame.len(), count + 3);
        assert_eq!(&cache.rows[..count], branches.as_slice());
        assert!(matches!(
            &cache.rows[count..],
            [BranchTreeRow::Section { count: 1, .. }, BranchTreeRow::Stash { entry, .. }]
                if entry.index == 0 && entry.message.contains("older work")
        ));
        git(root, &["stash", "drop"]);
        let empty = Arc::new(githalo::stash::read_stashes(target).unwrap());
        cache.replace_stashes(Some(&empty), false);
        assert_eq!(cache.rows.as_slice(), branches.as_slice());
    }

    #[test]
    fn graph_branch_target_requires_matching_worktree_ref_and_commit() {
        let (_dir, snap) = make_tree_repo();
        let mut branch = GraphBranch::new(
            snap.worktree().clone(),
            snap.head_oid().unwrap().to_owned(),
            "refs/heads/xsh/dev".into(),
        );
        assert!(branch.matches_snapshot(&snap));
        branch.reference = "refs/remotes/origin/xsh/dev".into();
        assert!(branch.matches_snapshot(&snap));
        assert_eq!(branch.name(), "origin/xsh/dev");
        branch.reference = "refs/heads/origin/xsh/dev".into();
        assert!(!branch.matches_snapshot(&snap));
        branch.reference = "refs/heads/main".into();
        branch.target.path_revision += 1;
        assert!(!branch.matches_snapshot(&snap));
        branch.target = snap.worktree().clone();
        branch.oid = "0".repeat(40);
        assert!(!branch.matches_snapshot(&snap));
    }

    #[test]
    fn graph_push_preview_keeps_clicked_branch_when_head_switches_on_the_same_commit() {
        let (_dir, snapshot) = make_tree_repo();
        let target = snapshot.worktree();
        let root = &target.root;
        git(root, &["config", "push.default", "current"]);
        let reference = GraphBranch::reference(&CommitRef {
            kind: CommitRefKind::Head,
            name: "x-branch-1".into(),
        })
        .unwrap();
        let branch = GraphBranch::new(
            target.clone(),
            snapshot.head_oid().unwrap().into(),
            reference,
        );
        assert_eq!(snapshot.branch_ref(), Some(OsStr::new(&branch.reference)));

        git(root, &["checkout", "main"]);
        let updated = read_branches(target).unwrap();
        assert_eq!(updated.head_oid(), snapshot.head_oid());
        assert!(branch.matches_snapshot(&updated));
        let preview =
            githalo::branch_ops::preview_push_branch(target, OsStr::new(&branch.reference))
                .unwrap();
        assert!(!preview.is_current_branch());
        assert_eq!(preview.branch_ref(), "refs/heads/x-branch-1");
        assert_eq!(preview.remote_ref(), "refs/heads/x-branch-1");
    }

    #[test]
    fn tree_groups_by_directory_and_prioritizes_current_and_favorites() {
        let (_dir, snap) = make_tree_repo();
        let mut favs = BTreeSet::new();
        favs.insert("refs/heads/main".to_owned());
        let collapsed = HashSet::new();

        let rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "",
                group_by_dir: true,
                show_tags: false,
                only_favorites: false,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );

        // Order in Local should be: current (x-branch-1), favorite (main), dirs (gitbutler, xsh), regular (dev, release)
        let local_items: Vec<&str> = rows
            .iter()
            .skip_while(
                |r| !matches!(r, BranchTreeRow::Section { key, .. } if key == "section:local"),
            )
            .skip(1)
            .take_while(|r| !matches!(r, BranchTreeRow::Section { .. }))
            .map(|r| match r {
                BranchTreeRow::Folder { label, .. } => label.as_str(),
                BranchTreeRow::LocalBranch { label, .. } => label.as_str(),
                _ => "",
            })
            .collect();

        assert_eq!(
            local_items,
            vec![
                "x-branch-1",
                "main",
                "gitbutler",
                "target",
                "xsh",
                "dev",
                "dev",
                "release"
            ]
        );

        // Tags hidden when show_tags is false and query is empty
        assert!(!rows.iter().any(|r| matches!(r, BranchTreeRow::Tag { .. })));
    }

    #[test]
    fn tree_search_auto_expands_collapsed_dirs_and_matches_tags() {
        let (_dir, snap) = make_tree_repo();
        let favs = BTreeSet::new();
        let mut collapsed = HashSet::new();
        collapsed.insert("section:local".to_owned());
        collapsed.insert("dir:local/gitbutler".to_owned());

        let rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "target",
                group_by_dir: true,
                show_tags: false,
                only_favorites: false,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );
        assert!(rows.iter().any(|r| matches!(
            r,
            BranchTreeRow::LocalBranch { full_name, .. } if full_name == "gitbutler/target"
        )));
        assert!(rows.iter().any(|r| matches!(
            r,
            BranchTreeRow::RemoteBranch { full_name, .. } if full_name == "origin/gitbutler/target"
        )));

        // Searching a tag reveals matching tag even when show_tags is false
        let tag_rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "v1.0",
                group_by_dir: true,
                show_tags: false,
                only_favorites: false,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );
        assert!(tag_rows.iter().any(|r| matches!(
            r,
            BranchTreeRow::Tag { full_name, .. } if full_name == "v1.0.0"
        )));
    }

    #[test]
    fn tree_only_favorites_filters_non_favorite_branches() {
        let (_dir, snap) = make_tree_repo();
        let mut favs = BTreeSet::new();
        favs.insert("refs/heads/main".to_owned());
        let collapsed = HashSet::new();

        let rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "",
                group_by_dir: false,
                show_tags: false,
                only_favorites: true,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );
        let local_names: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                BranchTreeRow::LocalBranch { full_name, .. } => Some(full_name.as_str()),
                _ => None,
            })
            .collect();
        // Keeps current branch (x-branch-1) + favorited branch (main)
        assert_eq!(local_names, vec!["x-branch-1", "main"]);
    }
}
