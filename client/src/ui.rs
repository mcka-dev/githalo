// Shortcut hints are literals so tooltips and accessible labels agree without
// allocating a second translated string on each frame.
#[cfg(target_os = "macos")]
macro_rules! primary_key {
    () => {
        "⌘"
    };
    (shift) => {
        "⇧⌘"
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! primary_key {
    () => {
        "Ctrl+"
    };
    (shift) => {
        "Ctrl+Shift+"
    };
}

macro_rules! primary_keystroke {
    ($key:literal) => {
        primary_keystroke!("", $key)
    };
    ($prefix:literal, $key:literal) => {
        if cfg!(target_os = "macos") {
            concat!($prefix, "cmd-", $key)
        } else {
            concat!($prefix, "ctrl-", $key)
        }
    };
}

mod admin;
mod app_menu;
mod avatars;
mod branches;
mod change_menu;
mod cherry_pick;
mod clean_dialog;
mod code_editor;
mod commands;
mod commit_dialog;
mod components;
mod cross_search;
mod daily;
mod detached;
mod edit_menu;
mod file_icons;
mod file_search;
mod file_viewer;
mod git_access;
#[cfg(windows)]
mod git_update;
mod graph;
mod history;
mod image_diff;
mod index_editor;
mod lfs;
#[cfg(target_os = "linux")]
mod linux_window;
mod list_keys;
mod local;
mod markdown_preview;
mod navigation;
mod nested;
mod operations;
mod overlay;
mod rebase;
mod repo_ops;
mod repo_tabs;
mod repository_note;
mod repository_settings;
mod scrollbar;
mod search_nav;
mod shelf;
mod sidebar;
#[cfg(windows)]
mod spelling;
mod stash;
mod submodule;
mod svg_fonts;
mod text_field;
mod toolbar;
mod updater_ui;
mod window_menu;
pub(crate) mod window_placement;
#[cfg(all(test, windows))]
mod windows_keys;
mod workflow;
mod worktrees;

pub(crate) use svg_fonts::SvgFonts;

use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use githalo::branch_ops::{PullStrategy, RemoteOperation, SyncOrder};
use githalo::code_style::{
    self, CodeLineHeight, CodeStyleSnapshot, DEFAULT_CODE_FONT_SIZE, DEFAULT_TAB_SIZE,
    MAX_CODE_FONT_SIZE, MIN_CODE_FONT_SIZE, normalize_code_font_size, normalize_tab_size,
};
use githalo::i18n::{
    self, AppPreferences, AutoFetchInterval, AutoFetchScope, BranchClickMode,
    CommitDetailsPosition, CommitTimeFormat, LanguagePreference, MarkdownViewMode,
    normalize_commit_details_bottom_height, normalize_ui_scale,
};
use githalo::project_files;
use githalo::theme::{self as app_theme, ThemeMode, ThemePreference};
use githalo::window_placement::{WindowKind, WindowPlacement};
use githalo::workspace::{
    Action, AutoFetchConfig, DailyAction, GroupId, Panel, StashAction, Workspace, WorktreeId,
    database_path,
};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, FontWeight,
    KeyBinding, ListAlignment, ListState, MouseButton, Pixels, Point, Role, ScrollStrategy,
    UniformListScrollHandle, Window, WindowAppearance, actions, div, prelude::*, px, rems, rgb,
};

use components::*;
use daily::DailyUi;
use history::{CommitDetailsSplitDrag, HistoryDetails};
use overlay::{Dialog, MenuKind, Overlay, PendingDirtyAction, dialog_heading};
use shelf::ShelfUi;
use stash::StashUi;
use text_field::TextField;
use toolbar::PickerKind;
use worktrees::WorktreesUi;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub(super) enum StashSubTab {
    #[default]
    Stash,
    Shelf,
}

actions!(
    desktop,
    [
        Dismiss,
        Confirm,
        PaletteUp,
        PaletteDown,
        FocusNext,
        FocusPrevious,
        OpenCommandPalette,
        OpenCommit,
        TriggerPull,
        TriggerPush,
        FocusSearch,
        ToggleBranches,
        RenameSelectedBranch,
        DeleteSelectedBranch,
        SaveFile,
        CompleteCommitPath,
        CommitNow,
        CommitAndPushNow,
        LogExpand,
        LogCollapse,
        LogSelectPrev,
        LogSelectNext,
        ListPageUp,
        ListPageDown,
        LogExtendPrev,
        LogExtendNext,
        LogSelectAll,
        ShowSelectedDiff,
        EditSelectedSource,
        ToggleMarkdownPreview,
        DiffCopy,
        DiffSelectAll,
        CopyDiagnosticsRows,
        SelectAllDiagnosticsRows,
        Quit
    ]
);

/// 独立状态栏悬停提示实体：鼠标滑过侧栏或工具按钮时仅局部重绘此提示条，不触发主窗口全量重绘。
struct HoveredHintBar {
    project_row: Option<(usize, PathBuf)>,
    hint: Option<String>,
    fallback: Option<String>,
}

impl HoveredHintBar {
    fn new() -> Self {
        Self {
            project_row: None,
            hint: None,
            fallback: None,
        }
    }

    fn set_hint(&mut self, hint: Option<String>, cx: &mut Context<Self>) {
        if self.hint != hint {
            self.hint = hint;
            cx.notify();
        }
    }

    // Ignore results can arrive after the pointer stopped moving. Refresh the
    // one hovered row without requiring a leave/re-enter or invalidating the tree.
    fn sync_project_hint(&mut self, workspace: &Workspace, cx: &mut Context<Self>) {
        let Some((index, path)) = &self.project_row else {
            return;
        };
        if workspace.panel != Panel::ProjectFiles
            || workspace
                .tree
                .get(*index)
                .is_none_or(|row| row.path != *path)
        {
            self.project_row = None;
            self.set_hint(None, cx);
            return;
        }
        let text = workspace
            .project_path_ignored(path)
            .then(|| tr!(EDITOR_GIT_IGNORED));
        if text != self.hint.as_deref() {
            self.set_hint(text.map(str::to_owned), cx);
        }
    }

    fn set_fallback(&mut self, fallback: Option<String>, cx: &mut Context<Self>) {
        if self.fallback != fallback {
            // The old row may have been unmounted without a mouse-leave event.
            self.project_row = None;
            self.hint = None;
            self.fallback = fallback;
            cx.notify();
        }
    }
}

impl Render for HoveredHintBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(hint) = &self.hint {
            div()
                .id("status-hovered-hint")
                .min_w_0()
                .flex_1()
                .text_color(rgb(theme().muted))
                .child(elide(hint.clone()))
                .into_any_element()
        } else if let Some(short) = &self.fallback {
            div()
                .id("status-path")
                .min_w_0()
                .flex_1()
                .child(elide(short.clone()))
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        }
    }
}

/// 串行后台偏好设置持久化通道：避免主线程磁盘阻塞，同时保证连续切换设置按序落盘。
fn enqueue_save_preferences(prefs: AppPreferences, completion: Option<PreferencesSaveCompletion>) {
    static TX: OnceLock<std::sync::mpsc::Sender<PreferencesSaveRequest>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<PreferencesSaveRequest>();
        let _ = std::thread::Builder::new()
            .name("githalo-prefs-writer".into())
            .spawn(move || {
                let path = AppPreferences::default_path();
                while let Ok((mut latest, completion)) = rx.recv() {
                    let mut completions: Vec<_> = completion.into_iter().collect();
                    // 合并同一时刻连续排队的设置写入，只落盘最新状态。
                    while let Ok((next, completion)) = rx.try_recv() {
                        latest = next;
                        completions.extend(completion);
                    }
                    let result = latest.save(&path);
                    for completion in completions {
                        let _ = completion.try_send(result.clone());
                    }
                }
            });
        tx
    });
    let _ = tx.send((prefs, completion));
}

type PreferencesSaveCompletion = async_channel::Sender<Result<(), String>>;
type PreferencesSaveRequest = (AppPreferences, Option<PreferencesSaveCompletion>);

pub fn bind_keys(cx: &mut App) {
    text_field::bind_keys(cx);
    code_editor::bind_keys(cx);
    edit_menu::bind_keys(cx);
    app_menu::bind_keys(cx);
    cx.bind_keys(main_bindings());
    cx.bind_keys(list_keys::bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
    app_menu::set_menus(cx, app_menu::AppMenuState::default());
    workflow::bind_keys(cx);
    window_menu::bind_keys(cx);
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
struct LogEdge {
    end: bool,
    extend: bool,
}

impl LogEdge {
    fn position(&self, count: usize) -> Option<usize> {
        count
            .checked_sub(1)
            .map(|last| if self.end { last } else { 0 })
    }
}

fn main_bindings() -> impl IntoIterator<Item = KeyBinding> {
    let paging = Some("CommitLog || (InspectorGraph && !MenuOpen) || MessageLog || DiffList");
    let graph = Some("CommitLog || (InspectorGraph && !MenuOpen) || MessageLog");
    [
        KeyBinding::new(
            "home",
            LogEdge {
                end: false,
                extend: false,
            },
            graph,
        ),
        KeyBinding::new(
            "end",
            LogEdge {
                end: true,
                extend: false,
            },
            graph,
        ),
        KeyBinding::new(
            "ctrl-shift-home",
            LogEdge {
                end: false,
                extend: true,
            },
            graph,
        ),
        KeyBinding::new(
            "ctrl-shift-end",
            LogEdge {
                end: true,
                extend: true,
            },
            graph,
        ),
        KeyBinding::new("pageup", ListPageUp, paging),
        KeyBinding::new("pagedown", ListPageDown, paging),
        KeyBinding::new("escape", Dismiss, Some("GitClient")),
        KeyBinding::new("enter", Confirm, Some("CrossHistory")),
        KeyBinding::new("up", PaletteUp, Some("CrossHistory")),
        KeyBinding::new("down", PaletteDown, Some("CrossHistory")),
        KeyBinding::new("enter", Confirm, Some("GroupNameDialog")),
        KeyBinding::new(primary_keystroke!("enter"), Confirm, Some("RepositoryNote")),
        KeyBinding::new("enter", Confirm, Some("StashForm")),
        KeyBinding::new("enter", Confirm, Some("InvestigateDialog > TextField")),
        KeyBinding::new(
            "enter",
            Confirm,
            Some("ToolbarPicker > TextField || ToolbarPickerList"),
        ),
        KeyBinding::new("up", PaletteUp, Some("ToolbarPicker > TextField")),
        KeyBinding::new("down", PaletteDown, Some("ToolbarPicker > TextField")),
        KeyBinding::new("enter", Confirm, Some("ProjectSearch > TextField")),
        KeyBinding::new("up", PaletteUp, Some("ProjectSearch > TextField")),
        KeyBinding::new("down", PaletteDown, Some("ProjectSearch > TextField")),
        KeyBinding::new("enter", Confirm, Some("RepositorySearch > TextField")),
        KeyBinding::new("up", PaletteUp, Some("RepositorySearch > TextField")),
        KeyBinding::new("down", PaletteDown, Some("RepositorySearch > TextField")),
        KeyBinding::new("tab", FocusNext, Some("GitClient")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("GitClient")),
        KeyBinding::new(
            primary_keystroke!("shift-p"),
            OpenCommandPalette,
            Some("GitClient"),
        ),
        KeyBinding::new(
            commands::Command::Commit.shortcut(true).0,
            OpenCommit,
            Some("GitClient"),
        ),
        KeyBinding::new(
            commands::Command::Push.shortcut(false).0,
            TriggerPush,
            Some("GitClient"),
        ),
        KeyBinding::new(primary_keystroke!("b"), ToggleBranches, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("s"), SaveFile, Some("GitClient")),
        KeyBinding::new(
            "ctrl-space",
            CompleteCommitPath,
            Some("CommitMessageInput > TextField"),
        ),
        KeyBinding::new(
            primary_keystroke!("enter"),
            CommitNow,
            Some("CommitMessageInput"),
        ),
        KeyBinding::new(
            primary_keystroke!("shift-enter"),
            CommitAndPushNow,
            Some("CommitMessageInput"),
        ),
        KeyBinding::new("f2", RenameSelectedBranch, Some("BranchesTree")),
        KeyBinding::new("backspace", DeleteSelectedBranch, Some("BranchesTree")),
        KeyBinding::new("delete", DeleteSelectedBranch, Some("BranchesTree")),
        KeyBinding::new("right", LogExpand, Some("CommitLog")),
        KeyBinding::new("left", LogCollapse, Some("CommitLog")),
        KeyBinding::new("up", LogSelectPrev, Some("CommitLog")),
        KeyBinding::new("down", LogSelectNext, Some("CommitLog")),
        KeyBinding::new("shift-up", LogExtendPrev, Some("CommitLog")),
        KeyBinding::new("shift-down", LogExtendNext, Some("CommitLog")),
        KeyBinding::new(primary_keystroke!("a"), LogSelectAll, Some("CommitLog")),
        KeyBinding::new(
            primary_keystroke!("down"),
            EditSelectedSource,
            Some("GitClient"),
        ),
        KeyBinding::new(
            primary_keystroke!("shift-v"),
            ToggleMarkdownPreview,
            Some("GitClient"),
        ),
        KeyBinding::new(primary_keystroke!("c"), DiffCopy, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("a"), DiffSelectAll, Some("GitClient")),
        KeyBinding::new(
            primary_keystroke!("c"),
            CopyDiagnosticsRows,
            Some("DiagnosticsTable"),
        ),
        KeyBinding::new("ctrl-insert", CopyDiagnosticsRows, Some("DiagnosticsTable")),
        KeyBinding::new(
            primary_keystroke!("a"),
            SelectAllDiagnosticsRows,
            Some("DiagnosticsTable"),
        ),
        KeyBinding::new(primary_keystroke!("q"), Quit, None),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FullscreenDiffSource {
    Commit,
    Working,
    Stash,
    Shelf,
    CustomTab(u64),
}

pub struct DesktopView {
    #[cfg(target_os = "linux")]
    linux_window: linux_window::WindowFrame,
    workspace: Workspace,
    focus: FocusHandle,
    overlay_focus: FocusHandle,
    log_focus: FocusHandle,
    board_focus: FocusHandle,
    search: Entity<TextField>,
    files_search: Entity<TextField>,
    other_history: history::InactiveHistory,
    repo_filter: Entity<TextField>,
    working_filter: Entity<TextField>,
    shortcut_filter: Entity<TextField>,
    repo_filter_mode: sidebar::RepoFilterMode,
    nested_visible_limits: BTreeMap<WorktreeId, usize>,
    nested_limits_version: u64,
    sidebar_group_order: Vec<i64>,
    prioritize_changed_children: bool,
    group_repo_order: BTreeMap<i64, Vec<i64>>,
    nested_repo_order: BTreeMap<i64, Vec<i64>>,
    nested_order_holds: i18n::NestedOrderHolds,
    repo_order_version: u64,
    sidebar_board_cache: sidebar::SidebarBoardCache,
    sidebar_list_state: ListState,
    recent_repos: Vec<i64>,
    repo_tabs: repo_tabs::RepoTabs,
    cross: cross_search::CrossSearch,
    adopt_nested_scroll: UniformListScrollHandle,
    overlay: Option<Overlay>,
    lfs_status: Option<lfs::Status>,
    main_window: Option<gpui::AnyWindowHandle>,
    installed_menu: std::cell::Cell<Option<app_menu::AppMenuState>>,
    #[cfg(windows)]
    menu_titles: std::cell::RefCell<Vec<gpui::SharedString>>,
    #[cfg(windows)]
    menu_button_bounds: window_menu::MenuBounds,
    popup_menu: Option<gpui::WindowHandle<overlay::PopupMenuWindow>>,
    popup_menu_visible: bool,
    popup_menu_anchor: Point<Pixels>,
    #[cfg(all(test, windows))]
    test_menu_scroll: gpui::ScrollHandle,
    popup_menu_seq: u64,
    #[cfg(target_os = "macos")]
    popup_ns_window: Option<usize>,
    previous_focus: Option<FocusHandle>,
    notice: Option<String>,
    git_diagnostics: std::collections::VecDeque<githalo::git::diagnostics::Diagnostic>,
    path_prompt_open: bool,
    sidebar_visible: bool,
    window_placements: BTreeMap<WindowKind, WindowPlacement>,
    window_placement_save: Option<gpui::Task<()>>,
    task_workspace_active: bool,
    start_working_tree: bool,
    workflow_keys: bool,
    spelling: std::sync::Arc<githalo::i18n::SpellSettings>,
    #[cfg(windows)]
    spell_languages: Option<[spelling::Availability; 2]>,
    show_workflow_toolbar: bool,
    working_files_height: Pixels,
    working_name_per_mille: u16,
    working_state_width: Option<u16>,
    working_column_drag: Option<daily::ColumnDrag>,
    working_files_drag: Option<(Pixels, Pixels)>,
    working_journal_height: Option<Pixels>,
    working_journal_collapsed: bool,
    working_journal_drag: Option<(Pixels, Pixels, std::ops::RangeInclusive<Pixels>)>,
    working_focus: FocusHandle,
    history_file_focus: FocusHandle,
    commit_message_focus: FocusHandle,
    file_positions: std::cell::RefCell<commands::FilePositions>,
    index_windows: Vec<gpui::WeakEntity<index_editor::IndexWindow>>,
    compare_windows: Vec<gpui::WeakEntity<detached::Inspector>>,
    compact_history_details: bool,
    remote_details_expanded: bool,
    sidebar_width: Option<Pixels>,
    sidebar_drag: Option<(Pixels, Pixels)>,
    files_sidebar_width: Option<Pixels>,
    files_sidebar_drag: Option<(Pixels, Pixels)>,
    preferred_group: Option<Option<GroupId>>,
    log_scroll: UniformListScrollHandle,
    change_scroll: UniformListScrollHandle,
    commit_refs_scroll: UniformListScrollHandle,
    diff_scroll: UniformListScrollHandle,
    project_scroll: UniformListScrollHandle,
    file_search_ui: file_search::SearchUi,
    file_options: githalo::project_files::search::FileOptions,
    history_details: HistoryDetails,
    images: image_diff::Images,
    custom_tabs: change_menu::CustomTabsUi,
    branches_ui: branches::BranchesPanelUi,
    file_viewer_ui: file_viewer::FileViewerUi,
    daily_ui: DailyUi,
    stash_ui: StashUi,
    shelf_ui: ShelfUi,
    worktrees_ui: WorktreesUi,
    pub(super) stash_sub_tab: StashSubTab,
    pub(super) compare_base: Option<(WorktreeId, String)>,
    settings_section: admin::SettingsSection,
    settings_scroll: gpui::ScrollHandle,
    diagnostics_ui: admin::DiagnosticsUi,
    pub(super) language_pref: LanguagePreference,
    pub(super) theme_pref: ThemePreference,
    pub(super) ui_scale: u16,
    pub(super) code_font_size: u16,
    pub(super) code_line_height: CodeLineHeight,
    pub(super) code_font_family: String,
    pub(super) code_tab_size: u8,
    pub(super) diff_ignore_whitespace: bool,
    pub(super) diff_show_whitespace: bool,
    pub(super) editor_soft_wrap: bool,
    pub(super) editor_show_line_numbers: bool,
    pub(super) editor_show_git_markers: bool,
    pub(super) editor_show_inline_blame: bool,
    pub(super) monospace_fonts_cache: Option<Vec<String>>,
    pub(super) default_pull_strategy: PullStrategy,
    pub(super) sync_order: SyncOrder,
    commit_time_format: CommitTimeFormat,
    relative_time_ticker: Option<gpui::Task<()>>,
    pub(super) show_commit_details: bool,
    pub(super) use_gravatar: bool,
    pub(super) commit_details_position: CommitDetailsPosition,
    pub(super) commit_details_bottom_height: Pixels,
    pub(super) commit_details_bottom_drag: Option<(Pixels, Pixels)>,
    commit_details_right_split: Option<u16>,
    commit_details_right_drag: Option<CommitDetailsSplitDrag>,
    pub(super) diff_side_by_side: bool,
    log_window_diff_side_by_side: Option<bool>,
    compare_window_diff_side_by_side: Option<bool>,
    pub(super) show_branches_panel: bool,
    pub(super) show_branches_drawer: bool,
    pub(super) branches_drawer_height: Pixels,
    pub(super) branches_drawer_drag: Option<(Pixels, Pixels)>,
    pub(super) branches_group_by_dir: bool,
    pub(super) branches_show_tags: bool,
    pub(super) branches_show_stashes: bool,
    pub(super) branches_only_favorites: bool,
    pub(super) branches_click_mode: BranchClickMode,
    pub(super) favorite_branches: BTreeSet<String>,
    default_favorites: BTreeSet<String>,
    repo_favorites: BTreeMap<(i64, u64), BTreeSet<String>>,
    pub(super) commit_group_by_dir: bool,
    pub(super) commit_staging_view: bool,
    pub(super) commit_review_before: bool,
    pub(super) commit_sign_off: bool,
    pub(super) commit_no_verify: bool,
    pub(super) allow_published_amend: bool,
    pub(super) commit_show_conventional: bool,
    pub(super) markdown_view_mode: MarkdownViewMode,
    pub(super) markdown_show_toc: bool,
    pub(super) markdown_scroll_sync: bool,
    pub(super) commit_diff_expanded: bool,
    pub(super) commit_diff_block_idx: usize,
    pub(super) fullscreen_diff: Option<FullscreenDiffSource>,
    pub(super) fullscreen_restore_full_context: Option<bool>,
    pub(super) fullscreen_pending_line: Option<usize>,
    active_diff_patch: Option<Weak<history::ParsedPatch>>,
    pub(super) commit_refs_expanded: bool,
    pub(super) multi_commit_details_expanded: bool,
    pub(super) multi_commit_details_height: Pixels,
    pub(super) multi_commit_details_drag: Option<(Pixels, Pixels)>,
    pub(super) pending_push_commit: Option<WorktreeTarget>,
    pub(super) graph_worktree: bool,
    pub(super) pending_pull_after_switch: Option<(WorktreeTarget, OsString)>,
    hovered_hint_bar: Entity<HoveredHintBar>,
    allow_window_close: bool,
    pub(super) pending_open_new_branch: bool,
    pub(super) pending_open_stash_save: bool,
    pub(super) auto_check_updates: bool,
    pub(super) auto_fetch_interval: AutoFetchInterval,
    pub(super) auto_fetch_scope: AutoFetchScope,
    window_active: bool,
    auto_fetch_generation: u64,
    pub(super) git_path: String,
    pub(super) repo_git_paths: BTreeMap<String, String>,
    pub(super) proxy_mode: githalo::proxy::GlobalProxyMode,
    pub(super) proxy_url: String,
    pub(super) proxy_no_proxy: String,
    pub(super) proxy_apply_to_updates: bool,
    pub(super) repo_proxies: BTreeMap<String, githalo::proxy::RepoProxyRule>,
    repo_proxy_roots: Vec<String>,
    repo_proxy_scroll: UniformListScrollHandle,
    pub(super) default_clone_dir: String,
    git_settings_generation: u64,
    git_access: git_access::GitAccess,
    #[cfg(windows)]
    pending_repo_opens: git_access::PendingRepoOpens,
    proxy_settings_generation: u64,
    proxy_settings_applying: bool,
    pub(super) git_probe_seq: u64,
    pub(super) git_probing: bool,
    pub(super) git_probe_cache: Option<Result<githalo::git_env::GitProbeResult, String>>,
    pub(super) proxy_inspect_seq: u64,
    pub(super) last_update_check_epoch: u64,
    pub(super) skipped_update_version: String,
    app_update: updater_ui::AppUpdateState,
    #[cfg(windows)]
    git_update: git_update::GitUpdate,
    auto_update_generation: u64,
    last_activation_reload: Option<Instant>,
    suppress_activation_reload_until: Option<Instant>,
    last_handled_conflict_seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowCloseAction {
    ExitFullscreenDiff,
    ConfirmUnsaved,
    QuitApp,
    CloseWindow,
}

fn window_close_action(
    approved: bool,
    fullscreen_diff: bool,
    has_dirty_editors: impl FnOnce() -> bool,
) -> WindowCloseAction {
    if !approved && fullscreen_diff {
        WindowCloseAction::ExitFullscreenDiff
    } else if !approved && has_dirty_editors() {
        WindowCloseAction::ConfirmUnsaved
    } else if cfg!(target_os = "macos") {
        // Closing the last GPUI window first can invalidate AppKit's Touch Bar
        // observations. Quit while the main view is still attached (#23).
        WindowCloseAction::QuitApp
    } else {
        WindowCloseAction::CloseWindow
    }
}

fn should_reload_on_window_activation(
    now: Instant,
    last_reload: Option<Instant>,
    suppress_until: Option<Instant>,
    path_prompt_open: bool,
    popup_menu_visible: bool,
) -> bool {
    if path_prompt_open || popup_menu_visible {
        return false;
    }
    if suppress_until.is_some_and(|until| now < until) {
        return false;
    }
    last_reload.is_none_or(|prev| now.duration_since(prev) >= Duration::from_secs(3))
}

fn theme_mode_from_appearance(appearance: WindowAppearance) -> ThemeMode {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
    }
}

impl DesktopView {
    pub fn new(
        window: &mut Window,
        prefs: AppPreferences,
        startup_proxy: Option<githalo::proxy::ProxySettingsUpdate<'static>>,
        cx: &mut Context<Self>,
    ) -> Self {
        avatars::set_enabled(prefs.use_gravatar, cx);
        let startup_proxy = startup_proxy.map(|update| {
            (
                update,
                githalo::proxy::ProxySettings::from_preferences(&prefs),
            )
        });
        let appearance_mode = theme_mode_from_appearance(window.appearance());
        app_theme::set_cached_system_theme(appearance_mode);
        let resolved_theme = match prefs.theme {
            ThemePreference::System => std::env::var("GITHALO_THEME")
                .ok()
                .and_then(|raw| app_theme::parse_theme_hint(&raw))
                .unwrap_or(appearance_mode),
            ThemePreference::Dark => ThemeMode::Dark,
            ThemePreference::Light => ThemeMode::Light,
        };
        app_theme::set_theme(resolved_theme);
        let ui_scale = normalize_ui_scale(prefs.ui_scale);
        window.set_rem_size(px(16. * (ui_scale as f32 / 100.)));
        code_style::apply_code_style(&prefs.code_style_snapshot());
        let (mut workspace, updates) = Workspace::new(database_path());
        let initial = prefs
            .recent_repos
            .iter()
            .filter(|id| prefs.open_tabs.contains(id))
            .chain(prefs.open_tabs.iter())
            .copied()
            .filter_map(WorktreeId::new)
            .collect();
        workspace.prefer_initial_tabs(initial);
        if prefs.start_working_tree {
            workspace.panel = Panel::Commit;
        }
        workspace.show_changes_to_parents = prefs.show_changes_to_parents;
        workspace.diff_ignore_whitespace = prefs.diff_ignore_whitespace;
        workspace.daily.diff_ignore_whitespace = prefs.diff_ignore_whitespace;
        workspace.stashes.diff_ignore_whitespace = prefs.diff_ignore_whitespace;
        workspace.dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: prefs.auto_fetch_interval,
            scope: prefs.auto_fetch_scope,
        }));
        let search =
            cx.new(|cx| TextField::search(msg::WINDOW_SEARCH_COMMITS_OR_HASHES_ACTION, cx));
        let files_search =
            cx.new(|cx| TextField::search(msg::WINDOW_SEARCH_COMMITS_OR_HASHES_ACTION, cx));
        cx.subscribe(&files_search, |view, _, _: &text_field::Changed, cx| {
            view.workspace.cancel_history_page();
            view.log_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            cx.notify();
        })
        .detach();
        cx.subscribe(&search, |view, _, _: &text_field::Changed, cx| {
            view.workspace.cancel_history_page();
            if view.log_worktree_selected() && !view.log_has_worktree(cx) {
                view.show_working_patch(false, cx);
            }
            view.log_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            cx.notify();
        })
        .detach();
        let shortcut_filter = cx.new(|cx| TextField::search(msg::SHORTCUTS_FILTER, cx));
        cx.subscribe(&shortcut_filter, |_, _, _: &text_field::Changed, cx| {
            cx.notify()
        })
        .detach();
        let working_filter = cx.new(|cx| TextField::search(msg::EDITOR_FILTER_FILES_ACTION, cx));
        cx.subscribe(
            &working_filter,
            |view, field, _: &text_field::Changed, cx| {
                let query = field
                    .read(cx)
                    .text()
                    .trim()
                    .replace('\\', "/")
                    .to_lowercase();
                view.filter_working_files(query, cx);
            },
        )
        .detach();
        let repo_filter =
            cx.new(|cx| TextField::search(msg::WINDOW_FILTER_REPOSITORIES_ACTION, cx));
        cx.subscribe(&repo_filter, |view, _, _: &text_field::Changed, cx| {
            view.set_hovered_hint(None, cx);
            cx.notify();
        })
        .detach();
        let diagnostics = githalo::git::diagnostics::subscribe();
        cx.spawn(async move |view, cx| {
            while let Ok(message) = diagnostics.recv().await {
                if view
                    .update(cx, |view, cx| {
                        if !view.git_diagnostics.contains(&message) {
                            view.git_diagnostics.push_front(message);
                            view.git_diagnostics.truncate(16);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            while let Ok(first) = updates.recv().await {
                if view
                    .update(cx, |view, cx| {
                        let catalog = view.workspace.catalog_version;
                        let mut order_changed = false;
                        let branches_pending = view.workspace.daily.branches_loading;
                        let mut decorations_only = first.is_decoration();
                        let mut visible = view.apply_sidebar_update(first, &mut order_changed);
                        // Drain already-queued updates in one batch so bursty background status
                        // completions coalesce into a single UI sync + repaint frame.
                        let mut drained = 1usize;
                        while drained < 128 {
                            match updates.try_recv() {
                                Ok(next) => {
                                    decorations_only &= next.is_decoration();
                                    visible |= view.apply_sidebar_update(next, &mut order_changed);
                                    drained += 1;
                                }
                                Err(_) => break,
                            }
                        }
                        if !visible {
                            return;
                        }
                        if decorations_only {
                            cx.notify();
                            return;
                        }
                        if branches_pending
                            && !view.workspace.daily.branches_loading
                            && view.popup_menu_visible
                            && let Some(handle) = view.popup_menu
                        {
                            let _ = handle.update(cx, |_, _, cx| cx.notify());
                        }
                        if catalog != view.workspace.catalog_version {
                            order_changed |= view.prune_nested_order_holds();
                        }
                        if order_changed {
                            view.save_preferences();
                        }
                        view.sync_catalog_tabs();
                        view.restore_tab_file();
                        view.sync_history_view(cx);
                        view.sync_branches_panel(None, cx);
                        view.ensure_branches_loaded_if_visible(cx);
                        view.sync_file_viewer(None, cx);
                        view.preview_first_task_file();
                        view.sync_daily_view(cx);
                        view.sync_stash_view(cx);
                        view.sync_shelf_view(cx);
                        view.sync_worktrees_view(cx);
                        view.sync_conflict_attention(cx);
                        view.sync_rebase_dialog(cx);
                        view.sync_worktree_sync_dialog(cx);
                        view.sync_cloned_proxy_override(cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.observe_window_activation(window, |view, window, cx| {
            let active = window.is_window_active();
            view.window_active = active;
            if active {
                let now = Instant::now();
                let should_reload = should_reload_on_window_activation(
                    now,
                    view.last_activation_reload,
                    view.suppress_activation_reload_until,
                    view.path_prompt_open,
                    view.popup_menu_visible,
                );
                if should_reload {
                    view.last_activation_reload = Some(now);
                    if !view.git_probing {
                        view.refresh_global_git_probe(cx);
                    }
                    view.dispatch(Action::RefreshActive, cx);
                    if view.auto_fetch_interval != AutoFetchInterval::Off {
                        view.dispatch(
                            Action::AutoFetchTick {
                                reset_stale_backoff: true,
                            },
                            cx,
                        );
                    }
                    view.maybe_auto_check_updates(cx);
                }
            }
        })
        .detach();
        let close_view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(view) = close_view.upgrade() else {
                return true;
            };
            view.update(cx, |view, cx| view.should_close_window(window, cx))
        });
        window_placement::observe(WindowKind::Main, cx.weak_entity(), window, cx);
        cx.on_app_quit(|view, _| {
            let (saved, completion) = async_channel::bounded(1);
            view.save_preferences_with_completion(Some(saved));
            async move {
                let _ = completion.recv().await;
            }
        })
        .detach();
        cx.observe_window_appearance(window, |view, window, cx| {
            let mode = theme_mode_from_appearance(window.appearance());
            app_theme::set_cached_system_theme(mode);
            if view.theme_pref == ThemePreference::System {
                view.apply_effective_theme(mode, cx);
            }
        })
        .detach();

        let hovered_hint_bar = cx.new(|_| HoveredHintBar::new());
        let mut branches_ui = branches::BranchesPanelUi::new(cx);
        branches_ui.width = Some(px(prefs.branch_pane_width as f32));
        let mut daily_ui = DailyUi::default();
        daily_ui.draft_height = px(f32::from(prefs.commit_draft_height));
        let repo_tabs = repo_tabs::RepoTabs::new(&prefs, cx);
        let mut file_viewer_ui = file_viewer::FileViewerUi::new(window, cx);
        file_viewer_ui.saved_filters = prefs.file_filters.clone();
        file_viewer_ui.markdown_editor_width = prefs
            .markdown_editor_width
            .map(|width| px(f32::from(width)));
        let worktrees_ui = worktrees::WorktreesUi::new(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // A responsive control (such as the history time toggle) can disappear
        // while focused. Keep shortcuts routed through its nearest visible parent.
        cx.on_focus_lost(window, |_, window, cx| {
            if let Some(target) = window.focus_lost_restore_target(cx) {
                target.focus(window, cx);
            }
        })
        .detach();
        let mut view = Self {
            #[cfg(target_os = "linux")]
            linux_window: linux_window::WindowFrame::default(),
            workspace,
            focus,
            overlay_focus: cx.focus_handle(),
            log_focus: cx.focus_handle().tab_stop(true),
            board_focus: cx.focus_handle().tab_stop(true),
            search,
            files_search,
            other_history: Default::default(),
            repo_filter,
            working_filter,
            shortcut_filter,
            repo_filter_mode: sidebar::RepoFilterMode::All,
            nested_visible_limits: BTreeMap::new(),
            nested_limits_version: 0,
            sidebar_group_order: prefs.sidebar_group_order,
            prioritize_changed_children: prefs.prioritize_changed_children,
            group_repo_order: prefs.group_repo_order.clone(),
            nested_repo_order: prefs.nested_repo_order,
            nested_order_holds: prefs.nested_order_holds,
            repo_order_version: 0,
            sidebar_board_cache: sidebar::SidebarBoardCache::default(),
            sidebar_list_state: ListState::new(0, ListAlignment::Top, px(240.)),
            recent_repos: prefs.recent_repos,
            repo_tabs,
            cross: cross_search::CrossSearch::new(cx),
            adopt_nested_scroll: UniformListScrollHandle::new(),
            overlay: None,
            lfs_status: None,
            main_window: Some(window.window_handle()),
            installed_menu: Default::default(),
            #[cfg(windows)]
            menu_titles: Default::default(),
            #[cfg(windows)]
            menu_button_bounds: Default::default(),
            popup_menu: None,
            popup_menu_visible: false,
            popup_menu_anchor: Point::default(),
            #[cfg(all(test, windows))]
            test_menu_scroll: gpui::ScrollHandle::new(),
            popup_menu_seq: 0,
            #[cfg(target_os = "macos")]
            popup_ns_window: None,
            previous_focus: None,
            notice: None,
            git_diagnostics: Default::default(),
            path_prompt_open: false,
            sidebar_visible: prefs.repo_sidebar_visible,
            window_placements: prefs.window_placements,
            window_placement_save: None,
            task_workspace_active: prefs.start_working_tree,
            start_working_tree: prefs.start_working_tree,
            workflow_keys: prefs.workflow_keys,
            spelling: std::sync::Arc::new(prefs.spelling),
            #[cfg(windows)]
            spell_languages: None,
            show_workflow_toolbar: prefs.show_workflow_toolbar,
            working_files_height: px(f32::from(prefs.working_files_height)),
            working_name_per_mille: prefs.working_name_per_mille,
            working_state_width: prefs.working_state_width,
            working_column_drag: None,
            working_files_drag: None,
            working_journal_height: prefs
                .working_journal_height
                .map(|height| px(f32::from(height))),
            working_journal_drag: None,
            working_journal_collapsed: prefs.working_journal_collapsed,
            working_focus: cx.focus_handle().tab_stop(true),
            history_file_focus: cx.focus_handle().tab_stop(true),
            commit_message_focus: cx.focus_handle(),
            file_positions: Default::default(),
            index_windows: Vec::new(),
            compare_windows: Vec::new(),
            compact_history_details: false,
            remote_details_expanded: false,
            sidebar_width: prefs.repo_sidebar_width.map(|width| px(f32::from(width))),
            sidebar_drag: None,
            files_sidebar_width: prefs.files_sidebar_width.map(|width| px(f32::from(width))),
            files_sidebar_drag: None,
            preferred_group: None,
            log_scroll: UniformListScrollHandle::new(),
            change_scroll: UniformListScrollHandle::new(),
            commit_refs_scroll: UniformListScrollHandle::new(),
            diff_scroll: UniformListScrollHandle::new(),
            project_scroll: UniformListScrollHandle::new(),
            file_search_ui: Default::default(),
            file_options: Default::default(),
            history_details: HistoryDetails::new(prefs.commit_diff_preview_split),
            images: Default::default(),
            custom_tabs: change_menu::CustomTabsUi::default(),
            branches_ui,
            file_viewer_ui,
            daily_ui,
            stash_ui: StashUi::default(),
            shelf_ui: ShelfUi::default(),
            worktrees_ui,
            stash_sub_tab: StashSubTab::Stash,
            compare_base: None,
            settings_section: admin::SettingsSection::Appearance,
            settings_scroll: gpui::ScrollHandle::new(),
            diagnostics_ui: admin::DiagnosticsUi::new(cx),
            language_pref: prefs.language,
            theme_pref: prefs.theme,
            ui_scale,
            code_font_size: normalize_code_font_size(prefs.code_font_size),
            code_line_height: prefs.code_line_height,
            code_font_family: prefs.code_font_family,
            code_tab_size: normalize_tab_size(prefs.code_tab_size),
            diff_ignore_whitespace: prefs.diff_ignore_whitespace,
            diff_show_whitespace: prefs.diff_show_whitespace,
            editor_soft_wrap: prefs.editor_soft_wrap,
            editor_show_line_numbers: prefs.editor_show_line_numbers,
            editor_show_git_markers: prefs.editor_show_git_markers,
            editor_show_inline_blame: prefs.editor_show_inline_blame,
            monospace_fonts_cache: None,
            default_pull_strategy: prefs.pull_strategy,
            sync_order: prefs.sync_order,
            commit_time_format: prefs.commit_time_format,
            relative_time_ticker: None,
            show_commit_details: prefs.show_commit_details,
            use_gravatar: prefs.use_gravatar,
            commit_details_position: prefs.commit_details_position,
            commit_details_bottom_height: px(f32::from(normalize_commit_details_bottom_height(
                prefs.commit_details_bottom_height,
            ))),
            commit_details_bottom_drag: None,
            commit_details_right_split: prefs.commit_details_right_split,
            commit_details_right_drag: None,
            diff_side_by_side: prefs.diff_side_by_side,
            log_window_diff_side_by_side: prefs.log_window_diff_side_by_side,
            compare_window_diff_side_by_side: prefs.compare_window_diff_side_by_side,
            show_branches_panel: prefs.show_branches_panel,
            show_branches_drawer: prefs.show_branches_drawer,
            branches_drawer_height: px(prefs.branch_pane_height as f32),
            branches_drawer_drag: None,
            branches_group_by_dir: prefs.branches_group_by_dir,
            branches_show_tags: prefs.branches_show_tags,
            branches_show_stashes: prefs.branches_show_stashes,
            branches_only_favorites: prefs.branches_only_favorites,
            branches_click_mode: prefs.branches_click_mode,
            default_favorites: prefs.favorite_branches.clone(),
            repo_favorites: prefs.repo_favorites,
            favorite_branches: prefs.favorite_branches,
            commit_group_by_dir: prefs.commit_group_by_dir,
            commit_staging_view: prefs.commit_staging_view,
            commit_review_before: prefs.commit_review_before,
            commit_sign_off: prefs.commit_sign_off,
            commit_no_verify: prefs.commit_no_verify,
            allow_published_amend: prefs.allow_published_amend,
            commit_show_conventional: prefs.commit_show_conventional,
            markdown_view_mode: prefs.markdown_view_mode,
            markdown_show_toc: prefs.markdown_show_toc,
            markdown_scroll_sync: prefs.markdown_scroll_sync,
            commit_diff_expanded: false,
            commit_diff_block_idx: 0,
            fullscreen_diff: None,
            fullscreen_restore_full_context: None,
            fullscreen_pending_line: None,
            active_diff_patch: None,
            commit_refs_expanded: prefs.commit_refs_expanded,
            multi_commit_details_expanded: prefs.multi_commit_details_expanded,
            multi_commit_details_height: px(f32::from(prefs.multi_commit_details_height)),
            multi_commit_details_drag: None,
            pending_push_commit: None,
            graph_worktree: false,
            pending_pull_after_switch: None,
            hovered_hint_bar,
            allow_window_close: false,
            pending_open_new_branch: false,
            pending_open_stash_save: false,
            auto_check_updates: prefs.auto_check_updates,
            auto_fetch_interval: prefs.auto_fetch_interval,
            auto_fetch_scope: prefs.auto_fetch_scope,
            window_active: window.is_window_active(),
            auto_fetch_generation: 0,
            git_path: prefs.git_path,
            repo_git_paths: prefs.repo_git_paths,
            proxy_mode: prefs.proxy_mode,
            proxy_url: prefs.proxy_url,
            proxy_no_proxy: prefs.proxy_no_proxy,
            proxy_apply_to_updates: prefs.proxy_apply_to_updates,
            repo_proxy_roots: prefs.repo_proxies.keys().cloned().collect(),
            repo_proxy_scroll: UniformListScrollHandle::new(),
            repo_proxies: prefs.repo_proxies,
            default_clone_dir: prefs.default_clone_dir,
            git_settings_generation: 0,
            git_access: git_access::GitAccess::default(),
            #[cfg(windows)]
            pending_repo_opens: git_access::PendingRepoOpens::default(),
            proxy_settings_generation: 0,
            proxy_settings_applying: false,
            git_probe_seq: 0,
            git_probing: false,
            git_probe_cache: None,
            proxy_inspect_seq: 0,
            last_update_check_epoch: prefs.last_update_check_epoch,
            skipped_update_version: prefs.skipped_update_version,
            app_update: updater_ui::AppUpdateState::Idle,
            #[cfg(windows)]
            git_update: git_update::GitUpdate::default(),
            auto_update_generation: 0,
            last_activation_reload: Some(Instant::now()),
            suppress_activation_reload_until: None,
            last_handled_conflict_seq: 0,
        };
        if let Some((update, settings)) = startup_proxy {
            view.apply_proxy_settings_in_background(update, settings, None, cx);
        }
        view.refresh_app_menus(cx);
        view.refresh_global_git_probe(cx);
        view.restart_auto_update_loop(true, cx);
        view.restart_auto_fetch_loop(cx);
        view.sync_relative_time_ticker(cx);
        let motion = cx.background_spawn(async { githalo::platform::reduced_motion() });
        cx.spawn(async move |weak, cx| {
            let reduced = motion.await;
            let _ = weak.update(cx, |view, cx| {
                view.repo_tabs.system_reduce_motion = reduced;
                cx.notify()
            });
        })
        .detach();
        view
    }

    pub(super) fn suppress_activation_reload(&mut self, duration: Duration) {
        let until = Instant::now() + duration;
        self.suppress_activation_reload_until = Some(
            self.suppress_activation_reload_until
                .map_or(until, |prev| prev.max(until)),
        );
    }

    pub(super) fn set_hovered_hint(&mut self, hint: Option<String>, cx: &mut Context<Self>) {
        self.hovered_hint_bar.update(cx, |bar, cx| {
            // A mouse-leave from the previous control can arrive just after
            // mouse-enter on a file whose Git decoration is still pending.
            if hint.is_some() || bar.project_row.is_none() {
                bar.project_row = None;
                bar.set_hint(hint, cx);
            }
        });
    }

    fn hover_project_row(&self, index: usize, hovered: bool, cx: &mut Context<Self>) {
        self.hovered_hint_bar.update(cx, |bar, cx| {
            if hovered {
                bar.project_row = self
                    .workspace
                    .tree
                    .get(index)
                    .map(|row| (index, row.path.clone()));
                bar.sync_project_hint(&self.workspace, cx);
            } else if bar.project_row.as_ref().is_some_and(|(i, _)| *i == index) {
                bar.project_row = None;
                bar.set_hint(None, cx);
            }
        });
    }

    pub(super) fn ensure_branches_loaded_if_visible(&mut self, cx: &mut Context<Self>) {
        let visible =
            self.branch_column_visible() || (self.board_visible() && self.show_branches_drawer);
        if visible
            && self.active_worktree().is_some()
            && self.active_branch_snapshot().is_none()
            && !self.workspace.daily.branches_loading
        {
            self.workspace
                .dispatch(Action::Daily(DailyAction::LoadBranches));
            cx.notify();
        }
    }

    pub(super) fn save_preferences(&self) {
        self.save_preferences_with_completion(None);
    }

    fn record_window_placement(
        &mut self,
        kind: WindowKind,
        placement: WindowPlacement,
        cx: &mut Context<Self>,
    ) {
        if self.window_placements.insert(kind, placement) == Some(placement)
            || self.window_placement_save.is_some()
        {
            return;
        }
        self.window_placement_save = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = view.update(cx, |view, _| {
                view.window_placement_save = None;
                view.save_preferences();
            });
        }));
    }

    fn save_preferences_with_completion(&self, completion: Option<PreferencesSaveCompletion>) {
        let prefs = AppPreferences {
            language: self.language_pref,
            theme: self.theme_pref,
            ui_scale: self.ui_scale,
            code_font_size: normalize_code_font_size(self.code_font_size),
            code_line_height: self.code_line_height,
            code_font_family: self.code_font_family.clone(),
            code_tab_size: normalize_tab_size(self.code_tab_size),
            diff_ignore_whitespace: self.diff_ignore_whitespace,
            diff_show_whitespace: self.diff_show_whitespace,
            editor_soft_wrap: self.editor_soft_wrap,
            editor_show_line_numbers: self.editor_show_line_numbers,
            editor_show_git_markers: self.editor_show_git_markers,
            editor_show_inline_blame: self.editor_show_inline_blame,
            pull_strategy: self.default_pull_strategy,
            sync_order: self.sync_order,
            commit_time_format: self.commit_time_format,
            show_commit_details: self.show_commit_details,
            use_gravatar: self.use_gravatar,
            commit_refs_expanded: self.commit_refs_expanded,
            commit_details_position: self.commit_details_position,
            commit_details_bottom_height: normalize_commit_details_bottom_height(
                f32::from(self.commit_details_bottom_height).round() as u16,
            ),
            commit_details_right_split: self.commit_details_right_split,
            multi_commit_details_expanded: self.multi_commit_details_expanded,
            multi_commit_details_height: f32::from(self.multi_commit_details_height).round() as u16,
            commit_diff_preview_split: self.history_details.preview.saved_split(),
            diff_side_by_side: self.diff_side_by_side,
            log_window_diff_side_by_side: self.log_window_diff_side_by_side,
            compare_window_diff_side_by_side: self.compare_window_diff_side_by_side,
            show_branches_panel: self.show_branches_panel,
            show_branches_drawer: self.show_branches_drawer,
            prefer_branches_column: Some(self.repo_tabs.prefer_column),
            branches_group_by_dir: self.branches_group_by_dir,
            branches_show_tags: self.branches_show_tags,
            branches_show_stashes: self.branches_show_stashes,
            branches_only_favorites: self.branches_only_favorites,
            branches_click_mode: self.branches_click_mode,
            favorite_branches: self.default_favorites.clone(),
            repo_favorites: self.repo_favorites.clone(),
            commit_group_by_dir: self.commit_group_by_dir,
            commit_staging_view: self.commit_staging_view,
            commit_review_before: self.commit_review_before,
            commit_sign_off: self.commit_sign_off,
            commit_no_verify: self.commit_no_verify,
            allow_published_amend: self.allow_published_amend,
            commit_show_conventional: self.commit_show_conventional,
            show_changes_to_parents: self.workspace.show_changes_to_parents,
            markdown_view_mode: self.markdown_view_mode,
            file_filters: self.file_viewer_ui.saved_filters.clone(),
            markdown_editor_width: self
                .file_viewer_ui
                .markdown_editor_width
                .map(|width| f32::from(width).round() as u16),
            markdown_show_toc: self.markdown_show_toc,
            markdown_scroll_sync: self.markdown_scroll_sync,
            auto_check_updates: self.auto_check_updates,
            start_working_tree: self.start_working_tree,
            workflow_keys: self.workflow_keys,
            spelling: (*self.spelling).clone(),
            show_workflow_toolbar: self.show_workflow_toolbar,
            working_files_height: f32::from(self.working_files_height).round() as u16,
            working_name_per_mille: self.working_name_per_mille,
            working_state_width: self.working_state_width,
            working_journal_height: self
                .working_journal_height
                .map(|height| f32::from(height).round() as u16),
            working_journal_collapsed: self.working_journal_collapsed,
            commit_draft_height: f32::from(self.daily_ui.draft_height).round() as u16,
            auto_fetch_interval: self.auto_fetch_interval,
            auto_fetch_scope: self.auto_fetch_scope,
            last_update_check_epoch: self.last_update_check_epoch,
            skipped_update_version: self.skipped_update_version.clone(),
            recent_repos: self.recent_repos.clone(),
            open_tabs: self.repo_tabs.pinned(),
            repo_sidebar_visible: self.sidebar_visible,
            repo_sidebar_width: self
                .sidebar_width
                .map(|width| f32::from(width).round() as u16),
            files_sidebar_width: self
                .files_sidebar_width
                .map(|width| f32::from(width).round() as u16),
            window_placements: self.window_placements.clone(),
            branch_pane_width: self
                .branches_ui
                .width
                .map_or(260, |p| f32::from(p).round() as u16),
            branch_pane_height: f32::from(self.branches_drawer_height).round() as u16,
            reduce_motion: self.repo_tabs.reduce_motion,
            sidebar_group_order: self.sidebar_group_order.clone(),
            prioritize_changed_children: self.prioritize_changed_children,
            group_repo_order: self.group_repo_order.clone(),
            nested_repo_order: self.nested_repo_order.clone(),
            nested_order_holds: self.nested_order_holds.clone(),
            git_path: self.git_path.clone(),
            repo_git_paths: self.repo_git_paths.clone(),
            proxy_mode: self.proxy_mode,
            proxy_url: self.proxy_url.clone(),
            proxy_no_proxy: self.proxy_no_proxy.clone(),
            proxy_apply_to_updates: self.proxy_apply_to_updates,
            repo_proxies: self.repo_proxies.clone(),
            default_clone_dir: self.default_clone_dir.clone(),
        };
        enqueue_save_preferences(prefs, completion);
    }

    pub(super) fn set_commit_details_position(
        &mut self,
        pos: CommitDetailsPosition,
        cx: &mut Context<Self>,
    ) {
        if self.commit_details_position != pos || !self.show_commit_details {
            self.show_commit_details = true;
            self.commit_details_position = pos;
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn restart_auto_fetch_loop(&mut self, cx: &mut Context<Self>) {
        self.auto_fetch_generation = self.auto_fetch_generation.wrapping_add(1);
        let generation = self.auto_fetch_generation;
        if self.auto_fetch_interval == AutoFetchInterval::Off {
            return;
        }
        cx.spawn(async move |view, cx| {
            // 避开首屏加载 5 秒后再做首次静默检查，避免与启动首屏状态/历史争抢。
            cx.background_executor().timer(Duration::from_secs(5)).await;
            loop {
                let mut keep_going = false;
                let updated = view.update(cx, |view, cx| {
                    if view.auto_fetch_generation != generation
                        || view.auto_fetch_interval == AutoFetchInterval::Off
                    {
                        return;
                    }
                    keep_going = true;
                    if view.window_active && view.workspace.ready {
                        view.dispatch(
                            Action::AutoFetchTick {
                                reset_stale_backoff: false,
                            },
                            cx,
                        );
                    }
                });
                if updated.is_err() || !keep_going {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
            }
        })
        .detach();
    }

    fn set_commit_time_format(&mut self, format: CommitTimeFormat, cx: &mut Context<Self>) {
        if self.commit_time_format != format {
            self.commit_time_format = format;
            self.sync_relative_time_ticker(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    fn sync_relative_time_ticker(&mut self, cx: &mut Context<Self>) {
        if self.commit_time_format == CommitTimeFormat::Absolute {
            // Dropping the task cancels its timer, including any pending wake-up.
            self.relative_time_ticker = None;
            return;
        }
        self.relative_time_ticker = Some(cx.spawn(async move |view, cx| {
            let mut last_date = chrono::Local::now().date_naive();
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                let keep_going = view
                    .update(cx, |view, cx| {
                        if !view.window_active {
                            return;
                        }
                        let now = chrono::Local::now();
                        let today = now.date_naive();
                        let crossed_midnight = today != last_date;
                        last_date = today;
                        let has_recent_minute_commit =
                            view.workspace.commits.iter().take(32).any(|c| {
                                c.timestamp
                                    .is_some_and(|ts| (0..3720).contains(&(now.timestamp() - ts)))
                            });
                        if crossed_midnight || has_recent_minute_commit {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub(super) fn set_auto_fetch_interval(
        &mut self,
        interval: AutoFetchInterval,
        cx: &mut Context<Self>,
    ) {
        if self.auto_fetch_interval == interval {
            return;
        }
        let prev = self.auto_fetch_interval;
        self.auto_fetch_interval = interval;
        self.save_preferences();
        self.dispatch(
            Action::ConfigureAutoFetch(AutoFetchConfig {
                interval: self.auto_fetch_interval,
                scope: self.auto_fetch_scope,
            }),
            cx,
        );
        self.restart_auto_fetch_loop(cx);
        let became_enabled = prev == AutoFetchInterval::Off && interval != AutoFetchInterval::Off;
        let shortened = matches!(
            (prev.duration(), interval.duration()),
            (Some(old), Some(new)) if new < old
        );
        if became_enabled || shortened {
            self.dispatch(
                Action::AutoFetchTick {
                    reset_stale_backoff: true,
                },
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn set_auto_fetch_scope(&mut self, scope: AutoFetchScope, cx: &mut Context<Self>) {
        if self.auto_fetch_scope == scope {
            return;
        }
        let widened = self.auto_fetch_scope == AutoFetchScope::ActiveRepo
            && scope == AutoFetchScope::ActiveAndVisibleTopLevel;
        self.auto_fetch_scope = scope;
        self.save_preferences();
        self.dispatch(
            Action::ConfigureAutoFetch(AutoFetchConfig {
                interval: self.auto_fetch_interval,
                scope: self.auto_fetch_scope,
            }),
            cx,
        );
        if widened && self.auto_fetch_interval != AutoFetchInterval::Off {
            self.dispatch(
                Action::AutoFetchTick {
                    reset_stale_backoff: true,
                },
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn set_ui_scale(&mut self, scale: u16, window: &mut Window, cx: &mut Context<Self>) {
        let normalized = normalize_ui_scale(scale);
        if self.ui_scale != normalized {
            self.ui_scale = normalized;
            window.set_rem_size(px(16. * (normalized as f32 / 100.)));
            self.sidebar_list_state.remeasure();
            self.file_viewer_ui.remeasure_previews(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn step_ui_scale(
        &mut self,
        delta: i16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = (self.ui_scale as i16 + delta).clamp(90, 130) as u16;
        self.set_ui_scale(next, window, cx);
    }

    pub(super) fn set_diff_side_by_side(&mut self, side_by_side: bool, cx: &mut Context<Self>) {
        if self.diff_side_by_side != side_by_side {
            self.diff_side_by_side = side_by_side;
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    fn sync_code_style_global(&self) {
        code_style::apply_code_style(&CodeStyleSnapshot {
            font_size: self.code_font_size,
            line_height: self.code_line_height,
            font_family: self.code_font_family.clone(),
            tab_size: self.code_tab_size,
            show_whitespace: self.diff_show_whitespace,
            editor_soft_wrap: self.editor_soft_wrap,
            editor_show_line_numbers: self.editor_show_line_numbers,
            editor_show_git_markers: self.editor_show_git_markers,
            editor_show_inline_blame: self.editor_show_inline_blame,
        });
    }

    fn notify_code_views_style_changed(&mut self, cx: &mut Context<Self>) {
        self.file_viewer_ui.invalidate_editor_layouts(cx);
        self.custom_tabs.invalidate_editor_layouts(cx);
        self.file_viewer_ui.remeasure_previews(cx);
    }

    pub(super) fn ensure_monospace_fonts_cached(&mut self, window: &Window) {
        if self.monospace_fonts_cache.is_none() {
            let all = window.text_system().all_font_names();
            self.monospace_fonts_cache = Some(code_style::filter_monospace_fonts(&all));
        }
    }

    pub(super) fn set_code_font_size(&mut self, size: u16, cx: &mut Context<Self>) {
        let normalized = normalize_code_font_size(size);
        if self.code_font_size != normalized {
            self.code_font_size = normalized;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn step_code_font_size(&mut self, delta: i16, cx: &mut Context<Self>) {
        let next = (self.code_font_size as i16 + delta)
            .clamp(MIN_CODE_FONT_SIZE as i16, MAX_CODE_FONT_SIZE as i16) as u16;
        self.set_code_font_size(next, cx);
    }

    pub(super) fn set_code_line_height(&mut self, lh: CodeLineHeight, cx: &mut Context<Self>) {
        if self.code_line_height != lh {
            self.code_line_height = lh;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_code_font_family(&mut self, family: String, cx: &mut Context<Self>) {
        let trimmed = family.trim().to_owned();
        if self.code_font_family != trimmed {
            self.code_font_family = trimmed;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_code_tab_size(&mut self, tab_size: u8, cx: &mut Context<Self>) {
        let normalized = normalize_tab_size(tab_size);
        if self.code_tab_size != normalized {
            self.code_tab_size = normalized;
            self.sync_code_style_global();
            self.rebuild_active_patches_for_tab_size(cx);
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn reset_code_typography(&mut self, cx: &mut Context<Self>) {
        let tab_changed = self.code_tab_size != DEFAULT_TAB_SIZE;
        self.code_font_size = DEFAULT_CODE_FONT_SIZE;
        self.code_line_height = CodeLineHeight::Default;
        self.code_font_family.clear();
        self.code_tab_size = DEFAULT_TAB_SIZE;
        self.sync_code_style_global();
        if tab_changed {
            self.rebuild_active_patches_for_tab_size(cx);
        }
        self.notify_code_views_style_changed(cx);
        self.save_preferences();
        self.refresh_app_menus(cx);
        cx.notify();
    }

    fn rebuild_active_patches_for_tab_size(&mut self, cx: &mut Context<Self>) {
        self.sync_history_view(cx);
        self.sync_daily_view(cx);
        self.sync_stash_view(cx);
        self.sync_shelf_view(cx);
        self.rebuild_custom_diff_patches_for_tab_size(cx);
    }

    pub(super) fn set_diff_ignore_whitespace(&mut self, ignore: bool, cx: &mut Context<Self>) {
        if self.diff_ignore_whitespace != ignore {
            self.diff_ignore_whitespace = ignore;
            self.dispatch(Action::SetDiffIgnoreWhitespace(ignore), cx);
            self.refresh_all_custom_diff_tabs(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn set_diff_show_whitespace(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.diff_show_whitespace != show {
            self.diff_show_whitespace = show;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn record_editor_default_soft_wrap(&mut self, on: bool) {
        if self.editor_soft_wrap != on {
            self.editor_soft_wrap = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn record_editor_default_line_numbers(&mut self, on: bool) {
        if self.editor_show_line_numbers != on {
            self.editor_show_line_numbers = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn record_editor_default_git_markers(&mut self, on: bool) {
        if self.editor_show_git_markers != on {
            self.editor_show_git_markers = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn record_editor_default_inline_blame(&mut self, on: bool) {
        if self.editor_show_inline_blame != on {
            self.editor_show_inline_blame = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn set_editor_default_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_soft_wrap != on {
            self.editor_soft_wrap = on;
            self.sync_code_style_global();
            self.file_viewer_ui.set_editors_soft_wrap(on, cx);
            self.custom_tabs.set_editors_soft_wrap(on, cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_editor_default_line_numbers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_show_line_numbers != on {
            self.editor_show_line_numbers = on;
            self.sync_code_style_global();
            self.file_viewer_ui.set_editors_line_numbers(on, cx);
            self.custom_tabs.set_editors_line_numbers(on, cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_editor_default_git_markers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_show_git_markers != on {
            self.editor_show_git_markers = on;
            self.sync_code_style_global();
            self.file_viewer_ui.set_editors_git_markers(on, cx);
            self.custom_tabs.set_editors_git_markers(on, cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_editor_default_inline_blame(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_show_inline_blame != on {
            self.editor_show_inline_blame = on;
            self.sync_code_style_global();
            let paths = self.file_viewer_ui.set_editors_inline_blame(on, cx);
            if on {
                for path in paths {
                    let needs_load = self
                        .workspace
                        .open_project_files
                        .iter()
                        .find(|f| f.path == path)
                        .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
                    if needs_load {
                        self.dispatch(Action::LoadProjectFileBlame(path), cx);
                    }
                }
            }
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_markdown_view_mode(
        &mut self,
        mode: MarkdownViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.markdown_view_mode == mode {
            return;
        }
        self.markdown_view_mode = mode;
        if mode != MarkdownViewMode::Source
            && let Some(active_path) = self.workspace.active_project_file.clone()
        {
            self.ensure_markdown_preview_for_path(&active_path, window, cx);
        }
        if mode == MarkdownViewMode::Preview {
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.replace_bar_open = false;
            self.file_viewer_ui.goto_bar_open = false;
            self.focus.focus(window, cx);
        }
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn toggle_markdown_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_active_md = self
            .workspace
            .active_project_file
            .as_deref()
            .is_some_and(githalo::markdown::is_markdown_path);
        if !is_active_md {
            return;
        }
        let next = match self.markdown_view_mode {
            MarkdownViewMode::Split => MarkdownViewMode::Preview,
            MarkdownViewMode::Preview | MarkdownViewMode::Source => MarkdownViewMode::Split,
        };
        self.set_markdown_view_mode(next, window, cx);
    }

    pub(super) fn toggle_markdown_toc(&mut self, cx: &mut Context<Self>) {
        self.set_markdown_toc(!self.markdown_show_toc, cx);
    }

    fn set_markdown_toc(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.markdown_show_toc == visible {
            return;
        }
        self.markdown_show_toc = visible;
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn diff_mode_toggle(&self, id: &'static str, cx: &mut Context<Self>) -> Div {
        let split = self.diff_side_by_side;
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(theme().border))
            .bg(rgb(theme().chrome))
            .p(px(1.5))
            .child(
                div()
                    .id((id, 0usize))
                    .role(Role::Button)
                    .aria_selected(split)
                    .aria_label(tr!(WINDOW_SIDE_SIDE))
                    .tab_index(0)
                    .h(rems(1.375))
                    .px(px(8.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .text_size(rems(0.75))
                    .bg(rgb(if split {
                        theme().select_soft
                    } else {
                        theme().chrome
                    }))
                    .text_color(rgb(if split { theme().text } else { theme().subtle }))
                    .when(split, |s| s.font_weight(FontWeight::MEDIUM))
                    .selectable_button_feedback(split)
                    .child(tr!(WINDOW_SPLIT))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_diff_side_by_side(true, cx);
                    })),
            )
            .child(
                div()
                    .id((id, 1usize))
                    .role(Role::Button)
                    .aria_selected(!split)
                    .aria_label(tr!(WINDOW_UNIFIED_DIFF))
                    .tab_index(0)
                    .h(rems(1.375))
                    .px(px(8.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .text_size(rems(0.75))
                    .bg(rgb(if !split {
                        theme().select_soft
                    } else {
                        theme().chrome
                    }))
                    .text_color(rgb(if !split { theme().text } else { theme().subtle }))
                    .when(!split, |s| s.font_weight(FontWeight::MEDIUM))
                    .selectable_button_feedback(!split)
                    .child(tr!(COMMON_UNIFIED))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_diff_side_by_side(false, cx);
                    })),
            )
    }

    pub(super) fn diff_context_toggle(
        &self,
        id: &'static str,
        full_context: bool,
        enabled: bool,
        disabled_tip: Option<&'static str>,
        on_change: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let on_change = Rc::new(on_change);
        let on_full = on_change.clone();
        let on_changes = on_change;
        let t = theme();
        let mut group = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.chrome))
            .p(px(1.5))
            .when(!enabled, |row| row.opacity(0.45));
        let full_btn = div()
            .id((id, 0usize))
            .role(Role::Button)
            .aria_selected(full_context && enabled)
            .aria_label(tr!(WINDOW_FULL_FILE))
            .tab_index(0)
            .h(rems(1.375))
            .px(px(8.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .text_size(rems(0.75))
            .bg(rgb(if full_context && enabled {
                t.brand_bg
            } else {
                t.chrome
            }))
            .text_color(rgb(if full_context && enabled {
                t.brand_text
            } else {
                t.subtle
            }))
            .when(full_context && enabled, |s| {
                s.font_weight(FontWeight::MEDIUM)
            })
            .when(enabled, |btn| {
                btn.tooltip(tooltip(
                    tr!(WINDOW_SHOW_FULL_FILE_CONTENTS_COMPLETE_CONTEXT).to_owned(),
                ))
                .selectable_button_feedback(full_context)
                .on_click(cx.listener(move |view, _, _, cx| {
                    on_full(view, true, cx);
                }))
            })
            .when(!enabled, |btn| {
                btn.when_some(disabled_tip, |b, tip| b.tooltip(tooltip(tip.to_owned())))
            })
            .child(tr!(WINDOW_FULL_FILE));
        let changes_btn = div()
            .id((id, 1usize))
            .role(Role::Button)
            .aria_selected(!full_context || !enabled)
            .aria_label(tr!(WINDOW_CHANGES_ONLY))
            .tab_index(0)
            .h(rems(1.375))
            .px(px(8.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .text_size(rems(0.75))
            .bg(rgb(if !full_context || !enabled {
                t.select_soft
            } else {
                t.chrome
            }))
            .text_color(rgb(if !full_context || !enabled {
                t.text
            } else {
                t.subtle
            }))
            .when(!full_context || !enabled, |s| {
                s.font_weight(FontWeight::MEDIUM)
            })
            .when(enabled, |btn| {
                btn.tooltip(tooltip(
                    tr!(WINDOW_SHOW_ONLY_CHANGED_HUNKS_COMPACT_3_LINE_CONTEXT).to_owned(),
                ))
                .selectable_button_feedback(!full_context)
                .on_click(cx.listener(move |view, _, _, cx| {
                    on_changes(view, false, cx);
                }))
            })
            .child(tr!(WINDOW_CHANGES));
        group = group.child(full_btn).child(changes_btn);
        group
    }

    pub(super) fn diff_whitespace_controls(
        &self,
        id: &'static str,
        allow_ignore_ws: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let ignore_on = self.diff_ignore_whitespace;
        let show_on = self.diff_show_whitespace;
        let mut group = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.chrome))
            .p(px(1.5))
            .gap(px(1.5));

        if allow_ignore_ws {
            group = group.child(
                div()
                    .id((id, 0usize))
                    .role(Role::Button)
                    .aria_selected(ignore_on)
                    .aria_label(tr!(WINDOW_IGNORE_WHITESPACE_CHANGES))
                    .tab_index(0)
                    .h(rems(1.375))
                    .px(px(7.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .text_size(rems(0.75))
                    .bg(rgb(if ignore_on { t.brand_bg } else { t.chrome }))
                    .text_color(rgb(if ignore_on { t.brand_text } else { t.subtle }))
                    .when(ignore_on, |s| s.font_weight(FontWeight::MEDIUM))
                    .tooltip(tooltip(
                        tr!(WINDOW_IGNORE_ALL_WHITESPACE_INDENTATION_CHANGES_IGNORE_ALL_SPACE)
                            .to_owned(),
                    ))
                    .selectable_button_feedback(ignore_on)
                    .child(tr!(WINDOW_IGNORE_WS))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_diff_ignore_whitespace(!view.diff_ignore_whitespace, cx);
                    })),
            );
        }

        group.child(
            div()
                .id((id, 1usize))
                .role(Role::Button)
                .aria_selected(show_on)
                .aria_label(tr!(COMMON_SHOW_WHITESPACE_CHARACTERS))
                .tab_index(0)
                .h(rems(1.375))
                .px(px(7.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .text_size(rems(0.75))
                .bg(rgb(if show_on { t.brand_bg } else { t.chrome }))
                .text_color(rgb(if show_on { t.brand_text } else { t.subtle }))
                .when(show_on, |s| s.font_weight(FontWeight::MEDIUM))
                .tooltip(tooltip(
                    tr!(WINDOW_VISUALIZE_SPACES_TABS_TRAILING_WHITESPACE).to_owned(),
                ))
                .selectable_button_feedback(show_on)
                .child(tr!(WINDOW_WS))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.set_diff_show_whitespace(!view.diff_show_whitespace, cx);
                })),
        )
    }

    fn whitespace_options(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        [
            overlay::menu_item(
                "diff-ignore-ws",
                checked_option(
                    self.diff_ignore_whitespace,
                    tr!(WINDOW_IGNORE_WHITESPACE_CHANGES_WINDOW),
                ),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.set_diff_ignore_whitespace(!view.diff_ignore_whitespace, cx);
                },
            ),
            overlay::menu_item(
                "diff-show-ws",
                checked_option(self.diff_show_whitespace, tr!(WINDOW_SHOW_WHITESPACE)),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.set_diff_show_whitespace(!view.diff_show_whitespace, cx);
                },
            ),
        ]
    }

    pub(super) fn diff_ignored_whitespace_empty(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .px(px(24.))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(theme().muted))
                    .child(tr!(
                        WINDOW_ONLY_WHITESPACE_OR_INDENTATION_CHANGES_FILE_IGNORE
                    )),
            )
            .child(
                text_button((id, 0usize), tr!(WINDOW_SHOW_ALL_CHANGES), true).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.set_diff_ignore_whitespace(false, cx);
                    }),
                ),
            )
            .into_any_element()
    }

    fn should_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.has_index_window(cx) {
            return false;
        }
        match window_close_action(
            self.allow_window_close,
            self.fullscreen_diff.is_some(),
            || self.file_viewer_ui.has_dirty_editors(cx),
        ) {
            WindowCloseAction::ExitFullscreenDiff => self.exit_fullscreen_diff(window, cx),
            WindowCloseAction::ConfirmUnsaved => {
                self.open_confirmation(
                    Dialog::UnsavedChanges(PendingDirtyAction::CloseWindow),
                    window,
                    cx,
                );
            }
            WindowCloseAction::QuitApp => self.quit_app(cx),
            WindowCloseAction::CloseWindow => {
                self.destroy_popup_menu(cx);
                return true;
            }
        }
        false
    }

    fn titlebar_shell(&self, _cx: &mut Context<Self>) -> Div {
        let bar = div()
            .h(rems(toolbar::TITLEBAR_HEIGHT))
            .flex_shrink_0()
            .pl(px(toolbar::TITLEBAR_LEFT))
            .pr(px(toolbar::TITLEBAR_RIGHT))
            .flex()
            .items_center()
            .bg(rgb(theme().chrome));
        #[cfg(target_os = "linux")]
        let bar = self.linux_window.titlebar(bar, _cx);
        bar
    }

    pub(super) fn fullscreen_header_shell(&self, cx: &mut Context<Self>) -> Div {
        self.titlebar_shell(cx)
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(self.fullscreen_back_button(cx))
            .child(vertical_rule())
    }

    fn titlebar_drag_region(&self) -> Div {
        let area = div().flex_1().h_full().min_w(px(24.));
        #[cfg(target_os = "macos")]
        let area = area.on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        });
        #[cfg(target_os = "linux")]
        let area = self.linux_window.drag_region(area);
        area
    }

    pub(super) fn fullscreen_drag_region(&self) -> Div {
        self.titlebar_drag_region()
            .min_w(px(32.))
            .flex()
            .items_center()
            .gap(px(6.))
            .overflow_hidden()
    }

    fn fullscreen_back_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let t = theme();
        div()
            .id("exit-fullscreen-diff")
            .role(Role::Button)
            .aria_label(tr!(WINDOW_BACK))
            .tab_index(0)
            .tooltip(tooltip(
                tr!(WINDOW_BACK_MAIN_VIEW_EXIT_FULLSCREEN_ESC).to_owned(),
            ))
            .h(px(23.))
            .pl(px(5.))
            .pr(px(8.))
            .gap(px(3.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(t.border_strong))
            .bg(rgb(t.card))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(t.text))
            .button_feedback()
            .focus_visible(move |s| s.border_color(rgb(t.brand)))
            .child(icon_sized(Icon::ChevronLeft, t.muted, 13.))
            .child(tr!(WINDOW_BACK))
            .on_click(cx.listener(|view, _, window, cx| {
                view.exit_fullscreen_diff(window, cx);
            }))
    }

    fn source_current_full_context(&self, source: FullscreenDiffSource) -> bool {
        match source {
            FullscreenDiffSource::Commit => self.workspace.diff_full_context,
            FullscreenDiffSource::Working => self.workspace.daily.diff_full_context,
            FullscreenDiffSource::Stash => self.workspace.stashes.diff_full_context,
            FullscreenDiffSource::Shelf => false,
            FullscreenDiffSource::CustomTab(tab_id) => self.custom_diff_tab_full_context(tab_id),
        }
    }

    fn set_fullscreen_source_full_context(
        &mut self,
        source: FullscreenDiffSource,
        full_context: bool,
        cx: &mut Context<Self>,
    ) {
        match source {
            FullscreenDiffSource::Commit => {
                self.dispatch(Action::SetDiffFullContext(full_context), cx);
            }
            FullscreenDiffSource::Working => {
                self.dispatch(
                    Action::Daily(DailyAction::SetDiffFullContext(full_context)),
                    cx,
                );
            }
            FullscreenDiffSource::Stash => {
                self.dispatch(
                    Action::Stash(Box::new(StashAction::SetDiffFullContext(full_context))),
                    cx,
                );
            }
            FullscreenDiffSource::Shelf => {}
            FullscreenDiffSource::CustomTab(tab_id) => {
                self.set_custom_diff_full_context(tab_id, full_context, cx);
            }
        }
    }

    pub(super) fn enter_fullscreen_diff(
        &mut self,
        source: FullscreenDiffSource,
        full_context: bool,
        target_line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev_full = self.source_current_full_context(source);
        if self.fullscreen_diff.is_none() {
            self.fullscreen_restore_full_context = Some(prev_full);
        }
        self.fullscreen_diff = Some(source);
        self.fullscreen_pending_line = target_line;
        if prev_full != full_context {
            self.set_fullscreen_source_full_context(source, full_context, cx);
        } else {
            self.apply_pending_fullscreen_scroll(source);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn exit_fullscreen_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.fullscreen_diff.take();
        let restore = self.fullscreen_restore_full_context.take();
        self.fullscreen_pending_line = None;
        if let (Some(src), Some(false)) = (source, restore) {
            self.set_fullscreen_source_full_context(src, false, cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn apply_pending_fullscreen_scroll(&mut self, source: FullscreenDiffSource) {
        if self.fullscreen_diff != Some(source) {
            return;
        }
        let Some(target_line) = self.fullscreen_pending_line else {
            return;
        };
        match source {
            FullscreenDiffSource::Commit => {
                if !self.workspace.diff_loading
                    && let Some(patch) = self.history_details.patch_ref()
                    && let Some(row) =
                        patch.row_for_new_line(target_line, self.diff_side_by_side, true)
                {
                    self.diff_scroll.scroll_to_item(row, ScrollStrategy::Center);
                    self.fullscreen_pending_line = None;
                }
            }
            FullscreenDiffSource::Working => {
                self.scroll_fullscreen_working_diff_to_line(target_line);
            }
            FullscreenDiffSource::Stash => {
                self.scroll_fullscreen_stash_diff_to_line(target_line);
            }
            FullscreenDiffSource::Shelf => {
                self.scroll_fullscreen_shelf_diff_to_line(target_line);
            }
            FullscreenDiffSource::CustomTab(tab_id) => {
                self.scroll_fullscreen_custom_diff_to_line(tab_id, target_line);
            }
        }
    }

    fn render_fullscreen_diff(
        &self,
        source: FullscreenDiffSource,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        match source {
            FullscreenDiffSource::Commit => self.render_fullscreen_commit_diff(width, cx),
            FullscreenDiffSource::Working => self.render_fullscreen_working_diff(width, cx),
            FullscreenDiffSource::Stash => self.render_fullscreen_stash_diff(cx),
            FullscreenDiffSource::Shelf => self.render_fullscreen_shelf_diff(cx),
            FullscreenDiffSource::CustomTab(tab_id) => {
                self.render_fullscreen_custom_diff(tab_id, cx)
            }
        }
    }

    fn diff_selection_host(
        &self,
        patch: &history::ParsedPatch,
        cx: &mut Context<Self>,
    ) -> history::DiffSelectionHost {
        let activate_view = cx.entity().downgrade();
        let menu_view = cx.entity().downgrade();
        history::DiffSelectionHost {
            focus: patch.focus_handle(cx).clone(),
            on_activate: Rc::new(move |patch, window, app| {
                let _ = activate_view.update(app, |view, cx| {
                    view.activate_diff_patch(patch, window, cx);
                });
            }),
            on_context_menu: Rc::new(move |patch, side, clicked_row, anchor, window, app| {
                let _ = menu_view.update(app, |view, cx| {
                    view.open_diff_text_menu(patch, side, clicked_row, anchor, window, cx);
                });
            }),
        }
    }

    fn activate_diff_patch(
        &mut self,
        patch: &Rc<history::ParsedPatch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.active_diff_patch.as_ref().and_then(Weak::upgrade)
            && !Rc::ptr_eq(&prev, patch)
        {
            prev.selection.clear();
        }
        self.active_diff_patch = Some(Rc::downgrade(patch));
        patch.focus_handle(cx).focus(window, cx);
    }

    fn diff_keys_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
            || self
                .resolve_active_diff_patch()
                .is_some_and(|patch| patch.is_focused(window))
    }

    fn custom_diff_patch_by_id(&self, tab_id: u64) -> Option<Rc<history::ParsedPatch>> {
        self.custom_tabs
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|tab| match &tab.kind {
                change_menu::CustomMainTabKind::Diff { patch, .. } => patch.clone(),
                change_menu::CustomMainTabKind::RepoVersion { .. } => None,
            })
    }

    fn resolve_active_diff_patch(&self) -> Option<Rc<history::ParsedPatch>> {
        if let Some(source) = self.fullscreen_diff {
            return match source {
                FullscreenDiffSource::Commit => self.history_details.patch_rc(),
                FullscreenDiffSource::Working => self.daily_ui.working_patch_rc(),
                FullscreenDiffSource::Stash => self.stash_ui.patch_rc(),
                FullscreenDiffSource::Shelf => self.shelf_ui.patch_rc(),
                FullscreenDiffSource::CustomTab(tab_id) => self.custom_diff_patch_by_id(tab_id),
            };
        }
        if let Some(active_id) = self.custom_tabs.active_id {
            return self.custom_diff_patch_by_id(active_id);
        }
        let candidates = [
            self.history_details.patch_rc(),
            self.daily_ui.working_patch_rc(),
            self.stash_ui.patch_rc(),
            self.shelf_ui.patch_rc(),
        ];
        if let Some(active) = self.active_diff_patch.as_ref().and_then(Weak::upgrade)
            && candidates
                .iter()
                .flatten()
                .any(|cand| Rc::ptr_eq(cand, &active))
        {
            return Some(active);
        }
        match self.workspace.panel {
            Panel::Commit => self.daily_ui.working_patch_rc(),
            Panel::Stash => match self.stash_sub_tab {
                StashSubTab::Stash => self.stash_ui.patch_rc(),
                StashSubTab::Shelf => self.shelf_ui.patch_rc(),
            },
            _ => self.history_details.patch_rc(),
        }
    }

    pub(super) fn copy_diff_text_to_clipboard(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let line_count = text.split('\n').count();
        self.notice = Some(if line_count > 1 {
            tr_format!(WindowCopiedLines, line_count)
        } else {
            tr!(WINDOW_COPIED_SELECTION).to_owned()
        });
        cx.notify();
    }

    pub(super) fn try_copy_diff_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(patch) = self.resolve_active_diff_patch() else {
            return false;
        };
        if let Some(text) = patch.selected_text() {
            self.copy_diff_text_to_clipboard(text, cx);
            return true;
        }
        if let Some((side, row)) = patch.selection.caret_row()
            && let Some(line) = patch.code_line_at(side, row)
        {
            self.copy_diff_text_to_clipboard(line, cx);
            return true;
        }
        false
    }

    pub(super) fn try_select_all_diff(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(patch) = self.resolve_active_diff_patch() else {
            return false;
        };
        let split = if self
            .history_details
            .patch_rc()
            .is_some_and(|p| Rc::ptr_eq(&p, &patch))
        {
            self.history_details.rendered_split.get()
        } else {
            self.diff_side_by_side
        };
        if patch.select_all_diff(split) {
            cx.notify();
            return true;
        }
        false
    }

    fn open_diff_text_menu(
        &mut self,
        patch: Rc<history::ParsedPatch>,
        side: history::DiffSelectionSide,
        clicked_row: Option<usize>,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            return;
        }
        self.open_menu(
            MenuKind::DiffText {
                patch,
                side,
                clicked_row,
            },
            anchor,
            window,
            cx,
        );
    }

    pub(super) fn set_theme(
        &mut self,
        pref: ThemePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_pref = pref;
        let window_override = match pref {
            ThemePreference::System => None,
            ThemePreference::Dark => Some(WindowAppearance::Dark),
            ThemePreference::Light => Some(WindowAppearance::Light),
        };
        cx.set_window_appearance(window_override);
        let mode = match pref {
            ThemePreference::System => {
                // On macOS clearing the override may notify `observe_window_appearance` asynchronously;
                // resolve synchronously via OS preference so the UI updates on the exact same frame.
                if cfg!(target_os = "macos") {
                    app_theme::detect_system_theme()
                } else {
                    theme_mode_from_appearance(window.appearance())
                }
            }
            ThemePreference::Dark => ThemeMode::Dark,
            ThemePreference::Light => ThemeMode::Light,
        };
        self.save_preferences();
        self.apply_effective_theme(mode, cx);
        self.refresh_app_menus(cx);
        cx.notify();
    }

    pub(super) fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if app_theme::is_light() {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        self.set_theme(next, window, cx);
    }

    fn apply_effective_theme(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        if app_theme::current_theme() == mode {
            return;
        }
        app_theme::set_theme(mode);
        self.file_viewer_ui.rehighlight_all(cx);
        self.rehighlight_custom_tabs(cx);
        if let Some((patch, job)) = self.history_details.rehighlight_patch() {
            self.schedule_patch_highlight(&patch, Some(job), cx);
        }
        let (working_job, review_job) = self.daily_ui.rehighlight_patches();
        if let (Some(patch), Some(job)) = (self.daily_ui.working_patch_ref(), working_job) {
            self.schedule_patch_highlight(patch, Some(job), cx);
        }
        if let Some((patch, job)) = review_job {
            self.schedule_patch_highlight(&patch, Some(job), cx);
        }
        if let Some((patch, job)) = self.stash_ui.rehighlight_patch() {
            self.schedule_patch_highlight(&patch, Some(job), cx);
        }
        if let Some((patch, job)) = self.shelf_ui.rehighlight_patch() {
            self.schedule_patch_highlight(&patch, Some(job), cx);
        }
        cx.notify();
    }

    pub(super) fn set_language(&mut self, pref: LanguagePreference, cx: &mut Context<Self>) {
        self.language_pref = pref;
        let previous = i18n::current_locale();
        if i18n::apply_preference(pref) != previous {
            self.notice = None;
            self.workspace.on_language_changed();
        }
        self.save_preferences();
        self.refresh_app_menus(cx);
        cx.notify();
    }

    pub(super) fn open_stash_panel(
        &mut self,
        sub_tab: Option<StashSubTab>,
        cx: &mut Context<Self>,
    ) {
        let next_sub = match sub_tab {
            Some(tab) => tab,
            None => {
                let stash_empty = self
                    .stash_snapshot()
                    .is_some_and(|s| s.entries().is_empty());
                let shelf_empty = self
                    .shelf_snapshot()
                    .is_some_and(|s| s.entries().is_empty());
                match self.stash_sub_tab {
                    StashSubTab::Stash if stash_empty && !shelf_empty => StashSubTab::Shelf,
                    StashSubTab::Shelf if shelf_empty && !stash_empty => StashSubTab::Stash,
                    other => other,
                }
            }
        };
        self.stash_sub_tab = next_sub;
        self.dispatch(Action::ShowPanel(Panel::Stash), cx);
        self.refresh_app_menus(cx);
    }

    fn dispatch(&mut self, action: Action, cx: &mut Context<Self>) {
        if matches!(action, Action::Reload) && !self.git_probing {
            self.refresh_global_git_probe(cx);
        }
        // The graph borrows the Commit panel for its Working Tree node. Restore
        // history even when the user reselects the previously cached commit.
        if self.graph_worktree
            && matches!(
                action,
                Action::SelectCommit(_) | Action::SelectCommits { .. }
            )
        {
            self.workspace.dispatch(action);
            self.show_repo_view(Panel::Repositories, cx);
            return;
        }
        if let Action::ShowPanel(panel) = &action {
            if (self.workspace.panel == Panel::ProjectFiles) != (*panel == Panel::ProjectFiles) {
                let next = self.other_history.switch(
                    &self.workspace.branch_filter,
                    &mut self.branches_ui.selected_key,
                    &mut self.log_scroll,
                );
                self.workspace.dispatch(Action::SetBranchFilter(next));
            }
            self.reset_panel_state(*panel, cx);
        }
        if let Action::SetBranchFilter(filter) = &action
            && self.workspace.branch_filter != *filter
        {
            self.log_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        }
        self.workspace.dispatch(action);
        self.sync_after_dispatch(cx);
    }

    fn reset_panel_state(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.active_diff_patch = None;
        self.graph_worktree = false;
        self.set_hovered_hint(None, cx);
        self.dismiss_group_inspection(cx);
        self.task_workspace_active = matches!(panel, Panel::Commit | Panel::Stash);
        self.compact_history_details = false;
        self.daily_ui.compact_composer_open = false;
    }

    fn sync_after_dispatch(&mut self, cx: &mut Context<Self>) {
        self.sync_history_view(cx);
        self.sync_branches_panel(None, cx);
        self.ensure_branches_loaded_if_visible(cx);
        self.sync_file_viewer(None, cx);
        self.preview_first_task_file();
        self.sync_daily_view(cx);
        self.sync_stash_view(cx);
        self.sync_shelf_view(cx);
        self.sync_worktrees_view(cx);
        self.sync_conflict_attention(cx);
        self.sync_rebase_dialog(cx);
        self.sync_worktree_sync_dialog(cx);
        cx.notify();
    }

    fn sync_conflict_attention(&mut self, cx: &mut Context<Self>) {
        let seq = self.workspace.repo_ops.conflict_attention_seq;
        if seq == self.last_handled_conflict_seq {
            return;
        }
        self.last_handled_conflict_seq = seq;
        if self
            .workspace
            .repo_ops
            .conflict_attention_target
            .as_ref()
            .is_some_and(|target| Some(target) == self.active_worktree())
        {
            self.workspace
                .dispatch(Action::Daily(DailyAction::CloseChange));
            if self.workspace.panel != Panel::Commit {
                self.task_workspace_active = true;
                self.compact_history_details = false;
                self.daily_ui.compact_composer_open = false;
                self.workspace.dispatch(Action::ShowPanel(Panel::Commit));
                self.sync_daily_view(cx);
            }
            self.refresh_app_menus(cx);
        }
    }

    fn preview_first_task_file(&mut self) {
        if !self.task_workspace_active {
            return;
        }
        match self.workspace.panel {
            Panel::Commit => {
                let state = &self.workspace.daily;
                if !state.changes_loading
                    && state.selection.is_none()
                    && let Some(snapshot) = &state.changes
                    && !self.selection_cleared(snapshot)
                    && !self.daily_ui.filter.active()
                {
                    use githalo::staging::{ChangeKind, DiffSide};
                    if let Some((side, file)) = snapshot
                        .unstaged
                        .iter()
                        .find(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
                        .map(|f| (DiffSide::Unstaged, f))
                        .or_else(|| {
                            snapshot
                                .staged
                                .iter()
                                .find(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
                                .map(|f| (DiffSide::Staged, f))
                        })
                        .or_else(|| snapshot.unstaged.first().map(|f| (DiffSide::Unstaged, f)))
                        .or_else(|| snapshot.staged.first().map(|f| (DiffSide::Staged, f)))
                    {
                        self.workspace
                            .dispatch(Action::Daily(DailyAction::OpenChange {
                                snapshot: snapshot.clone(),
                                side,
                                path: file.path.clone(),
                            }));
                    }
                }
            }
            Panel::Stash => match self.stash_sub_tab {
                StashSubTab::Stash => {
                    let state = &self.workspace.stashes;
                    if !state.loading
                        && !state.files_loading
                        && state.selected_file.is_none()
                        && state.error.is_none()
                        && let (Some(entry), Some(file)) = (&state.selected, state.files.first())
                    {
                        self.workspace.dispatch(Action::Stash(Box::new(
                            githalo::workspace::StashAction::SelectFile {
                                entry: entry.clone(),
                                file: file.clone(),
                            },
                        )));
                    }
                }
                StashSubTab::Shelf => {
                    let state = &self.workspace.shelves;
                    if !state.loading
                        && !state.diff_loading
                        && state.diff.is_none()
                        && state.error.is_none()
                        && let Some(entry) = &state.selected
                        && let Some(file) =
                            state.selected_file.as_ref().or_else(|| entry.files.first())
                    {
                        self.workspace.dispatch(Action::Shelf(Box::new(
                            githalo::workspace::ShelfAction::SelectFile {
                                entry: entry.clone(),
                                file: file.clone(),
                            },
                        )));
                    }
                }
            },
            _ => {}
        }
    }

    fn sync_history_view(&mut self, cx: &mut Context<Self>) {
        // A scope change or an external checkout can hide the selected Working Tree.
        if self.log_worktree_selected() && !self.log_scope_includes_worktree() {
            self.reset_panel_state(Panel::Repositories, cx);
            self.workspace
                .dispatch(Action::ShowPanel(Panel::Repositories));
            self.refresh_app_menus(cx);
        }
        self.sync_history_scroll(cx);
        let (selection, job) = self.history_details.update_async(&self.workspace, cx);
        if let Some(patch) = self.history_details.patch_ref() {
            self.schedule_patch_highlight(patch, job, cx);
        }
        if selection.worktree {
            self.project_scroll = UniformListScrollHandle::new();
        }
        if selection.commit {
            self.change_scroll = UniformListScrollHandle::new();
            self.commit_refs_scroll = UniformListScrollHandle::new();
        }
        if selection.file {
            self.set_hovered_hint(None, cx);
            self.diff_scroll = UniformListScrollHandle::new();
            self.commit_diff_block_idx = 0;
        }
        self.apply_pending_fullscreen_scroll(FullscreenDiffSource::Commit);
    }

    fn dismiss_search(
        &self,
        input: &Entity<TextField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if input.read(cx).is_composing() {
            return;
        }
        if input.read(cx).text().is_empty() {
            self.focus.focus(window, cx);
        } else {
            input.update(cx, |field, cx| field.clear(window, cx));
        }
    }

    fn select_repo(
        &mut self,
        id: WorktreeId,
        group: Option<Option<GroupId>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_tab(id, group, false, None, window, cx);
    }

    pub(super) fn select_linked_worktree(
        &mut self,
        path: Option<PathBuf>,
        open_commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_target = match &path {
            None => self.workspace.active_linked.is_none(),
            Some(p) => self.active_worktree().is_some_and(|t| &t.root == p),
        };
        if same_target {
            if open_commit {
                self.dispatch(Action::ShowPanel(Panel::Commit), cx);
                self.refresh_app_menus(cx);
            }
            return;
        }
        if self.file_viewer_ui.has_dirty_editors(cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::SwitchLinkedWorktree {
                    path,
                    open_commit,
                }),
                window,
                cx,
            );
            return;
        }
        self.force_select_linked_worktree(path, open_commit, window, cx);
    }

    pub(super) fn force_select_linked_worktree(
        &mut self,
        path: Option<PathBuf>,
        open_commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_diff_expanded = false;
        self.fullscreen_diff = None;
        self.fullscreen_restore_full_context = None;
        self.fullscreen_pending_line = None;
        self.pending_open_new_branch = false;
        self.pending_open_stash_save = false;
        self.custom_tabs.clear();
        self.other_history = Default::default();
        self.file_options = Default::default();
        self.files_search
            .update(cx, |search, cx| search.clear(window, cx));
        self.search
            .update(cx, |search, cx| search.clear(window, cx));
        self.branches_ui
            .search
            .update(cx, |search, cx| search.clear(window, cx));
        self.file_viewer_ui
            .tree_filter
            .update(cx, |search, cx| search.clear(window, cx));
        self.file_viewer_ui
            .find_input
            .update(cx, |search, cx| search.clear(window, cx));
        self.dispatch(Action::SelectLinkedWorktree(path), cx);
        if open_commit {
            self.dispatch(Action::ShowPanel(Panel::Commit), cx);
            self.refresh_app_menus(cx);
        }
    }

    pub(super) fn request_quit_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_index_window(cx) {
            return;
        }
        if self.file_viewer_ui.has_dirty_editors(cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::QuitApp),
                window,
                cx,
            );
            return;
        }
        self.quit_app(cx);
    }

    fn quit_app(&mut self, cx: &mut Context<Self>) {
        self.allow_window_close = true;
        // On macOS let app termination dispose of the cached panel as well.
        #[cfg(not(target_os = "macos"))]
        self.destroy_popup_menu(cx);
        cx.quit();
    }

    pub(super) fn request_restart_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_index_window(cx) {
            return;
        }
        let needs_guard = matches!(
            &self.app_update,
            updater_ui::AppUpdateState::ReadyToRestart { prepared }
                if prepared.can_in_place_restart()
        );
        if needs_guard && self.file_viewer_ui.has_dirty_editors(cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::RestartUpdate),
                window,
                cx,
            );
            return;
        }
        if needs_guard {
            self.allow_window_close = true;
            self.destroy_popup_menu(cx);
        }
        self.install_prepared_update(window, cx);
    }

    fn apply_pending_dirty_action_now(
        &mut self,
        action: PendingDirtyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PendingDirtyAction::CloseFiles {
                target,
                paths,
                related,
            } => {
                if self.active_worktree() == Some(&target) {
                    self.force_close_project_files(&paths, related, cx);
                }
            }
            PendingDirtyAction::ReloadFile(path) => {
                self.force_reload_project_file(path, cx);
            }
            PendingDirtyAction::SwitchRepo(request) => {
                self.apply_tab_switch(request, window, cx);
            }
            PendingDirtyAction::SwitchLinkedWorktree { path, open_commit } => {
                self.force_select_linked_worktree(path, open_commit, window, cx);
            }
            PendingDirtyAction::SyncWorktree { path } => {
                self.force_open_sync_worktree_for(path, window, cx);
            }
            PendingDirtyAction::MoveWorktree(action) => self.dispatch_repo_op(action, cx),
            PendingDirtyAction::CloseWindow => {
                self.allow_window_close = true;
                if self.should_close_window(window, cx) {
                    window.remove_window();
                }
            }
            PendingDirtyAction::QuitApp => self.quit_app(cx),
            PendingDirtyAction::RestartUpdate => {
                self.allow_window_close = true;
                self.destroy_popup_menu(cx);
                self.install_prepared_update(window, cx);
            }
        }
    }

    fn execute_pending_dirty_action(
        &mut self,
        action: PendingDirtyAction,
        save_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        if let PendingDirtyAction::CloseFiles { target, .. } = &action
            && self.active_worktree() != Some(target)
        {
            return;
        }
        if !save_first {
            self.apply_pending_dirty_action_now(action, window, cx);
            return;
        }
        let saves = match &action {
            PendingDirtyAction::CloseFiles { paths, .. } => paths
                .iter()
                .filter_map(|path| self.file_viewer_ui.collect_dirty_save_for_path(path, cx))
                .collect(),
            PendingDirtyAction::ReloadFile(path) => self
                .file_viewer_ui
                .collect_dirty_save_for_path(path, cx)
                .into_iter()
                .collect(),
            _ => self.file_viewer_ui.collect_dirty_saves(cx),
        };
        if saves.is_empty() {
            if !self.pending_action_has_edits(&action, cx) {
                self.apply_pending_dirty_action_now(action, window, cx);
            }
            return;
        }
        self.save_editor_changes(saves, Some(action), window, cx);
    }

    fn pending_action_has_edits(&self, action: &PendingDirtyAction, cx: &App) -> bool {
        match action {
            PendingDirtyAction::CloseFiles { paths, .. } => paths
                .iter()
                .any(|path| self.file_viewer_ui.is_dirty(path, cx)),
            PendingDirtyAction::ReloadFile(path) => self.file_viewer_ui.is_dirty(path, cx),
            _ => self.file_viewer_ui.has_dirty_editors(cx),
        }
    }

    fn save_editor_changes(
        &mut self,
        saves: Vec<project_files::ProjectFileSave>,
        action: Option<PendingDirtyAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let reply = self.workspace.save_project_files(saves);
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(result) = reply.recv().await else {
                return;
            };
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if view.active_worktree() != Some(&target) {
                        return;
                    }
                    if let Err(err) = result {
                        // The dialog owns this error. A second copy in the status
                        // bar would keep claiming edits are pending after reload.
                        if view.workspace.message.as_ref() == Some(&err) {
                            view.workspace.message = None;
                        }
                        view.open_confirmation(
                            Dialog::ErrorDetail {
                                title: tr!(WINDOW_FAILED_SAVE_FILE).to_owned(),
                                content: err,
                            },
                            window,
                            cx,
                        );
                    } else if let Some(action) = action {
                        // Never close on edits made while the save was in flight.
                        if !view.pending_action_has_edits(&action, cx) {
                            view.apply_pending_dirty_action_now(action, window, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn unsaved_changes_dialog(&self, action: &PendingDirtyAction, cx: &mut Context<Self>) -> Div {
        let dirty_paths: Vec<PathBuf> = match action {
            PendingDirtyAction::CloseFiles { paths, .. } => paths
                .iter()
                .filter(|path| self.file_viewer_ui.is_dirty(path, cx))
                .cloned()
                .collect(),
            PendingDirtyAction::ReloadFile(path) => vec![path.clone()],
            _ => self.file_viewer_ui.dirty_editor_paths(cx),
        };
        let count = dirty_paths.len().max(1);
        let desc = match action {
            PendingDirtyAction::CloseFiles { paths, .. } if paths.len() > 1 => {
                tr_format!(WindowUnsavedCloseTabs, count)
            }
            PendingDirtyAction::CloseFiles { .. } => {
                tr!(WINDOW_FILE_HAS_UNSAVED_CHANGES_SAVE_BEFORE_CLOSING_TAB).to_owned()
            }
            PendingDirtyAction::ReloadFile(_) => {
                tr!(WINDOW_FILE_HAS_UNSAVED_CHANGES_RELOADING_DISK_WILL).to_owned()
            }
            PendingDirtyAction::SwitchRepo(_)
            | PendingDirtyAction::SwitchLinkedWorktree { .. }
            | PendingDirtyAction::SyncWorktree { .. } => {
                tr_format!(WindowUnsavedSwitch, count)
            }
            PendingDirtyAction::MoveWorktree(_) => tr_format!(WorktreeMoveUnsaved, count),
            PendingDirtyAction::CloseWindow => {
                tr_format!(WindowUnsavedClose, count)
            }
            PendingDirtyAction::QuitApp => {
                tr_format!(WindowUnsavedQuit, count)
            }
            PendingDirtyAction::RestartUpdate => {
                tr_format!(WindowUnsavedRestart, count)
            }
        };
        let is_reload = matches!(action, PendingDirtyAction::ReloadFile(_));
        let discard_action = action.clone();
        let save_action = action.clone();
        let listed = dirty_paths
            .iter()
            .take(8)
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>();
        let extra = dirty_paths.len().saturating_sub(listed.len());

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(tr!(COMMON_UNSAVED_CHANGES)))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(rgb(theme().text))
                    .child(desc),
            )
            .when(!listed.is_empty(), |dlg| {
                dlg.child(
                    div()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .bg(rgb(theme().panel))
                        .px(px(10.))
                        .py(px(7.))
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .font_family(history::mono_font())
                        .text_size(px(11.5))
                        .text_color(rgb(theme().muted))
                        .children(listed.into_iter().map(elide))
                        .when(extra > 0, |box_div| {
                            box_div.child(
                                div()
                                    .text_color(rgb(theme().subtle))
                                    .child(tr_format!(WindowMoreFile, extra)),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("unsaved-cancel", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button(
                            "unsaved-discard",
                            if is_reload {
                                tr!(WINDOW_DISCARD_RELOAD)
                            } else {
                                tr!(WINDOW_DISCARD_CONTINUE)
                            },
                            true,
                        )
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.execute_pending_dirty_action(
                                    discard_action.clone(),
                                    false,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .when(!is_reload, |row| {
                        row.child(
                            text_button(
                                "unsaved-save-continue",
                                if count > 1 {
                                    tr!(WINDOW_SAVE_ALL_CONTINUE)
                                } else {
                                    tr!(WINDOW_SAVE_CONTINUE)
                                },
                                true,
                            )
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.execute_pending_dirty_action(
                                        save_action.clone(),
                                        true,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
    }

    pub(super) fn error_detail_dialog(
        &self,
        title: &str,
        content: &str,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let copy_text = content.to_owned();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(title.to_owned()))
            .child(
                div()
                    .id("error-detail-body")
                    .max_h((viewport_height * 0.5).clamp(px(140.), px(360.)))
                    .overflow_y_scroll()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .p(px(10.))
                    .font_family(history::mono_font())
                    .text_size(px(11.5))
                    .line_height(px(17.))
                    .text_color(rgb(theme().text))
                    .child(content.to_owned()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("error-detail-copy", tr!(WINDOW_COPY_DETAILS), false).on_click(
                            cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                                view.notice = Some(tr!(WINDOW_COPIED_CLIPBOARD).to_owned());
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        text_button("error-detail-close", tr!(COMMON_CLOSE), true).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            )
    }

    fn sync_pending_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.workspace.daily.checkout.clone();
        if let Some(Overlay::Dialog(Dialog::BlockedCheckout { request, .. })) = &self.overlay
            && !pending
                .as_ref()
                .is_some_and(|p| std::sync::Arc::ptr_eq(p, request))
        {
            self.dismiss_overlay_after_submit(window, cx);
        }
        if self.overlay.is_none()
            && let Some(request) = pending
            && self.active_worktree() == Some(request.worktree())
        {
            self.open_confirmation(
                Dialog::BlockedCheckout {
                    request,
                    confirm_discard: false,
                    auto_stash: false,
                },
                window,
                cx,
            );
        }
        self.sync_remote_command(window, cx);
        if self.pending_open_new_branch && !self.workspace.daily.branches_loading {
            self.pending_open_new_branch = false;
            if self.overlay.is_none()
                && let Some(snapshot) = self.active_branch_snapshot()
            {
                self.open_branch_form(snapshot, window, cx);
            }
        }
        if self.pending_open_stash_save && !self.workspace.stashes.loading {
            self.pending_open_stash_save = false;
            if self.overlay.is_none() && self.stash_snapshot().is_some() {
                self.open_stash_save(window, cx);
            }
        }
    }

    fn titlebar(&self, cx: &mut Context<Self>) -> Div {
        let selected = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id));
        let active_linked = self
            .workspace
            .active_linked
            .as_ref()
            .filter(|w| Some(w.owner_id) == self.workspace.selected);
        let title = selected.map_or(tr!(WINDOW_SELECT_REPOSITORY), |repo| repo.name.as_str());
        let picker_marker = match active_linked {
            Some(linked) => repository_marker(
                linked
                    .counts
                    .filter(|_| !linked.upstream_is_local && linked.issue.is_none()),
                self.workspace
                    .daily
                    .changes
                    .as_ref()
                    .is_some_and(|s| s.worktree == linked.target)
                    && self.workspace.daily.changes_summary.has_conflicts,
            ),
            None => selected.map_or(RepoMarker::None, repo_marker),
        };
        let has_nested = selected.is_some_and(|repo| {
            self.workspace
                .nested
                .get(&repo.target.id)
                .is_some_and(|n| !n.children.is_empty())
        });
        let writable = self.daily_can_write();
        let active_branch = self.workspace.active_branch();
        let branch = selected.map(|_| {
            let current = active_branch.unwrap_or("—");
            div()
                .id("current-branch")
                .role(Role::Button)
                .aria_label(format!("{} {current}", tr!(WINDOW_LOCAL_BRANCH)))
                .aria_disabled(!writable)
                .when(!writable, |b| b.opacity(0.52))
                .aria_expanded(matches!(
                    self.overlay,
                    Some(Overlay::Menu {
                        kind: MenuKind::Branches,
                        ..
                    })
                ))
                .flex()
                .items_center()
                .gap(px(5.))
                .min_w_0()
                .h(rems(1.75))
                .px(px(8.))
                .max_w(px(280.))
                .rounded(px(6.))
                .child(icon(Icon::Branch, theme().brand))
                .child(elide(current).font_weight(FontWeight::MEDIUM))
                .child(icon(Icon::ChevronDown, theme().subtle))
                .when(writable, |button| {
                    button
                        .tab_index(0)
                        .button_feedback()
                        .focus_visible(|button| button.bg(rgb(theme().hover)))
                        .on_click(cx.listener(|view, event: &gpui::ClickEvent, window, cx| {
                            view.open_branches(event.position(), window, cx);
                        }))
                })
        });

        let action_group: Option<AnyElement> = selected.map(|repo| {
            let repo_id = repo.target.id;
            let fetching = repo.fetching;
            let can_fetch = !fetching && self.repo_git_ready(repo_id);
            let (raw_counts, sync_issue, historical) = self
                .workspace
                .active_sync_counts()
                .unwrap_or((None, None, false));
            let sync_counts = raw_counts.filter(|_| sync_issue.is_none() || historical);
            let behind = sync_counts.map_or(0, |counts| counts.behind);
            let ahead = sync_counts.map_or(0, |counts| counts.ahead);
            let (pull_bg, _, pull_fg) = SyncDirection::Pull.colors();
            let (push_bg, _, push_fg) = SyncDirection::Push.colors();
            let sync_badge = |count, direction: SyncDirection| {
                format_sync_badge_count(count).map(|text| {
                    let (bg, border, fg) = if historical {
                        (theme().warn_bg, theme().warn_border, theme().warning)
                    } else {
                        direction.colors()
                    };
                    (text, bg, border, fg)
                })
            };
            let pull_badge = sync_badge(behind, SyncDirection::Pull);
            let push_badge = sync_badge(ahead, SyncDirection::Push);

            let active_write = self.workspace.active_write(repo_id);
            let pulling =
                active_write.is_some_and(|w| w.kind == githalo::workspace::WriteKind::Pull);
            let pushing =
                active_write.is_some_and(|w| w.kind == githalo::workspace::WriteKind::Push);

            let pull_label: String = if pulling {
                match active_write.and_then(|w| w.percent) {
                    Some(p) => tr_format!(CommonPullP, p),
                    None => tr!(COMMON_PULLING_ACTION).to_owned(),
                }
            } else {
                tr!(COMMON_PULL).to_owned()
            };
            let push_label: String = if pushing {
                match active_write.and_then(|w| w.percent) {
                    Some(p) => tr_format!(CommonPushP, p),
                    None => tr!(COMMON_PUSHING_ACTION).to_owned(),
                }
            } else {
                tr!(COMMON_PUSH).to_owned()
            };

            let pull_tip = format_remote_action_tip(
                RemoteOperation::Pull,
                self.workflow_keys,
                active_branch,
                active_write.filter(|_| pulling),
                behind,
                sync_counts.is_some(),
                historical,
            );

            let push_tip = format_remote_action_tip(
                RemoteOperation::Push,
                self.workflow_keys,
                active_branch,
                active_write.filter(|_| pushing),
                ahead,
                sync_counts.is_some(),
                historical,
            );

            let pull_icon_tint = if pulling {
                Some(pull_fg)
            } else {
                pull_badge.as_ref().map(|badge| badge.3)
            };
            let push_icon_tint = if pushing {
                Some(push_fg)
            } else {
                push_badge.as_ref().map(|badge| badge.3)
            };

            let seg = |id: &'static str,
                       ico: Icon,
                       label: String,
                       tip: String,
                       enabled: bool,
                       active_bg: Option<u32>,
                       text_tint: Option<u32>,
                       icon_tint: Option<u32>,
                       badge: Option<(String, u32, u32, u32)>| {
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(tip.clone())
                    .tooltip(tooltip(tip))
                    .h_full()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .when_some(active_bg, |b, bg| b.bg(rgb(bg)))
                    .text_size(rems(0.76))
                    .when(active_bg.is_some(), |b| b.font_weight(FontWeight::MEDIUM))
                    .text_color(rgb(if let Some(c) = text_tint {
                        c
                    } else if !enabled {
                        theme().subtle
                    } else {
                        theme().text
                    }))
                    .child(icon(
                        ico,
                        if let Some(c) = icon_tint.or(text_tint) {
                            c
                        } else if !enabled {
                            theme().subtle
                        } else {
                            theme().muted
                        },
                    ))
                    .child(label)
                    .children(badge.map(|(text, bg, border, fg)| {
                        div()
                            .flex_shrink_0()
                            .px(px(5.))
                            .py(px(0.5))
                            .rounded(px(999.))
                            .bg(rgb(bg))
                            .border_1()
                            .border_color(rgb(border))
                            .text_size(rems(0.66))
                            .line_height(rems(0.92))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(fg))
                            .child(text)
                    }))
                    .when(enabled, |b| {
                        b.tab_index(0)
                            .selectable_button_feedback(active_bg.is_some())
                    })
            };
            div()
                .flex_shrink_0()
                .h(rems(1.6875))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(theme().border_strong))
                .bg(rgb(theme().card))
                .overflow_hidden()
                .flex()
                .items_center()
                .child(
                    seg(
                        "refresh-current",
                        Icon::Refresh,
                        if fetching {
                            tr!(COMMON_FETCHING_ACTION).to_owned()
                        } else {
                            tr!(WINDOW_FETCH).to_owned()
                        },
                        tr!(WINDOW_FETCH_REMOTE_UPDATES_T).to_owned(),
                        can_fetch,
                        fetching.then_some(theme().brand_bg),
                        fetching.then_some(theme().brand_text),
                        None,
                        None,
                    )
                    .when(can_fetch, |b| {
                        b.on_click(cx.listener(move |view, _, _, cx| {
                            view.dispatch(Action::FetchRepo(repo_id), cx);
                        }))
                    }),
                )
                .child(div().w(px(1.)).h_full().bg(rgb(theme().border_strong)))
                .child(
                    seg(
                        "pull-current",
                        Icon::Download,
                        pull_label,
                        pull_tip,
                        writable,
                        pulling.then_some(pull_bg),
                        pulling.then_some(pull_fg),
                        pull_icon_tint,
                        if pulling { None } else { pull_badge },
                    )
                    .when(writable, |b| {
                        b.on_click(cx.listener(|view, _, window, cx| {
                            view.prepare_remote(RemoteOperation::Pull, window, cx);
                        }))
                    }),
                )
                .child(div().w(px(1.)).h_full().bg(rgb(theme().border_strong)))
                .child(
                    seg(
                        "push-current",
                        Icon::Upload,
                        push_label,
                        push_tip,
                        writable,
                        pushing.then_some(push_bg),
                        pushing.then_some(push_fg),
                        push_icon_tint,
                        if pushing { None } else { push_badge },
                    )
                    .when(writable, |b| {
                        b.on_click(cx.listener(|view, _, window, cx| {
                            view.prepare_remote(RemoteOperation::Push, window, cx);
                        }))
                    }),
                )
                .into_any_element()
        });

        let repo_picker_open = self.toolbar_picker_open(PickerKind::Repositories);
        let more_open = self.toolbar_picker_open(PickerKind::Actions);

        self.titlebar_shell(cx)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    if matches!(view.overlay, Some(Overlay::Toolbar(_))) {
                        view.close_overlay(window, cx);
                    }
                }),
            )
            .gap(px(7.))
            .when(
                self.workspace.ready && self.workspace.repos.is_empty(),
                |r| {
                    r.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(app_mark(21.))
                            .child("GitHalo"),
                    )
                },
            )
            .when(
                !self.workspace.ready || !self.workspace.repos.is_empty(),
                |r| {
                    r.child(
                        div()
                            .id("worktree-picker")
                            .role(Role::Button)
                            .aria_expanded(repo_picker_open)
                            .aria_label(format!("{} {title}", tr!(WINDOW_REPOSITORY)))
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(rems(1.75))
                            .px(px(8.))
                            .min_w(px(96.))
                            .max_w(px(260.))
                            .rounded(px(6.))
                            .selectable_button_feedback(repo_picker_open)
                            .focus_visible(|s| s.bg(rgb(theme().hover)))
                            .child(repository_icon(
                                if has_nested {
                                    Icon::Stack
                                } else {
                                    Icon::RepoBook
                                },
                                theme().muted,
                                picker_marker,
                            ))
                            .when(repo_picker_open, |b| b.bg(rgb(theme().hover)))
                            .child(elide(title).font_weight(FontWeight::MEDIUM))
                            .child(icon(
                                if repo_picker_open {
                                    Icon::ChevronUp
                                } else {
                                    Icon::ChevronDown
                                },
                                theme().subtle,
                            ))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.toggle_toolbar_picker(PickerKind::Repositories, window, cx);
                            })),
                    )
                },
            )
            .when_some(active_linked, |row, linked| {
                let linked_path = abbreviate_home_path(&linked.target.root.to_string_lossy());
                row.child(
                    div()
                        .id("active-linked-wt-pill")
                        .h(rems(1.55))
                        .px(px(7.))
                        .rounded(px(5.))
                        .bg(rgb(theme().brand_bg))
                        .border_1()
                        .border_color(rgb(theme().brand_border))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .max_w(px(210.))
                        .child(icon(Icon::Branch, theme().brand_text))
                        .child(
                            div()
                                .id("active-linked-wt-open")
                                .min_w_0()
                                .cursor_pointer()
                                .text_size(rems(0.73))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme().brand_text))
                                .tooltip(tooltip(linked_path))
                                .child(elide(format!("WT · {}", linked.name)))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.dispatch(Action::ShowPanel(Panel::Worktrees), cx);
                                    view.refresh_app_menus(cx);
                                })),
                        )
                        .child(
                            icon_button(
                                "exit-linked-wt",
                                Icon::Close,
                                tr!(WINDOW_RETURN_MAIN_REPOSITORY),
                            )
                            .size(px(16.))
                            .on_click(cx.listener(
                                |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.select_linked_worktree(None, false, window, cx);
                                },
                            )),
                        ),
                )
            })
            .children(selected.map(|_| vertical_rule()))
            .children(branch)
            .child(self.titlebar_drag_region())
            .children(action_group)
            .child(
                icon_button("more-actions", Icon::More, toolbar::more_actions_tooltip())
                    .aria_expanded(more_open)
                    .relative()
                    .when(self.has_update_notice(), |button| {
                        button
                            .aria_description(tr!(WINDOW_SOFTWARE_UPDATE_MORE_ACTIONS))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(3.))
                                    .right(px(3.))
                                    .size(px(5.))
                                    .rounded_full()
                                    .bg(rgb(theme().brand)),
                            )
                    })
                    .when(more_open, |b| b.bg(rgb(theme().hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.toggle_toolbar_picker(PickerKind::Actions, window, cx);
                    })),
            )
    }

    fn first_workspace(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        div()
            .id("welcome-workspace")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(rems(1.0))
            .bg(rgb(theme().panel))
            .p(rems(1.5))
            .drag_over::<gpui::ExternalPaths>(|s, _, _, _| s.bg(rgb(theme().brand_bg)))
            .on_drop::<gpui::ExternalPaths>(cx.listener(|v, paths: &gpui::ExternalPaths, _, cx| {
                v.drop_external_paths(paths, None, cx)
            }))
            .child(app_mark(76.))
            .child(
                div()
                    .text_size(rems(1.75))
                    .line_height(rems(2.2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!(WINDOW_OPEN_FIRST_REPOSITORY)),
            )
            .when(matches!(self.git_probe_cache, Some(Err(_))), |panel| {
                panel.child(
                    div()
                        .text_color(rgb(theme().warning))
                        .child(tr!(WORKFLOW_GIT_UNAVAILABLE)),
                )
            })
            .child(
                div()
                    .text_color(rgb(theme().muted))
                    .child(tr!(WINDOW_DROP_LOCAL_REPOSITORY_FOLDER_HERE_OR_CHOOSE)),
            )
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .gap(px(10.))
                    .child(
                        icon_text_button(
                            "welcome-add",
                            Icon::Folder,
                            tr!(WINDOW_ADD_LOCAL_REPOSITORY_ACTION),
                            true,
                            true,
                        )
                        .h(rems(2.2))
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.select_path(overlay::PathOperation::Add(None), w, cx)
                        })),
                    )
                    .child(
                        icon_text_button(
                            "welcome-clone",
                            Icon::Download,
                            tr!(WINDOW_CLONE_REPOSITORY_ACTION),
                            false,
                            self.can_create_repo(),
                        )
                        .h(rems(2.2))
                        .when(self.can_create_repo(), |b| {
                            b.on_click(cx.listener(|v, _, w, cx| v.open_clone_dialog(None, w, cx)))
                        }),
                    ),
            )
            .child(
                div()
                    .id("welcome-init")
                    .role(Role::Button)
                    .aria_label(tr!(WINDOW_INITIALIZE_REPOSITORY))
                    .aria_disabled(!self.can_create_repo())
                    .px(px(8.))
                    .py(px(4.))
                    .text_color(rgb(theme().brand_text))
                    .rounded(px(4.))
                    .child(tr!(WINDOW_INITIALIZE_NEW_REPOSITORY_ACTION))
                    .when(!self.can_create_repo(), |b| b.opacity(0.52))
                    .when(self.can_create_repo(), |b| {
                        b.tab_index(0)
                            .selectable_button_feedback(true)
                            .focus_visible(|b| b.bg(rgb(theme().brand_bg)))
                            .on_click(cx.listener(|v, _, w, cx| v.open_init_dialog(None, w, cx)))
                    }),
            )
    }

    fn main_content_width(&self, viewport: Pixels) -> Pixels {
        if self.sidebar_visible && viewport >= px(1080. * self.ui_scale as f32 / 100.) {
            viewport - self.sidebar_width_for(viewport) - SPLITTER_THICKNESS
        } else {
            viewport
        }
    }

    fn sidebar_width_for(&self, viewport: Pixels) -> Pixels {
        let scale = self.ui_scale as f32 / 100.;
        let default_min = px(sidebar::DEFAULT_SIDEBAR_MIN_WIDTH * scale);
        let default_max = px(352. * scale);
        let width = self
            .sidebar_width
            .unwrap_or_else(|| (viewport * 0.225).clamp(default_min, default_max));
        self.clamp_sidebar_width(width, viewport)
    }

    fn clamp_sidebar_width(&self, width: Pixels, viewport: Pixels) -> Pixels {
        let scale = self.ui_scale as f32 / 100.;
        let min_w = px(216. * scale);
        let max = (viewport * 0.36).clamp(min_w, px(400. * scale));
        width.clamp(min_w, max)
    }

    fn finish_panel_resizes(&mut self, cx: &mut Context<Self>) {
        self.file_viewer_ui.filter_drag = None;
        let resized = [
            self.sidebar_drag.take().is_some(),
            self.files_sidebar_drag.take().is_some(),
            self.branches_ui.drag.take().is_some(),
            self.branches_drawer_drag.take().is_some(),
            self.working_files_drag.take().is_some(),
            self.working_column_drag.take().is_some(),
            self.working_journal_drag.take().is_some(),
            self.daily_ui.draft_drag.take().is_some(),
            self.multi_commit_details_drag.take().is_some(),
            self.commit_details_bottom_drag.take().is_some(),
            self.history_details.preview.finish_drag(),
            self.file_viewer_ui.markdown_split_drag.take().is_some(),
        ];
        if resized.contains(&true) {
            self.save_preferences();
        }
        self.finish_commit_details_split(cx);
    }

    fn sash(&self, width: Pixels, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        vertical_splitter("repository-sidebar-splitter", tr!(COMMON_REPOSITORIES)).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                view.sidebar_drag = Some((event.position.x, width));
                cx.stop_propagation();
            }),
        )
    }

    fn remote_progress_banner(&self) -> Option<gpui::AnyElement> {
        let id = self.workspace.selected?;
        let active = self.workspace.active_write(id)?;
        if !matches!(
            active.kind,
            githalo::workspace::WriteKind::Pull
                | githalo::workspace::WriteKind::Push
                | githalo::workspace::WriteKind::Sync
        ) {
            return None;
        }
        let is_pull = active.kind == githalo::workspace::WriteKind::Pull;
        let syncing = active.kind == githalo::workspace::WriteKind::Sync;
        let (bg, border, accent, track_bg, ico) = if syncing {
            (
                theme().brand_bg,
                theme().brand_border,
                theme().brand_text,
                theme().card,
                Icon::Refresh,
            )
        } else {
            let (direction, icon) = if is_pull {
                (SyncDirection::Pull, Icon::Download)
            } else {
                (SyncDirection::Push, Icon::Upload)
            };
            let (bg, border, accent) = direction.colors();
            (bg, border, accent, theme().card, icon)
        };
        let detail = active.progress.as_deref().unwrap_or_else(|| {
            if syncing {
                tr!(SYNC_PROGRESS)
            } else if is_pull {
                tr!(COMMON_CONNECTING_REMOTE_ACTION)
            } else {
                tr!(COMMON_CONNECTING_REMOTE_ACTION_REMOTE)
            }
        });
        let pct = active.percent;

        Some(
            div()
                .id("remote-progress-banner")
                .h(rems(1.75))
                .flex_shrink_0()
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(rgb(bg))
                .border_t_1()
                .border_color(rgb(border))
                .text_size(rems(0.74))
                .child(div().size(px(6.5)).rounded(px(999.)).bg(rgb(accent)))
                .child(icon(ico, accent))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(accent))
                        .child(active.label.clone()),
                )
                .child(
                    div()
                        .text_color(rgb(theme().muted))
                        .min_w_0()
                        .flex_1()
                        .child(elide(detail.to_owned())),
                )
                .child(if let Some(p) = pct {
                    let fill_w = (f32::from(p.min(100)) / 100.0) * 132.0;
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .w(px(132.))
                                .h(px(5.))
                                .rounded(px(999.))
                                .bg(rgb(track_bg))
                                .border_1()
                                .border_color(rgb(border))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(fill_w.max(4.)))
                                        .h_full()
                                        .rounded(px(999.))
                                        .bg(rgb(accent)),
                                ),
                        )
                        .child(
                            div()
                                .w(px(32.))
                                .text_align(gpui::TextAlign::Right)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(accent))
                                .child(format!("{p}%")),
                        )
                        .into_any_element()
                } else {
                    div()
                        .flex_shrink_0()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(999.))
                        .bg(rgb(track_bg))
                        .border_1()
                        .border_color(rgb(border))
                        .text_size(rems(0.68))
                        .text_color(rgb(accent))
                        .child(tr!(WINDOW_PROGRESS_ACTION))
                        .into_any_element()
                })
                .into_any_element(),
        )
    }

    fn git_diagnostic_pill(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.git_diagnostics.is_empty() {
            return None;
        }
        let (label, foreground, background) = if self.git_diagnostics.iter().any(|d| d.error) {
            (tr!(GIT_DIAGNOSTIC_ERRORS), theme().error, theme().danger_bg)
        } else {
            (
                tr!(GIT_DIAGNOSTIC_WARNINGS),
                theme().warning,
                theme().warn_bg,
            )
        };
        Some(
            div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .gap(px(4.))
                .child(
                    div()
                        .id("git-diagnostics")
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(label)
                        .rounded(px(4.))
                        .px(px(8.))
                        .py(px(2.))
                        .bg(rgb(background))
                        .text_color(rgb(foreground))
                        .button_feedback()
                        .child(format!("{label} ({})", self.git_diagnostics.len()))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            let content = view
                                .git_diagnostics
                                .iter()
                                .map(|d| d.detail.as_str())
                                .collect::<Vec<_>>()
                                .join("\n\n");
                            view.open_confirmation(
                                Dialog::ErrorDetail {
                                    title: label.into(),
                                    content,
                                },
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    icon_button("clear-git-diagnostics", Icon::Close, tr!(WINDOW_DISMISS))
                        .size(px(18.))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.git_diagnostics.clear();
                            cx.notify();
                        })),
                ),
        )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.workspace.daily;
        let active_write = self
            .workspace
            .selected
            .and_then(|id| self.workspace.active_write(id));
        let running = active_write.is_some();
        let active_msg = active_write.map(|active| match active.progress.as_deref() {
            Some(detail) => format!("{} · {detail}", active.label),
            None => active.label.clone(),
        });
        let active_color = active_write.map_or(theme().brand_text, |active| match active.kind {
            githalo::workspace::WriteKind::Pull => SyncDirection::Pull.colors().2,
            githalo::workspace::WriteKind::Push => SyncDirection::Push.colors().2,
            _ => theme().brand_text,
        });
        let message: Option<(String, u32, bool, bool)> = if let Some(text) = active_msg {
            Some((text, active_color, false, false))
        } else if let Some(error) = &state.error {
            Some((error.clone(), theme().error, true, true))
        } else if let Some(notice) = &self.notice {
            Some((notice.clone(), theme().warning, true, false))
        } else if let Some(notice) = &state.notice {
            Some((notice.clone(), theme().muted, true, false))
        } else {
            self.workspace
                .message
                .clone()
                .map(|message| (message, theme().warning, true, false))
        };

        let bar = div()
            .h(rems(1.625))
            .flex_shrink_0()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_t_1()
            .border_color(rgb(theme().border))
            .bg(rgb(theme().chrome))
            .text_size(rems(0.72))
            .text_color(rgb(theme().subtle))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(div().size(px(6.)).rounded(px(999.)).bg(rgb(if running {
                        active_color
                    } else if state.error.is_some() {
                        theme().error
                    } else {
                        theme().brand
                    })))
                    .child(if let Some(active) = active_write {
                        match active.kind {
                            githalo::workspace::WriteKind::Pull => tr!(WINDOW_PULLING),
                            githalo::workspace::WriteKind::Sync => tr!(SYNC_PROGRESS),
                            githalo::workspace::WriteKind::Push => tr!(WINDOW_PUSHING),
                            githalo::workspace::WriteKind::Commit => tr!(WINDOW_COMMITTING),
                            githalo::workspace::WriteKind::Index
                            | githalo::workspace::WriteKind::Other => tr!(WINDOW_BUSY),
                        }
                    } else if state.error.is_some() {
                        tr!(GIT_DIAGNOSTIC_ERROR)
                    } else {
                        tr!(WINDOW_READY)
                    }),
            )
            .child(self.hovered_hint_bar.clone())
            .children(self.git_diagnostic_pill(cx))
            .children(message.map(|(message, color, dismissible, is_error)| {
                // Keep full Git diagnostics off the status bar and hover layout.
                let first_line: String = message
                    .chars()
                    .take_while(|c| !matches!(c, '\r' | '\n'))
                    .take(180)
                    .collect();
                let detail_title = if is_error {
                    tr!(WINDOW_ERROR_DETAILS).to_owned()
                } else {
                    tr!(WINDOW_MESSAGE_DETAILS).to_owned()
                };
                div()
                    .min_w_0()
                    .max_w(px(620.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(rgb(color))
                    .child(
                        div()
                            .id("workspace-message")
                            .role(Role::Status)
                            .aria_label(first_line.clone())
                            .min_w_0()
                            .flex_1()
                            .cursor_pointer()
                            .button_feedback_for(ButtonTone::Link)
                            .tooltip(tooltip(tr_format!(WindowFirstLine, first_line)))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_confirmation(
                                    Dialog::ErrorDetail {
                                        title: detail_title.clone(),
                                        content: message.clone(),
                                    },
                                    window,
                                    cx,
                                );
                            }))
                            .child(elide(first_line)),
                    )
                    .when(dismissible, |bar| {
                        bar.child(
                            icon_button("clear-message", Icon::Close, tr!(WINDOW_DISMISS))
                                .size(px(18.))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.notice = None;
                                    view.dispatch(Action::ClearMessage, cx);
                                })),
                        )
                    })
            }));
        #[cfg(windows)]
        let bar = bar.children(self.git_update_pill(cx));
        bar.children(self.render_status_bar_update_pill(cx))
    }
}

fn checked_option(on: bool, label: &str) -> String {
    format!("{} {label}", if on { "✓" } else { "  " })
}

fn home_prefix() -> Option<&'static str> {
    static HOME_PREFIX: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOME_PREFIX
        .get_or_init(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| h.trim_end_matches('/').to_owned())
                .filter(|h| !h.is_empty())
        })
        .as_deref()
}

pub(super) fn abbreviate_home_path(raw: &str) -> String {
    let path = githalo::platform::display_path(std::path::Path::new(raw));
    let raw = path.to_string_lossy();
    let raw = raw.as_ref();
    if let Some(home) = home_prefix()
        && let Some(rest) = raw.strip_prefix(home)
    {
        if rest.is_empty() {
            return "~".to_owned();
        }
        if rest.starts_with('/') {
            return format!("~{rest}");
        }
    }
    raw.to_owned()
}

impl Render for DesktopView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _timer =
            githalo::git::performance::Timer::start(githalo::git::performance::Metric::Render);
        #[cfg(target_os = "linux")]
        self.linux_window.update(window, cx);
        self.images.begin_frame(window, cx);
        self.sync_git_access(cx);
        self.sync_sidebar_board_cache(cx);
        self.sync_container_discovery_dialog(window, cx);
        self.sync_pending_dialogs(window, cx);
        self.ensure_project_file_editors(window, cx);
        self.ensure_custom_tab_editors(cx);
        self.ensure_branches_loaded_if_visible(cx);
        let fallback_path = self
            .active_worktree()
            .map(|target| abbreviate_home_path(&target.root.to_string_lossy()));
        self.hovered_hint_bar.update(cx, |bar, cx| {
            bar.set_fallback(fallback_path, cx);
            bar.sync_project_hint(&self.workspace, cx);
        });
        let viewport = window.viewport_size().width;
        let viewport_height = window.viewport_size().height;
        let sidebar_counts = self.sidebar_badge_counts();
        let root = div()
            .id("main-window")
            .key_context(if self.workflow_keys {
                "GitClient WorkflowKeys"
            } else {
                "GitClient"
            })
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme().chrome))
            .text_color(rgb(theme().text))
            .text_size(rems(0.8125))
            .line_height(rems(1.22))
            .on_action(cx.listener(|view, _: &Dismiss, window, cx| {
                if view.dismiss_cross_flyout(window, cx) {
                    return;
                }
                if view.close_submenu(window, cx) {
                    return;
                }
                if view.popup_menu_visible {
                    view.close_popup_menu(cx);
                    view.focus.focus(window, cx);
                } else if view.overlay.is_some() {
                    if !view.cancel_admin_removal(cx) {
                        view.close_overlay(window, cx);
                    }
                } else if view
                    .file_viewer_ui
                    .tree_filter
                    .focus_handle(cx)
                    .is_focused(window)
                {
                    view.dismiss_search(&view.file_viewer_ui.tree_filter, window, cx);
                } else if view.repo_tabs.drawer {
                    view.toggle_library(cx);
                } else if view.fullscreen_diff.is_some() {
                    view.exit_fullscreen_diff(window, cx);
                } else if view.working_filter.focus_handle(cx).is_focused(window) {
                    view.dismiss_search(&view.working_filter, window, cx);
                } else if view.repo_filter.focus_handle(cx).is_focused(window) {
                    view.dismiss_search(&view.repo_filter, window, cx);
                } else if view.branches_ui.search.focus_handle(cx).is_focused(window) {
                    view.dismiss_search(&view.branches_ui.search, window, cx);
                } else if view.history_search().focus_handle(cx).is_focused(window) {
                    view.dismiss_search(view.history_search(), window, cx);
                } else if view.dismiss_group_inspection(cx) {
                    view.focus.focus(window, cx);
                } else if !view.working_patch_open()
                    && view.history_details.docked_diff_visible.get()
                    && view.workspace.selected_file.is_some()
                {
                    view.close_diff(cx);
                    view.log_focus.focus(window, cx);
                } else if view.compact_history_details
                    && !view.task_workspace_active
                    && view.workspace.active_project_file.is_none()
                    && !view.commit_diff_expanded
                    && view.custom_tabs.active_id.is_none()
                    && view.main_content_width(window.viewport_size().width)
                        < px(680. * view.ui_scale as f32 / 100.)
                {
                    view.compact_history_details = false;
                    cx.notify();
                } else if view.dismiss_editor_bars(window, cx) {
                    // Closed find/replace or go-to-line bar inside the active code editor.
                } else if let Some(active_id) = view.custom_tabs.active_id {
                    view.custom_tabs.close(active_id);
                    cx.notify();
                } else if view.working_group().is_some()
                    && view.working_focus.contains_focused(window, cx)
                {
                    view.clear_working_group(cx);
                } else if view.working_patch_open()
                    && view.daily_ui.compact_composer_open
                    && !view.graph_worktree
                    && window.viewport_size().height < px(600. * view.ui_scale as f32 / 100.)
                {
                    view.daily_ui.compact_composer_open = false;
                    view.focus.focus(window, cx);
                    cx.notify();
                } else if view.graph_worktree && view.working_patch_open() {
                    view.show_repo_view(Panel::Repositories, cx);
                    view.log_focus.focus(window, cx);
                } else if view.working_patch_open() {
                    view.task_workspace_active = false;
                    view.dispatch_daily(DailyAction::CloseChange, cx);
                } else if view.stash_patch_open() {
                    view.close_stash_patch(cx);
                } else if view.shelf_patch_open() {
                    view.close_shelf_patch(cx);
                } else if view.commit_diff_expanded && view.workspace.selected_file.is_some() {
                    view.commit_diff_expanded = false;
                    cx.notify();
                } else if !view.history_search().read(cx).text().is_empty() {
                    view.history_search()
                        .update(cx, |search, cx| search.clear(window, cx));
                } else if view.workspace.selected_file.is_some() {
                    view.close_diff(cx);
                } else if view.workspace.selected_commits.len() > 1
                    && let Some(primary) = view
                        .workspace
                        .selected_commit
                        .clone()
                        .or_else(|| view.workspace.selected_commits.first().cloned())
                {
                    view.dispatch(Action::SelectCommit(primary), cx);
                }
            }))
            .on_action(cx.listener(|view, _: &FocusNext, window, cx| {
                view.advance_focus(false, window, cx);
            }))
            .on_action(cx.listener(|view, _: &FocusPrevious, window, cx| {
                view.advance_focus(true, window, cx);
            }))
            .on_action(cx.listener(|view, _: &ShowSelectedDiff, _, cx| {
                if view.overlay.is_none() {
                    view.trigger_selected_change_show_diff(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &EditSelectedSource, window, cx| {
                if view.overlay.is_none() {
                    view.trigger_selected_change_edit_source(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &DiffCopy, window, cx| {
                if view.overlay.is_none() && view.diff_keys_focused(window) {
                    view.try_copy_diff_selection(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &DiffSelectAll, window, cx| {
                if view.overlay.is_none() && view.diff_keys_focused(window) {
                    view.try_select_all_diff(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &OpenCommandPalette, window, cx| {
                view.open_toolbar_picker(PickerKind::Actions, window, cx);
            }))
            .on_action(cx.listener(|view, _: &OpenCommit, window, cx| {
                if view.overlay.is_none() && view.active_git_ready() {
                    view.open_commit_dialog(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &Quit, window, cx| {
                view.request_quit_app(window, cx);
            }))
            .on_action(cx.listener(|view, _: &TriggerPull, window, cx| {
                if view.overlay.is_none() && view.active_git_ready() {
                    view.prepare_remote(RemoteOperation::Pull, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &TriggerPush, window, cx| {
                if view.overlay.is_none() && view.active_git_ready() {
                    view.prepare_remote(RemoteOperation::Push, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &FocusSearch, window, cx| {
                if view.overlay.is_none() {
                    view.history_search().focus_handle(cx).focus(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleBranches, _, cx| {
                if view.overlay.is_none() {
                    view.toggle_branches_panel(cx);
                    view.refresh_app_menus(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &SaveFile, window, cx| {
                if view.overlay.is_none() {
                    view.save_active_project_file(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleMarkdownPreview, window, cx| {
                if view.overlay.is_none() {
                    view.toggle_markdown_preview(window, cx);
                }
            }));
        let root = self.attach_workflow_actions(root, cx);
        let root = self
            .attach_menu_actions(root, cx)
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, cx| {
                    #[cfg(target_os = "linux")]
                    view.linux_window.handle_drag(event, window);
                    if event.pressed_button != Some(MouseButton::Left) {
                        view.finish_panel_resizes(cx);
                        return;
                    }
                    if let Some((origin, width)) = view.sidebar_drag {
                        let requested = width + event.position.x - origin;
                        view.sidebar_width =
                            Some(view.clamp_sidebar_width(requested, window.viewport_size().width));
                        cx.notify();
                    } else if let Some((origin, width)) = view.files_sidebar_drag {
                        let project = view.main_content_width(window.viewport_size().width);
                        let requested = width + event.position.x - origin;
                        view.files_sidebar_width =
                            Some(view.clamp_files_sidebar_width(requested, project));
                        cx.notify();
                    } else if let Some((origin, width)) = view.branches_ui.drag {
                        view.branches_ui.width = Some(width + event.position.x - origin);
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.branches_drawer_drag {
                        let next =
                            (start_h + origin_y - event.position.y).clamp(px(140.), px(460.));
                        view.branches_drawer_height = next;
                        cx.notify();
                    } else if let Some(drag) = view.working_column_drag {
                        drag.resize(view, event.position.x);
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.working_files_drag {
                        view.working_files_height =
                            (start_h + event.position.y - origin_y).clamp(px(160.), px(900.));
                        cx.notify();
                    } else if let Some((origin_y, start_h, limits)) = &view.working_journal_drag {
                        let next = *start_h + *origin_y - event.position.y;
                        view.working_journal_height =
                            Some(next.clamp(*limits.start(), *limits.end()));
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.daily_ui.draft_drag {
                        let next = (start_h + origin_y - event.position.y).clamp(px(64.), px(260.));
                        view.daily_ui.draft_height = next;
                        view.sync_commit_draft_height(cx);
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.multi_commit_details_drag {
                        let next =
                            (start_h + origin_y - event.position.y).clamp(px(120.), px(520.));
                        view.multi_commit_details_height = next;
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.commit_details_bottom_drag {
                        let max_h =
                            (window.viewport_size().height - px(220.)).clamp(px(200.), px(640.));
                        let next = (start_h + origin_y - event.position.y).clamp(px(180.), max_h);
                        view.commit_details_bottom_height = next;
                        cx.notify();
                    } else if view.commit_details_right_drag.is_some() {
                        view.move_commit_details_split(event, window, cx);
                    } else if view.history_details.preview.move_sash(event) {
                        cx.notify();
                    } else if let Some((side, origin, start)) = view.file_viewer_ui.filter_drag {
                        if side {
                            view.file_viewer_ui.filter_width =
                                (start + origin - event.position.x).clamp(px(260.), px(640.));
                        } else {
                            view.file_viewer_ui.filter_height =
                                (start + origin - event.position.y).clamp(px(90.), px(750.));
                        }
                        cx.notify();
                    } else if let Some((origin, start_w, limits)) =
                        &view.file_viewer_ui.markdown_split_drag
                    {
                        let requested = *start_w + event.position.x - *origin;
                        view.file_viewer_ui.markdown_editor_width =
                            Some(requested.clamp(*limits.start(), *limits.end()));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if view.popup_menu_visible {
                        view.close_popup_menu(cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_panel_resizes(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_panel_resizes(cx);
                }),
            );
        let root = if let Some(source) = self.fullscreen_diff {
            root.child(self.render_fullscreen_diff(source, viewport, cx))
        } else {
            root.children(self.application_bar(cx))
                .when(!cfg!(windows) || self.show_workflow_toolbar, |root| {
                    root.child(if cfg!(windows) {
                        self.workflow_toolbar(viewport, cx)
                    } else {
                        self.titlebar(cx)
                    })
                })
                .children(self.remote_progress_banner())
                .child(if self.workspace.ready && self.workspace.repos.is_empty() {
                    self.first_workspace(cx).into_any_element()
                } else {
                    self.navigation(
                        viewport,
                        viewport_height
                            - px(if cfg!(windows) {
                                let scale = self.ui_scale as f32 / 100.;
                                let toolbar_height = if self.show_workflow_toolbar {
                                    Self::workflow_toolbar_height(viewport, scale)
                                } else {
                                    0.
                                };
                                f32::from(workflow::APPLICATION_BAR_HEIGHT) + toolbar_height
                                    - 16. * toolbar::TITLEBAR_HEIGHT * scale
                            } else {
                                0.
                            }),
                        sidebar_counts,
                        cx,
                    )
                    .into_any_element()
                })
                .child(self.status_bar(cx))
        };
        #[cfg(target_os = "linux")]
        let root = self.linux_window.with_resize_handles(root);
        root.children(self.render_overlay(window, cx))
    }
}

fn format_sync_badge_count(count: u64) -> Option<String> {
    match count {
        0 => None,
        1..=999 => Some(count.to_string()),
        _ => Some("999+".to_owned()),
    }
}

fn format_remote_action_tip(
    op: RemoteOperation,
    workflow_keys: bool,
    active_branch: Option<&str>,
    active_write: Option<&githalo::workspace::ActiveWrite>,
    count: u64,
    has_sync_counts: bool,
    historical: bool,
) -> String {
    if let Some(write) = active_write {
        return match write.progress.as_deref() {
            Some(detail) => format!("{} · {detail}", write.label),
            None => write.label.clone(),
        };
    }
    let branch_suffix = active_branch
        .filter(|b| !b.is_empty() && *b != "—")
        .map(|b| format!(" {b}"))
        .unwrap_or_default();
    let (base, shortcut, count_label, synced) = match op {
        RemoteOperation::Sync(order) => {
            return format!("{}{} · {}", tr!(SYNC_TITLE), branch_suffix, order.label());
        }
        RemoteOperation::Pull => (
            tr!(WINDOW_PULL_CURRENT_BRANCH),
            commands::Command::Pull.hint(workflow_keys),
            tr!(WINDOW_PULL),
            tr!(WINDOW_UP_DATE),
        ),
        RemoteOperation::Push => (
            tr!(WINDOW_PUSH_CURRENT_BRANCH),
            commands::Command::Push.hint(workflow_keys),
            tr!(WINDOW_PUSH),
            tr!(WINDOW_NOTHING_PUSH),
        ),
    };
    let head = format!("{base}{branch_suffix} ({shortcut})");
    if count > 0 && historical {
        tr_format!(WindowCached, head, count, count_label)
    } else if count > 0 {
        tr_format!(WindowHeadCountCountLabel, head, count, count_label)
    } else if has_sync_counts && !historical {
        format!("{head} · {synced}")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        WindowCloseAction, format_sync_badge_count, should_reload_on_window_activation,
        window_close_action,
    };

    #[test]
    fn close_exits_fullscreen_diff_before_asking_about_edits() {
        assert_eq!(
            window_close_action(false, true, || panic!("must leave the diff first")),
            WindowCloseAction::ExitFullscreenDiff,
        );
        assert_eq!(
            window_close_action(false, false, || true),
            WindowCloseAction::ConfirmUnsaved,
        );
    }

    #[test]
    fn clean_and_confirmed_closes_use_the_same_platform_exit_path() {
        #[cfg(target_os = "macos")]
        let expected = WindowCloseAction::QuitApp;
        #[cfg(not(target_os = "macos"))]
        let expected = WindowCloseAction::CloseWindow;
        assert_eq!(window_close_action(false, false, || false), expected);
        assert_eq!(
            window_close_action(true, false, || panic!("already confirmed")),
            expected,
        );
    }

    #[test]
    fn sync_badge_hides_zero_and_caps_large_counts() {
        assert_eq!(format_sync_badge_count(0), None);
        assert_eq!(format_sync_badge_count(1).as_deref(), Some("1"));
        assert_eq!(format_sync_badge_count(999).as_deref(), Some("999"));
        assert_eq!(format_sync_badge_count(1000).as_deref(), Some("999+"));
    }

    #[test]
    fn window_activation_reload_respects_suppression_and_cooldown() {
        let base = Instant::now();
        let after_cooldown = base + Duration::from_secs(5);

        assert!(!should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            None,
            true,
            false,
        ));
        assert!(!should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            None,
            false,
            true,
        ));
        assert!(!should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            Some(after_cooldown + Duration::from_millis(500)),
            false,
            false,
        ));
        assert!(!should_reload_on_window_activation(
            base + Duration::from_secs(2),
            Some(base),
            None,
            false,
            false,
        ));
        assert!(should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            Some(after_cooldown - Duration::from_millis(1)),
            false,
            false,
        ));
        assert!(should_reload_on_window_activation(
            after_cooldown,
            None,
            None,
            false,
            false,
        ));
    }
}
