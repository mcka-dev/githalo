pub(super) use super::accent::theme;
pub(super) use super::scrollbar::Scrollable;
use githalo::workspace::RepoRow;
use githalo::worktree::SyncCounts;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Div, ElementId, FontWeight, Hsla, PathBuilder,
    Pixels, Point, Role, SharedString, Stateful, Window, canvas, div, point, prelude::*, px, rems,
    rgb, size,
};

/// Uniform list item bounds are in unscrolled coordinates.
pub(super) fn row_menu_anchor(
    scroll: &gpui::UniformListScrollHandle,
    index: usize,
) -> Point<Pixels> {
    let state = scroll.0.borrow();
    let base = &state.base_handle;
    let bounds = base.bounds();
    let y = base
        .bounds_for_item(index)
        .map_or(bounds.top(), |row| row.bottom() + base.offset().y);
    point(
        bounds.left() + px(12.),
        y.clamp(bounds.top(), bounds.bottom()),
    )
}

/// Keep keyboard invocation local to the focused control, including Tab-focused rows.
pub(super) trait ContextMenuExt: InteractiveElement + ParentElement + Sized {
    fn on_menu_key(self, open: impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static) -> Self {
        let anchor = std::rc::Rc::new(std::cell::Cell::new(Point::default()));
        let painted = anchor.clone();
        self.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, _, _| {
                    painted.set(bounds.bottom_left() + point(px(8.), px(0.)));
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_action(move |_: &super::workflow::FilePopup, window, cx| {
            cx.stop_propagation();
            open(&anchor.get(), window, cx);
        })
    }

    fn on_context_menu(
        self,
        open: impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        let open = std::rc::Rc::new(open);
        let keyboard = open.clone();
        self.on_menu_key(move |position, w, cx| keyboard(position, w, cx))
            .on_mouse_down(gpui::MouseButton::Right, move |event, w, cx| {
                open(&event.position, w, cx);
            })
    }
}

impl ContextMenuExt for Div {}
impl ContextMenuExt for Stateful<Div> {}

/// 完整语义化主题调色板，覆盖深色（冷石板暗色）与浅色（冷白石板）双套视觉体系。
#[derive(Clone, Copy)]
pub(super) struct ThemePalette {
    // 五级表面层级与边框
    pub chrome: u32,
    pub rail_bg: u32,
    pub sidebar_bg: u32,
    pub panel: u32,
    pub card: u32,
    pub popup: u32,
    pub border: u32,
    pub border_strong: u32,

    // 排版文字
    pub text: u32,
    pub muted: u32,
    pub subtle: u32,
    pub ignored_fg: u32,
    pub ignored_bg: u32,

    // 悬停与选中态
    pub hover: u32,
    pub select_soft: u32,
    pub active: u32,
    pub active_border: u32,

    pub button_hover: u32,
    pub button_pressed: u32,
    pub button_hover_border: u32,
    pub button_pressed_border: u32,
    pub selected_button_hover: u32,
    pub selected_button_pressed: u32,
    pub selected_button_text: u32,

    // 品牌青绿强调色
    pub brand: u32,
    pub brand_text: u32,
    pub brand_bg: u32,
    pub brand_border: u32,

    // 主操作按钮
    pub primary_bg: u32,
    pub primary_hover: u32,
    pub primary_pressed: u32,
    pub primary_border: u32,
    pub primary_text: u32,

    // 语义状态与引用色
    pub link: u32,
    pub accent_bg: u32,
    pub accent_border: u32,

    pub success: u32,
    pub success_bg: u32,
    pub success_border: u32,

    pub remote_bg: u32,
    pub remote_border: u32,
    pub remote_text: u32,

    pub warning: u32,
    pub warn_bg: u32,
    pub warn_border: u32,

    pub error: u32,
    pub danger_bg: u32,
    pub danger_border: u32,
    pub danger_hover: u32,
    pub danger_pressed: u32,
    pub danger_button_text: u32,

    // 浮层遮罩与阴影 (RGBA)
    pub backdrop_rgba: u32,
    pub shadow_rgba: u32,

    // Diff 专属色板（左右对比 / 统一视图 / 编辑器 Hunk 弹窗 —— Rebased 现代三色体系）
    pub diff_hunk_bg: u32,
    pub diff_gutter_bg: u32,
    pub diff_modified_bg: u32,
    pub diff_modified_word_bg: u32,
    pub diff_modified_border: u32,
    pub diff_modified_gutter_bg: u32,
    pub diff_removed_bg: u32,
    pub diff_removed_fg: u32,
    pub diff_removed_word_bg: u32,
    pub diff_removed_border: u32,
    pub diff_removed_gutter_bg: u32,
    pub diff_added_bg: u32,
    pub diff_added_fg: u32,
    pub diff_added_word_bg: u32,
    pub diff_added_border: u32,
    pub diff_added_gutter_bg: u32,
    pub diff_empty_bg: u32,
    pub diff_ruler_modified: u32,
    pub diff_ruler_added: u32,
    pub diff_ruler_removed: u32,

    // 一体化代码编辑器与文本选区
    pub editor_chrome_bg: u32,
    pub editor_gutter_bg: u32,
    pub editor_gutter_border: u32,
    pub editor_line_num: u32,
    pub editor_current_line_bg: u32,
    pub editor_selection_bg: u32,
    pub editor_selection_fg: u32,
    pub editor_bookmark_color: u32,
    pub editor_bookmark_gutter_bg: u32,
    pub editor_match_bg: u32,
    pub editor_match_active_bg: u32,
    pub editor_git_added: u32,
    pub editor_git_modified: u32,
    pub editor_git_deleted: u32,
    pub editor_blame_divider_rgba: u32,
    pub editor_blame_author: u32,
    pub editor_blame_palette: [u32; 6],
    pub scrollbar_thumb_rgba: u32,
    pub code_whitespace_rgba: u32,
    pub code_trailing_ws_rgba: u32,

    // 提交图谱与作者头像
    pub graph_colors: [u32; 8],
    pub graph_unpushed: u32,
    pub avatar_palette: [u32; 8],
    pub avatar_fg: u32,

    // Commit / 侧栏徽章 / 控件微色
    pub untracked_fg: u32,
    pub check_checked_bg: u32,
    pub check_checked_border: u32,
    pub check_checked_fg: u32,
    pub check_unchecked_border: u32,
    pub badge_repos_active_bg: u32,
    pub badge_conflict_active_bg: u32,
    pub badge_commit_active_bg: u32,
    pub badge_stash_active_bg: u32,
    pub badge_shelf_active_bg: u32,

    // Markdown 原生预览语义色板
    pub md_surface: u32,
    pub md_code_inline_bg: u32,
    pub md_code_inline_fg: u32,
    pub md_code_block_bg: u32,
    pub md_code_header_bg: u32,
    pub md_table_header_bg: u32,
    pub md_table_stripe_bg: u32,
    pub md_quote_bg: u32,
    pub md_hr: u32,
}

// ===== GitHalo v2 深色设计令牌（克制冷石板暗色层级 + 品牌青绿强调色） =====
pub(super) const DARK_PALETTE: ThemePalette = ThemePalette {
    chrome: 0x131417,
    rail_bg: 0x15161a,
    sidebar_bg: 0x17181c,
    panel: 0x1b1c20,
    card: 0x22242a,
    popup: 0x25272e,
    border: 0x2a2c34,
    border_strong: 0x363944,

    text: 0xe7e9ed,
    muted: 0xa4aab6,
    subtle: 0x868d9b,
    ignored_fg: 0xb2c2db,
    ignored_bg: 0x292f3c,

    hover: 0x23262e,
    select_soft: 0x262932,
    active: 0x1c2f2e,
    active_border: 0x34665d,

    button_hover: 0x343b47,
    button_pressed: 0x243040,
    button_hover_border: 0x67788c,
    button_pressed_border: 0x91a6be,
    selected_button_hover: 0x2d4d47,
    selected_button_pressed: 0x203b36,
    selected_button_text: 0x82ead5,

    brand: 0x5ed6be,
    brand_text: 0x82ead5,
    brand_bg: 0x172e2b,
    brand_border: 0x2d5e56,

    primary_bg: 0x1e6b5e,
    primary_hover: 0x267d6d,
    primary_pressed: 0x174d45,
    primary_border: 0x3ba18f,
    primary_text: 0xeefffc,

    link: 0x8fb4ff,
    accent_bg: 0x1b273b,
    accent_border: 0x324b73,

    success: 0x7ccf8e,
    success_bg: 0x192e21,
    success_border: 0x2f5c3f,

    remote_bg: 0x252038,
    remote_border: 0x483b6e,
    remote_text: 0xc49bff,

    warning: 0xe8b968,
    warn_bg: 0x302617,
    warn_border: 0x644d26,

    error: 0xf08f94,
    danger_bg: 0x341d22,
    danger_border: 0x6e363f,
    danger_hover: 0x5b2b35,
    danger_pressed: 0x3e1821,
    danger_button_text: 0xf08f94,

    backdrop_rgba: 0x00000066,
    shadow_rgba: 0x00000080,

    diff_hunk_bg: 0x1e222b,
    diff_gutter_bg: 0x1b1c20,
    diff_modified_bg: 0x1c2c44,
    diff_modified_word_bg: 0x2c4d7d,
    diff_modified_border: 0x3b67a6,
    diff_modified_gutter_bg: 0x223654,
    diff_removed_bg: 0x342226,
    diff_removed_fg: 0xf0aca9,
    diff_removed_word_bg: 0x5c2c34,
    diff_removed_border: 0x82424d,
    diff_removed_gutter_bg: 0x3e272c,
    diff_added_bg: 0x1c3124,
    diff_added_fg: 0xabd5a5,
    diff_added_word_bg: 0x28563a,
    diff_added_border: 0x3a7a52,
    diff_added_gutter_bg: 0x213b2b,
    diff_empty_bg: 0x1b1c20,
    diff_ruler_modified: 0x5696f5,
    diff_ruler_added: 0x56c278,
    diff_ruler_removed: 0xe06c75,

    editor_chrome_bg: 0x1b1d22,
    editor_gutter_bg: 0x1b1d21,
    editor_gutter_border: 0x262930,
    editor_line_num: 0x767d8c,
    editor_current_line_bg: 0x20232b,
    editor_selection_bg: 0x1672ce,
    editor_selection_fg: 0xffffff,
    editor_bookmark_color: 0xe5b473,
    editor_bookmark_gutter_bg: 0x2c261c,
    editor_match_bg: 0x5d4418,
    editor_match_active_bg: 0x8a5f17,
    editor_git_added: 0x57ab5a,
    editor_git_modified: 0x4c8dff,
    editor_git_deleted: 0xe5534b,
    editor_blame_divider_rgba: 0xffffff0c,
    editor_blame_author: 0xb7bdc8,
    editor_blame_palette: [0x4c8dff, 0x4391c9, 0x3b8698, 0x5a73b8, 0x4d6b7d, 0x435368],
    scrollbar_thumb_rgba: 0x8e96a844,
    code_whitespace_rgba: 0x8c95a848,
    code_trailing_ws_rgba: 0xe89b5238,

    graph_unpushed: 0xaaaaaa,
    graph_colors: [
        0x5ed6be, // 品牌青绿（主干）
        0xc49bff, // 柔紫
        0x8fb4ff, // 天蓝
        0xe8b968, // 暖金
        0x7ccf8e, // 翠绿
        0xf0947d, // 珊瑚
        0x6ec5e8, // 冰青
        0xd98cb8, // 玫瑰
    ],
    avatar_palette: [
        0x8ed6c6, 0x9abaff, 0xc9abff, 0xedc87e, 0x98dba6, 0xf2ab9b, 0x8cd0eb, 0xe0a5c8,
    ],
    avatar_fg: 0x0f1316,

    untracked_fg: 0xe28d6a,
    check_checked_bg: 0x1c2f2e,
    check_checked_border: 0x8fb4ff,
    check_checked_fg: 0xffffff,
    check_unchecked_border: 0x555a66,
    badge_repos_active_bg: 0x1e3c38,
    badge_conflict_active_bg: 0x4c232b,
    badge_commit_active_bg: 0x243652,
    badge_stash_active_bg: 0x3e311d,
    badge_shelf_active_bg: 0x32294c,

    md_surface: 0x191b1f,
    md_code_inline_bg: 0x262b36,
    md_code_inline_fg: 0x8ae6d3,
    md_code_block_bg: 0x14161b,
    md_code_header_bg: 0x1c1f26,
    md_table_header_bg: 0x20242d,
    md_table_stripe_bg: 0x1d2028,
    md_quote_bg: 0x1e222a,
    md_hr: 0x2c303a,
};

// ===== GitHalo v2 浅色设计令牌（冷白石板五级表面 + 沉稳翡翠青绿强调色） =====
pub(super) const LIGHT_PALETTE: ThemePalette = ThemePalette {
    chrome: 0xeaeef3,
    rail_bg: 0xedf1f6,
    sidebar_bg: 0xf3f6fa,
    panel: 0xffffff,
    card: 0xf8fafc,
    popup: 0xffffff,
    border: 0xdce2ec,
    border_strong: 0xc5cedd,

    text: 0x171c26,
    muted: 0x4b5668,
    subtle: 0x5c677a,
    ignored_fg: 0x4e6382,
    ignored_bg: 0xecf1f8,

    hover: 0xe5eaf2,
    select_soft: 0xffffff,
    active: 0xe0f5f0,
    active_border: 0x86d3c2,

    button_hover: 0xe2eaf5,
    button_pressed: 0xcbd8e9,
    button_hover_border: 0x8192aa,
    button_pressed_border: 0x506681,
    selected_button_hover: 0xc6eae1,
    selected_button_pressed: 0xa9dacf,
    selected_button_text: 0x07594c,

    brand: 0x0d9480,
    brand_text: 0x0a7262,
    brand_bg: 0xe0f5f0,
    brand_border: 0x90d9cb,

    primary_bg: 0x0e8472,
    primary_hover: 0x0b6d5f,
    primary_pressed: 0x074c42,
    primary_border: 0x096254,
    primary_text: 0xffffff,

    link: 0x1d63d8,
    accent_bg: 0xe8f0fe,
    accent_border: 0xb4cdf9,

    success: 0x15803d,
    success_bg: 0xe6f7ec,
    success_border: 0x9bdab2,

    remote_bg: 0xf1ebfe,
    remote_border: 0xc9b5fa,
    remote_text: 0x6b3dd6,

    warning: 0xa66208,
    warn_bg: 0xfef5e4,
    warn_border: 0xedc680,

    error: 0xc92a38,
    danger_bg: 0xfdebec,
    danger_border: 0xf1adb3,
    danger_hover: 0xf9d3d8,
    danger_pressed: 0xf2b5bc,
    danger_button_text: 0x8c1f2c,

    backdrop_rgba: 0x0f172a33,
    shadow_rgba: 0x0f172a26,

    diff_hunk_bg: 0xf4f6fa,
    diff_gutter_bg: 0xffffff,
    diff_modified_bg: 0xd6e6fa,
    diff_modified_word_bg: 0xa7caf7,
    diff_modified_border: 0x8bb8f0,
    diff_modified_gutter_bg: 0xc2daf7,
    diff_removed_bg: 0xf9e6e8,
    diff_removed_fg: 0x82071e,
    diff_removed_word_bg: 0xf3c2c8,
    diff_removed_border: 0xdf9ea8,
    diff_removed_gutter_bg: 0xf3d4d8,
    diff_added_bg: 0xd9f4de,
    diff_added_fg: 0x116329,
    diff_added_word_bg: 0xa4e6b2,
    diff_added_border: 0x7fd092,
    diff_added_gutter_bg: 0xc4eccb,
    diff_empty_bg: 0xffffff,
    diff_ruler_modified: 0x629df2,
    diff_ruler_added: 0x5bc979,
    diff_ruler_removed: 0xe27783,

    editor_chrome_bg: 0xf5f7fa,
    editor_gutter_bg: 0xf8f9fb,
    editor_gutter_border: 0xe6eaf1,
    editor_line_num: 0x6b778a,
    editor_current_line_bg: 0xf1f6fd,
    editor_selection_bg: 0x075bbb,
    editor_selection_fg: 0xffffff,
    editor_bookmark_color: 0xc27710,
    editor_bookmark_gutter_bg: 0xfef3db,
    editor_match_bg: 0xfde68a,
    editor_match_active_bg: 0xf5b942,
    editor_git_added: 0x2da44e,
    editor_git_modified: 0x218bff,
    editor_git_deleted: 0xcf222e,
    editor_blame_divider_rgba: 0x0f172a12,
    editor_blame_author: 0x4a5568,
    editor_blame_palette: [0x2563eb, 0x0284c7, 0x0d9488, 0x4f46e5, 0x64748b, 0x94a3b8],
    scrollbar_thumb_rgba: 0x4755693d,
    code_whitespace_rgba: 0x5a647848,
    code_trailing_ws_rgba: 0xd96b272e,

    graph_unpushed: 0x666666,
    graph_colors: [
        0x0f9d88, // 翡翠青绿（主干）
        0x7c4dff, // 宝石紫
        0x2563eb, // 钴蓝
        0xd97706, // 琥珀金
        0x16a34a, // 翠绿
        0xe11d48, // 玫红
        0x0284c7, // 晴空蓝
        0xc026d3, // 绛紫红
    ],
    avatar_palette: [
        0x0f9884, 0x346fd9, 0x764cd6, 0xc77714, 0x218c4f, 0xd45242, 0x1688b5, 0xbe4484,
    ],
    avatar_fg: 0xffffff,

    untracked_fg: 0xc25824,
    check_checked_bg: 0x0f8a77,
    check_checked_border: 0x0c7464,
    check_checked_fg: 0xffffff,
    check_unchecked_border: 0xa0aab8,
    badge_repos_active_bg: 0xcbefea,
    badge_conflict_active_bg: 0xfad3d8,
    badge_commit_active_bg: 0xd4e4fd,
    badge_stash_active_bg: 0xfbe5bc,
    badge_shelf_active_bg: 0xe3d6fc,

    md_surface: 0xffffff,
    md_code_inline_bg: 0xedf2f7,
    md_code_inline_fg: 0x0b6b5c,
    md_code_block_bg: 0xf6f8fb,
    md_code_header_bg: 0xedf1f7,
    md_table_header_bg: 0xf1f5f9,
    md_table_stripe_bg: 0xf9fbfd,
    md_quote_bg: 0xf6f9fc,
    md_hr: 0xe2e8f0,
};

#[test]
fn selected_text_stands_out_in_both_themes() {
    use super::accent::contrast;
    for palette in [&DARK_PALETTE, &LIGHT_PALETTE] {
        assert!(contrast(palette.error, palette.sidebar_bg) >= 4.5);
        let bg = palette.editor_selection_bg;
        assert!(contrast(bg, palette.editor_selection_fg) >= 4.5);
        for surface in [
            palette.panel,
            palette.card,
            palette.popup,
            palette.editor_current_line_bg,
        ] {
            assert!(contrast(bg, surface) >= 3.0, "selection on #{surface:06x}");
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Icon {
    Radar,
    Add,
    AllBranches,
    ApplyStash,
    Branch,
    Calendar,
    CherryPick,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    Close,
    CloneRepo,
    CollapseAll,
    Compare,
    Copy,
    DiffApplyLeft,
    DiffApplyRight,
    DiffRevert,
    Download,
    DownloadToLine,
    ExpandAll,
    Eye,
    EyeOff,
    Fetch,
    File,
    Folder,
    Globe,
    HeadTag,
    HistoryClock,
    IndexEditor,
    ListTree,
    Chain,
    Lock,
    Maximize,
    Merge,
    Minus,
    More,
    NestedRepos,
    PanelBottom,
    PanelLeft,
    PanelRight,
    Refresh,
    Reload,
    RepoBook,
    Comment,
    Repositories,
    Rollback,
    Search,
    SaveFilter,
    SaveStash,
    Filters,
    Settings,
    Shelve,
    Stack,
    Stash,
    Star,
    StarFilled,
    Sync,
    Tag,
    Target,
    Upload,
    #[cfg(target_os = "linux")]
    WindowMaximize,
    #[cfg(target_os = "linux")]
    WindowRestore,
}

pub(super) fn icon(kind: Icon, color: u32) -> impl IntoElement {
    icon_canvas(kind, color, 1.25, RepoMarker::None).size(rems(1.0))
}

pub(super) fn icon_sized(kind: Icon, color: u32, size_px: f32) -> impl IntoElement {
    icon_canvas(kind, color, 1.55, RepoMarker::None).size(px(size_px))
}

#[derive(Clone, Copy, Debug)]
pub(super) enum SyncDirection {
    Pull,
    Push,
}

impl SyncDirection {
    pub fn colors(self) -> (u32, u32, u32) {
        let t = theme();
        match self {
            Self::Pull => (t.success_bg, t.success_border, t.success),
            Self::Push => (t.danger_bg, t.danger_border, t.error),
        }
    }

    pub fn operation(self) -> githalo::branch_ops::RemoteOperation {
        use githalo::branch_ops::RemoteOperation;
        match self {
            Self::Pull => RemoteOperation::Pull,
            Self::Push => RemoteOperation::Push,
        }
    }

    pub fn count(self, counts: SyncCounts) -> u64 {
        match self {
            Self::Pull => counts.behind,
            Self::Push => counts.ahead,
        }
    }

    pub fn arrow(self) -> char {
        match self {
            Self::Pull => '↓',
            Self::Push => '↑',
        }
    }
}

pub(super) fn sync_count_badge(
    id: impl Into<ElementId>,
    label: String,
    (bg, border, fg): (u32, u32, u32),
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .px(px(4.5))
        .py(px(0.5))
        .rounded(px(4.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_size(rems(0.66))
        .line_height(rems(0.9))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(fg))
        .child(label)
}

pub(super) fn sync_badge_action(badge: Stateful<Div>, tip: String, enabled: bool) -> Stateful<Div> {
    badge
        .role(Role::Button)
        .aria_label(tip.clone())
        .aria_disabled(!enabled)
        .tooltip(tooltip(tip))
        .when(enabled, |b| {
            let focus = theme().border_strong;
            b.block_mouse_except_scroll()
                .cursor_pointer()
                .tab_index(0)
                .hover(|s| s.underline())
                .active(|s| s.opacity(0.75))
                .focus_visible(move |s| s.border_color(rgb(focus)))
        })
}

pub(super) fn remote_sync_counts(repo: &RepoRow) -> Option<SyncCounts> {
    repo.counts
        .filter(|_| !repo.stale && !repo.upstream_is_local && repo.comparison_issue().is_none())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RepoMarker {
    None,
    Conflict,
    Sync { incoming: bool, outgoing: bool },
}

pub(super) fn repo_marker(repo: &RepoRow) -> RepoMarker {
    repository_marker(
        remote_sync_counts(repo),
        repo.local_changes.is_some_and(|c| c.has_conflicts),
    )
}

pub(super) fn repository_marker(counts: Option<SyncCounts>, conflicted: bool) -> RepoMarker {
    // Keep sync counts on the row, but give conflicts priority in the 16 DIP icon.
    if conflicted {
        return RepoMarker::Conflict;
    }
    match counts {
        Some(c) if c.behind > 0 || c.ahead > 0 => RepoMarker::Sync {
            incoming: c.behind > 0,
            outgoing: c.ahead > 0,
        },
        _ => RepoMarker::None,
    }
}

pub(super) fn repository_icon(kind: Icon, color: u32, marker: RepoMarker) -> impl IntoElement {
    icon_canvas(kind, color, 1.25, marker).size(rems(1.0))
}

fn icon_canvas(kind: Icon, color: u32, base_stroke: f32, marker: RepoMarker) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let origin = bounds.origin;
            let color: Hsla = rgb(color).into();
            let s = (bounds.size.width / px(16.)).max(0.5);
            let at = |x, y| origin + point(px(x * s), px(y * s));
            let rad = |r| point(px(r * s), px(r * s));
            let mut stroke = PathBuilder::stroke(px(base_stroke * s));
            let mut fill_path: Option<PathBuilder> = None;
            let mut draw = |vertices: &[(f32, f32)]| {
                if let Some((&(x, y), rest)) = vertices.split_first() {
                    stroke.move_to(at(x, y));
                    for &(x, y) in rest {
                        stroke.line_to(at(x, y));
                    }
                }
            };
            let dots = match kind {
                Icon::Add => {
                    draw(&[(3., 8.), (13., 8.)]);
                    draw(&[(8., 3.), (8., 13.)]);
                    &[][..]
                }
                Icon::AllBranches => {
                    draw(&[(8., 3.), (8., 13.)]);
                    draw(&[(2.5, 3.), (2.5, 6.), (8., 9.), (13.5, 6.), (13.5, 3.)]);
                    &[(2.5, 3.), (8., 3.), (13.5, 3.), (8., 13.)]
                }
                Icon::Branch => {
                    draw(&[(4.5, 5.), (4.5, 11.)]);
                    draw(&[(11.5, 5.), (11.5, 7.), (4.5, 10.)]);
                    &[(4.5, 4.), (4.5, 12.), (11.5, 4.)]
                }
                Icon::Merge => {
                    draw(&[(4., 3.), (4., 13.)]);
                    stroke.move_to(at(12., 12.));
                    stroke.cubic_bezier_to(at(4., 4.), at(12., 6.), at(4., 10.));
                    &[(4., 3.), (4., 13.), (12., 12.)]
                }
                Icon::Calendar => {
                    draw(&[
                        (3.5, 3.5),
                        (12.5, 3.5),
                        (13.5, 4.5),
                        (13.5, 12.5),
                        (12.5, 13.5),
                        (3.5, 13.5),
                        (2.5, 12.5),
                        (2.5, 4.5),
                        (3.5, 3.5),
                    ]);
                    draw(&[(5.5, 1.8), (5.5, 5.)]);
                    draw(&[(10.5, 1.8), (10.5, 5.)]);
                    draw(&[(2.5, 6.5), (13.5, 6.5)]);
                    &[(6., 10.)]
                }
                Icon::CherryPick => {
                    draw(&[(8.8, 2.8), (12.2, 3.8)]);
                    stroke.move_to(at(4.8, 9.6));
                    stroke.cubic_bezier_to(at(10.5, 2.8), at(5.5, 6.2), at(8.2, 3.8));
                    stroke.move_to(at(11.2, 9.6));
                    stroke.cubic_bezier_to(at(10.5, 2.8), at(11.2, 6.8), at(10.8, 4.5));
                    stroke.move_to(at(6.8, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(2.8, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(6.8, 11.4));
                    stroke.move_to(at(13.2, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(9.2, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(13.2, 11.4));
                    &[]
                }
                Icon::ChevronDown => {
                    draw(&[(4.5, 6.), (8., 9.5), (11.5, 6.)]);
                    &[]
                }
                Icon::ChevronLeft => {
                    draw(&[(9.5, 4.5), (6., 8.), (9.5, 11.5)]);
                    &[]
                }
                Icon::ChevronRight => {
                    draw(&[(6.5, 4.5), (10., 8.), (6.5, 11.5)]);
                    &[]
                }
                Icon::ChevronUp => {
                    draw(&[(4.5, 9.5), (8., 6.), (11.5, 9.5)]);
                    &[]
                }
                Icon::Close => {
                    draw(&[(4., 4.), (12., 12.)]);
                    draw(&[(12., 4.), (4., 12.)]);
                    &[]
                }
                Icon::CollapseAll => {
                    draw(&[(4.5, 3.5), (8., 6.8), (11.5, 3.5)]);
                    draw(&[(4.5, 12.5), (8., 9.2), (11.5, 12.5)]);
                    &[]
                }
                Icon::Compare => {
                    draw(&[(3., 5.5), (12.5, 5.5)]);
                    draw(&[(9.8, 3.2), (12.5, 5.5), (9.8, 7.8)]);
                    draw(&[(13., 10.5), (3.5, 10.5)]);
                    draw(&[(6.2, 8.2), (3.5, 10.5), (6.2, 12.8)]);
                    &[]
                }
                Icon::IndexEditor => {
                    // HEAD | Index | Working Tree
                    draw(&[(4., 4.), (1.5, 4.), (1.5, 12.), (4., 12.)]);
                    draw(&[(6., 2.), (10., 2.), (10., 14.), (6., 14.), (6., 2.)]);
                    draw(&[(12., 4.), (14.5, 4.), (14.5, 12.), (12., 12.)]);
                    &[]
                }
                Icon::Copy => {
                    draw(&[(6., 5.5), (13., 5.5), (13., 13.5), (6., 13.5), (6., 5.5)]);
                    draw(&[
                        (4.5, 10.5),
                        (3.2, 10.5),
                        (3.2, 2.8),
                        (10.5, 2.8),
                        (10.5, 4.),
                    ]);
                    &[]
                }
                Icon::DiffApplyRight => {
                    // Matches JetBrains expui/diff/arrowRight@14x14.svg crisp double chevron `»`
                    draw(&[(2.8, 3.0), (7.8, 8.0), (2.8, 13.0)]);
                    draw(&[(8.2, 3.0), (13.2, 8.0), (8.2, 13.0)]);
                    &[]
                }
                Icon::DiffApplyLeft => {
                    // Matches JetBrains expui/diff/arrow@14x14.svg crisp double chevron `«`
                    draw(&[(13.2, 3.0), (8.2, 8.0), (13.2, 13.0)]);
                    draw(&[(7.8, 3.0), (2.8, 8.0), (7.8, 13.0)]);
                    &[]
                }
                Icon::DiffRevert => {
                    // Matches JetBrains expui/diff/revert@14x14.svg clean curved undo arrow
                    draw(&[(6.0, 2.8), (2.4, 6.2), (6.0, 9.6)]);
                    stroke.move_to(at(2.6, 6.2));
                    stroke.line_to(at(9.8, 6.2));
                    stroke.arc_to(rad(3.4), px(0.), false, true, at(9.8, 13.0));
                    stroke.line_to(at(5.2, 13.0));
                    &[]
                }
                Icon::Download => {
                    draw(&[(8., 2.8), (8., 12.5)]);
                    draw(&[(4.5, 9.), (8., 12.6), (11.5, 9.)]);
                    &[]
                }
                Icon::Sync => {
                    draw(&[(4.5, 2.5), (4.5, 13.)]);
                    draw(&[(1.7, 10.2), (4.5, 13.), (7.3, 10.2)]);
                    draw(&[(11.5, 13.5), (11.5, 3.)]);
                    draw(&[(8.7, 5.8), (11.5, 3.), (14.3, 5.8)]);
                    &[]
                }
                Icon::Fetch => {
                    draw(&[(8., 7.), (8., 14.)]);
                    draw(&[(5.3, 11.3), (8., 14.), (10.7, 11.3)]);
                    stroke.move_to(at(4., 10.));
                    stroke.arc_to(rad(2.6), px(0.), false, true, at(4., 4.8));
                    stroke.arc_to(rad(4.2), px(0.), false, true, at(12., 4.8));
                    stroke.arc_to(rad(2.6), px(0.), false, true, at(12., 10.));
                    &[]
                }
                Icon::DownloadToLine => {
                    draw(&[(8., 2.5), (8., 10.2)]);
                    draw(&[(5., 7.3), (8., 10.3), (11., 7.3)]);
                    draw(&[(2.5, 13.5), (13.5, 13.5)]);
                    &[]
                }
                Icon::Upload => {
                    draw(&[(8., 13.2), (8., 3.5)]);
                    draw(&[(4.5, 7.), (8., 3.4), (11.5, 7.)]);
                    &[]
                }
                Icon::EyeOff => {
                    draw(&[(2., 2.), (14., 14.)]);
                    stroke.move_to(at(6.1, 3.8));
                    stroke.cubic_bezier_to(at(14.8, 8.), at(9.5, 2.8), at(13., 4.9));
                    stroke.cubic_bezier_to(at(12.8, 10.6), at(14.3, 9.), at(13.6, 9.9));
                    stroke.move_to(at(4., 4.7));
                    stroke.cubic_bezier_to(at(1.2, 8.), at(2.7, 5.6), at(1.9, 6.7));
                    stroke.cubic_bezier_to(at(11.5, 11.5), at(3.4, 12.), at(7.7, 13.8));
                    stroke.move_to(at(9.5, 9.5));
                    stroke.arc_to(rad(2.12), px(0.), false, true, at(6.5, 6.5));
                    &[]
                }
                Icon::Eye => {
                    draw(&[
                        (2., 8.),
                        (4.2, 5.),
                        (8., 4.),
                        (11.8, 5.),
                        (14., 8.),
                        (11.8, 11.),
                        (8., 12.),
                        (4.2, 11.),
                        (2., 8.),
                    ]);
                    stroke.move_to(at(9.8, 8.));
                    stroke.arc_to(rad(1.8), px(0.), false, true, at(6.2, 8.));
                    stroke.arc_to(rad(1.8), px(0.), false, true, at(9.8, 8.));
                    &[]
                }
                Icon::Globe => {
                    draw(&[(2.8, 8.), (13.2, 8.)]);
                    stroke.move_to(at(13.5, 8.));
                    stroke.arc_to(rad(5.5), px(0.), false, true, at(2.5, 8.));
                    stroke.arc_to(rad(5.5), px(0.), false, true, at(13.5, 8.));
                    stroke.move_to(at(8., 2.5));
                    stroke.cubic_bezier_to(at(8., 13.5), at(10.8, 5.2), at(10.8, 10.8));
                    stroke.move_to(at(8., 2.5));
                    stroke.cubic_bezier_to(at(8., 13.5), at(5.2, 5.2), at(5.2, 10.8));
                    &[]
                }
                Icon::HistoryClock => {
                    draw(&[(8., 5.2), (8., 8.2), (10.5, 9.6)]);
                    stroke.move_to(at(13., 8.));
                    stroke.arc_to(rad(5.), px(0.), false, true, at(3., 8.));
                    stroke.arc_to(rad(5.), px(0.), false, true, at(13., 8.));
                    &[]
                }
                Icon::Chain => {
                    draw(&[(5.8, 10.2), (10.2, 5.8)]);
                    stroke.move_to(at(7.5, 4.5));
                    stroke.line_to(at(9., 3.));
                    stroke.arc_to(rad(2.83), px(0.), false, true, at(13., 7.));
                    stroke.line_to(at(11.5, 8.5));
                    stroke.move_to(at(8.5, 11.5));
                    stroke.line_to(at(7., 13.));
                    stroke.arc_to(rad(2.83), px(0.), false, true, at(3., 9.));
                    stroke.line_to(at(4.5, 7.5));
                    &[]
                }
                Icon::ListTree => {
                    draw(&[(3.0, 4.0), (13.2, 4.0)]);
                    draw(&[(5.5, 8.0), (13.2, 8.0)]);
                    draw(&[(5.5, 12.0), (13.2, 12.0)]);
                    &[(3.0, 8.0), (3.0, 12.0)]
                }
                Icon::Lock => {
                    draw(&[(8., 9.), (8., 11.5)]);
                    stroke.move_to(at(5., 6.5));
                    stroke.line_to(at(5., 4.5));
                    stroke.arc_to(rad(3.), px(0.), false, true, at(11., 4.5));
                    stroke.line_to(at(11., 6.5));
                    stroke.move_to(at(4., 6.5));
                    stroke.line_to(at(12., 6.5));
                    stroke.arc_to(rad(1.), px(0.), false, true, at(13., 7.5));
                    stroke.line_to(at(13., 13.));
                    stroke.arc_to(rad(1.), px(0.), false, true, at(12., 14.));
                    stroke.line_to(at(4., 14.));
                    stroke.arc_to(rad(1.), px(0.), false, true, at(3., 13.));
                    stroke.line_to(at(3., 7.5));
                    stroke.arc_to(rad(1.), px(0.), false, true, at(4., 6.5));
                    &[]
                }
                Icon::Maximize => {
                    draw(&[(9.2, 2.8), (13.2, 2.8), (13.2, 6.8)]);
                    draw(&[(13.2, 2.8), (9.0, 7.0)]);
                    draw(&[(6.8, 13.2), (2.8, 13.2), (2.8, 9.2)]);
                    draw(&[(2.8, 13.2), (7.0, 9.0)]);
                    &[]
                }
                Icon::Minus => {
                    draw(&[(3., 8.), (13., 8.)]);
                    &[][..]
                }
                #[cfg(target_os = "linux")]
                Icon::WindowMaximize => {
                    draw(&[
                        (3.5, 3.5),
                        (12.5, 3.5),
                        (12.5, 12.5),
                        (3.5, 12.5),
                        (3.5, 3.),
                    ]);
                    &[]
                }
                #[cfg(target_os = "linux")]
                Icon::WindowRestore => {
                    draw(&[(3., 5.5), (10.5, 5.5), (10.5, 13.), (3., 13.), (3., 5.)]);
                    draw(&[(5.5, 4.), (5.5, 3.), (13., 3.), (13., 10.5), (12., 10.5)]);
                    &[]
                }
                Icon::PanelBottom => {
                    draw(&[
                        (2.2, 3.2),
                        (13.8, 3.2),
                        (13.8, 12.8),
                        (2.2, 12.8),
                        (2.2, 3.2),
                    ]);
                    draw(&[(2.2, 9.2), (13.8, 9.2)]);
                    &[]
                }
                Icon::PanelLeft => {
                    draw(&[
                        (2.2, 3.2),
                        (13.8, 3.2),
                        (13.8, 12.8),
                        (2.2, 12.8),
                        (2.2, 3.2),
                    ]);
                    draw(&[(6.4, 3.2), (6.4, 12.8)]);
                    &[]
                }
                Icon::PanelRight => {
                    draw(&[
                        (2.2, 3.2),
                        (13.8, 3.2),
                        (13.8, 12.8),
                        (2.2, 12.8),
                        (2.2, 3.2),
                    ]);
                    draw(&[(9.8, 3.2), (9.8, 12.8)]);
                    &[]
                }
                Icon::Comment => {
                    draw(&[
                        (2., 3.),
                        (14., 3.),
                        (14., 11.),
                        (8., 11.),
                        (4., 14.),
                        (4., 11.),
                        (2., 11.),
                        (2., 3.),
                    ]);
                    draw(&[(5., 6.), (11., 6.)]);
                    draw(&[(5., 8.5), (9., 8.5)]);
                    &[]
                }
                Icon::RepoBook => {
                    draw(&[
                        (3.6, 2.6),
                        (12.4, 2.6),
                        (12.4, 13.4),
                        (3.6, 13.4),
                        (3.6, 2.6),
                    ]);
                    draw(&[(3.6, 11.2), (12.4, 11.2)]);
                    draw(&[(6., 5.4), (10., 5.4)]);
                    &[]
                }
                Icon::NestedRepos => {
                    draw(&[(2., 2.), (8., 2.), (8., 6.), (2., 6.), (2., 2.)]);
                    draw(&[(5., 6.), (5., 12.), (8., 12.)]);
                    draw(&[(8., 10.), (14., 10.), (14., 14.), (8., 14.), (8., 10.)]);
                    &[]
                }
                Icon::CloneRepo => {
                    draw(&[(4., 11.), (2., 11.), (2., 2.), (10., 2.)]);
                    draw(&[(5.5, 5.), (13.5, 5.), (13.5, 14.), (5.5, 14.), (5.5, 5.)]);
                    draw(&[(5.5, 11.5), (13.5, 11.5)]);
                    &[]
                }
                Icon::Stack => {
                    draw(&[(8., 2.4), (2.2, 5.6), (8., 8.8), (13.8, 5.6), (8., 2.4)]);
                    draw(&[(2.4, 8.6), (8., 11.7), (13.6, 8.6)]);
                    draw(&[(2.4, 11.3), (8., 14.3), (13.6, 11.3)]);
                    &[]
                }
                Icon::Rollback => {
                    draw(&[(6.2, 3.3), (3., 6.), (6.2, 8.7)]);
                    draw(&[
                        (3.4, 6.),
                        (9.6, 6.),
                        (12., 7.2),
                        (12.6, 9.4),
                        (11.6, 11.6),
                        (9.4, 12.4),
                        (5., 12.4),
                    ]);
                    &[]
                }
                Icon::SaveStash | Icon::ApplyStash | Icon::Stash => {
                    draw(&[(2.5, 9.), (2.5, 13.), (13.5, 13.), (13.5, 9.)]);
                    if kind == Icon::Stash {
                        draw(&[(4., 4.), (12., 4.)]);
                        draw(&[(4., 7.), (12., 7.)]);
                    } else {
                        let (tip, wing) = if kind == Icon::SaveStash {
                            (10., 7.)
                        } else {
                            (2.5, 5.5)
                        };
                        draw(&[(8., 2.5), (8., 10.)]);
                        draw(&[(5., wing), (8., tip), (11., wing)]);
                    }
                    &[]
                }
                Icon::Shelve => {
                    draw(&[(1.5, 13.), (14.5, 13.)]);
                    draw(&[(3., 11.), (3., 3.), (6., 3.), (6., 11.)]);
                    draw(&[(8.5, 11.), (8.5, 2.)]);
                    draw(&[(10.5, 4.), (13., 11.)]);
                    &[]
                }
                Icon::ExpandAll => {
                    draw(&[(4.5, 6.2), (8., 2.8), (11.5, 6.2)]);
                    draw(&[(4.5, 9.8), (8., 13.2), (11.5, 9.8)]);
                    &[]
                }
                Icon::File => {
                    draw(&[
                        (4., 2.),
                        (9.5, 2.),
                        (12., 4.5),
                        (12., 14.),
                        (4., 14.),
                        (4., 2.),
                    ]);
                    draw(&[(9.5, 2.), (9.5, 4.5), (12., 4.5)]);
                    &[]
                }
                Icon::Folder => {
                    draw(&[
                        (1.8, 4.),
                        (6., 4.),
                        (7.5, 5.5),
                        (14., 5.5),
                        (14., 12.5),
                        (1.8, 12.5),
                        (1.8, 4.),
                    ]);
                    &[]
                }
                Icon::HeadTag => {
                    draw(&[
                        (3., 7.8),
                        (8.2, 2.6),
                        (13.2, 2.6),
                        (13.2, 7.6),
                        (8., 12.8),
                        (3., 7.8),
                    ]);
                    &[(10.4, 5.4)]
                }
                Icon::More => &[(3.8, 8.), (8., 8.), (12.2, 8.)],
                Icon::Radar => {
                    for r in [3.1, 6.1] {
                        let ring = std::array::from_fn::<_, 25, _>(|i| {
                            let angle = i as f32 * std::f32::consts::TAU / 24.;
                            (8. + r * angle.cos(), 8. + r * angle.sin())
                        });
                        draw(&ring);
                    }
                    draw(&[(8., 8.), (13.5, 2.5)]);
                    &[(8., 8.)]
                }
                Icon::Refresh => {
                    draw(&[
                        (12., 5.),
                        (10., 3.5),
                        (6.5, 3.5),
                        (3.8, 5.5),
                        (3., 8.),
                        (3.8, 10.8),
                        (6., 12.5),
                        (9.5, 12.5),
                        (12., 10.8),
                        (12.8, 8.5),
                    ]);
                    draw(&[(12.5, 2.5), (12.5, 5.5), (9.5, 5.5)]);
                    &[]
                }
                Icon::Reload => {
                    draw(&[(3., 7.), (4.2, 4.5), (6.5, 3.), (9.2, 3.2), (12., 5.)]);
                    draw(&[(12.5, 2.5), (12.5, 5.5), (9.5, 5.5)]);
                    draw(&[(13., 9.), (11.8, 11.5), (9.5, 13.), (6.8, 12.8), (4., 11.)]);
                    draw(&[(3.5, 13.5), (3.5, 10.5), (6.5, 10.5)]);
                    &[]
                }
                Icon::Repositories => {
                    draw(&[(2., 3.), (14., 3.), (14., 13.), (2., 13.), (2., 3.)]);
                    draw(&[(5.5, 3.), (5.5, 13.)]);
                    draw(&[(8., 6.3), (11.8, 6.3)]);
                    draw(&[(8., 9.7), (11.8, 9.7)]);
                    &[]
                }
                Icon::SaveFilter => {
                    draw(&[
                        (2., 2.),
                        (11., 2.),
                        (14., 5.),
                        (14., 14.),
                        (2., 14.),
                        (2., 2.),
                    ]);
                    draw(&[(5., 2.), (5., 6.), (10., 6.), (10., 2.)]);
                    draw(&[(5., 14.), (5., 9.), (11., 9.), (11., 14.)]);
                    &[]
                }
                Icon::Filters => {
                    draw(&[
                        (1.5, 2.5),
                        (14.5, 2.5),
                        (9.5, 8.5),
                        (9.5, 12.5),
                        (6.5, 14.),
                        (6.5, 8.5),
                        (1.5, 2.5),
                    ]);
                    &[]
                }
                Icon::Search => {
                    draw(&[(9.8, 10.), (13.4, 13.6)]);
                    stroke.move_to(at(10.8, 6.7));
                    stroke.arc_to(rad(4.), px(0.), false, true, at(2.8, 6.7));
                    stroke.arc_to(rad(4.), px(0.), false, true, at(10.8, 6.7));
                    &[]
                }
                Icon::Settings => {
                    draw(&[(8., 2.2), (8., 4.1)]);
                    draw(&[(8., 11.9), (8., 13.8)]);
                    draw(&[(2.2, 8.), (4.1, 8.)]);
                    draw(&[(11.9, 8.), (13.8, 8.)]);
                    draw(&[(3.9, 3.9), (5.2, 5.2)]);
                    draw(&[(10.8, 10.8), (12.1, 12.1)]);
                    draw(&[(12.1, 3.9), (10.8, 5.2)]);
                    draw(&[(5.2, 10.8), (3.9, 12.1)]);
                    stroke.move_to(at(10.4, 8.));
                    stroke.arc_to(rad(2.4), px(0.), false, true, at(5.6, 8.));
                    stroke.arc_to(rad(2.4), px(0.), false, true, at(10.4, 8.));
                    &[]
                }
                Icon::Star => {
                    draw(&[
                        (8., 2.3),
                        (9.6, 5.9),
                        (13.5, 6.3),
                        (10.5, 8.9),
                        (11.4, 12.8),
                        (8., 10.7),
                        (4.6, 12.8),
                        (5.5, 8.9),
                        (2.5, 6.3),
                        (6.4, 5.9),
                        (8., 2.3),
                    ]);
                    &[]
                }
                Icon::StarFilled => {
                    let mut filled = PathBuilder::fill();
                    let pts = [
                        (8., 2.3),
                        (9.6, 5.9),
                        (13.5, 6.3),
                        (10.5, 8.9),
                        (11.4, 12.8),
                        (8., 10.7),
                        (4.6, 12.8),
                        (5.5, 8.9),
                        (2.5, 6.3),
                        (6.4, 5.9),
                    ];
                    filled.move_to(at(pts[0].0, pts[0].1));
                    for &(x, y) in &pts[1..] {
                        filled.line_to(at(x, y));
                    }
                    filled.close();
                    fill_path = Some(filled);
                    &[]
                }
                Icon::Tag => {
                    draw(&[
                        (3., 7.8),
                        (8.2, 2.6),
                        (13.2, 2.6),
                        (13.2, 7.6),
                        (8., 12.8),
                        (3., 7.8),
                    ]);
                    &[(10.4, 5.4)]
                }
                Icon::Target => {
                    draw(&[(8., 2.), (8., 4.6)]);
                    draw(&[(8., 11.4), (8., 14.)]);
                    draw(&[(2., 8.), (4.6, 8.)]);
                    draw(&[(11.4, 8.), (14., 8.)]);
                    stroke.move_to(at(12.2, 8.));
                    stroke.arc_to(rad(4.2), px(0.), false, true, at(3.8, 8.));
                    stroke.arc_to(rad(4.2), px(0.), false, true, at(12.2, 8.));
                    &[(8., 8.)]
                }
            };
            if let Some(filled) = fill_path
                && let Ok(path) = filled.build()
            {
                window.paint_path(path, color);
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
            for &(x, y) in dots {
                dot(window, at(x, y), px(2.5 * s), color);
            }
            match marker {
                RepoMarker::None => {}
                RepoMarker::Conflict => {
                    let ink = rgb(theme().sidebar_bg);
                    window.paint_quad(gpui::quad(
                        Bounds::new(at(5., 5.), size(px(11. * s), px(11. * s))),
                        px(2.5 * s),
                        rgb(theme().error),
                        px(0.8 * s),
                        ink,
                        gpui::BorderStyle::Solid,
                    ));
                    window.paint_quad(gpui::fill(
                        Bounds::new(at(9.6, 6.9), size(px(1.8 * s), px(4.6 * s))),
                        ink,
                    ));
                    dot(window, at(10.5, 13.3), px(1.9 * s), ink.into());
                }
                RepoMarker::Sync { incoming, outgoing } => {
                    if incoming {
                        paint_sync_arrow(
                            window,
                            at(4., 15.),
                            s,
                            1.,
                            SyncDirection::Pull.colors().2,
                        );
                    }
                    if outgoing {
                        paint_sync_arrow(
                            window,
                            at(12., 1.),
                            s,
                            -1.,
                            SyncDirection::Push.colors().2,
                        );
                    }
                }
            }
        },
    )
    .flex_shrink_0()
}

fn paint_sync_arrow(
    window: &mut Window,
    tip: Point<Pixels>,
    scale: f32,
    direction: f32,
    color: u32,
) {
    let at = |x: f32, y: f32| tip + point(px(x * scale), px(-y * direction * scale));
    // Outline the arrow where it crosses the original repository glyph.
    for (width, tint) in [(3.5, theme().sidebar_bg), (1.8, color)] {
        let mut arrow = PathBuilder::stroke(px(width * scale));
        arrow.move_to(at(0., 7.5));
        arrow.line_to(at(0., 0.5));
        arrow.move_to(at(-3., 3.));
        arrow.line_to(tip);
        arrow.line_to(at(3., 3.));
        if let Ok(path) = arrow.build() {
            window.paint_path(path, rgb(tint));
        }
    }
}

pub(super) fn dot(window: &mut Window, center: Point<Pixels>, diameter: Pixels, color: Hsla) {
    let radius = diameter / 2.;
    window.paint_quad(gpui::quad(
        Bounds::new(center - point(radius, radius), size(diameter, diameter)),
        radius,
        color,
        px(0.),
        color,
        gpui::BorderStyle::Solid,
    ));
}

pub(super) fn selection_bar() -> Div {
    div()
        .absolute()
        .left(px(0.))
        .top(px(4.))
        .bottom(px(4.))
        .w(px(2.5))
        .rounded(px(2.))
        .bg(rgb(theme().brand))
}

pub(super) fn vertical_rule() -> Div {
    div()
        .w(px(1.))
        .h(px(15.))
        .flex_shrink_0()
        .bg(rgb(theme().border_strong))
}

pub(super) fn elide(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}

pub(super) enum ButtonTone {
    Neutral,
    Link,
    Selected,
    Primary,
    Danger,
}

pub(super) trait ButtonFeedback: StatefulInteractiveElement + ParentElement + Sized {
    fn button_feedback(self) -> Self {
        self.button_feedback_for(ButtonTone::Neutral)
    }

    fn selectable_button_feedback(self, selected: bool) -> Self {
        self.button_feedback_for(if selected {
            ButtonTone::Selected
        } else {
            ButtonTone::Neutral
        })
    }

    fn button_feedback_for(self, tone: ButtonTone) -> Self {
        let t = theme();
        let underline = matches!(tone, ButtonTone::Link);
        let text = match tone {
            ButtonTone::Neutral | ButtonTone::Link => t.text,
            ButtonTone::Selected => t.selected_button_text,
            ButtonTone::Primary => t.primary_text,
            ButtonTone::Danger => t.danger_button_text,
        };
        let (hover_bg, hover_border, pressed_bg, pressed_border) = match tone {
            ButtonTone::Neutral | ButtonTone::Link => (
                t.button_hover,
                t.button_hover_border,
                t.button_pressed,
                t.button_pressed_border,
            ),
            ButtonTone::Selected => (
                t.selected_button_hover,
                t.brand,
                t.selected_button_pressed,
                t.active_border,
            ),
            ButtonTone::Primary => (
                t.primary_hover,
                t.brand,
                t.primary_pressed,
                t.primary_border,
            ),
            ButtonTone::Danger => (t.danger_hover, t.error, t.danger_pressed, t.danger_border),
        };
        const PRESS_GROUP: &str = "button-press";
        self.group(PRESS_GROUP)
            .hover(move |s| {
                // Row actions must stay visible under their own independent hitbox.
                let s = s
                    .bg(rgb(hover_bg))
                    .border_color(rgb(hover_border))
                    .text_color(rgb(text))
                    .opacity(1.);
                if underline { s.underline() } else { s }
            })
            .child(
                // GPUI keeps the active state until release. Show it only while the button is hovered.
                div()
                    .id("button-press-feedback")
                    .absolute()
                    .inset_0()
                    .m(px(1.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .opacity(0.)
                    .group_hover(PRESS_GROUP, |s| s.opacity(1.))
                    .group_active(PRESS_GROUP, move |s| {
                        s.bg(rgb(pressed_bg).opacity(0.35))
                            .border_color(rgb(pressed_border))
                    }),
            )
    }
}

impl<T: StatefulInteractiveElement + ParentElement> ButtonFeedback for T {}

pub(super) fn icon_button(id: impl Into<ElementId>, kind: Icon, label: &str) -> Stateful<Div> {
    command_icon_button(id, kind, label, true)
}

pub(super) fn command_icon_button(
    id: impl Into<ElementId>,
    kind: Icon,
    label: &str,
    enabled: bool,
) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .aria_disabled(!enabled)
        .tooltip(tooltip(label.to_owned()))
        .size(rems(1.6875))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .when(enabled, |button| {
            button.tab_index(0).button_feedback().focus_visible(|s| {
                let t = theme();
                s.bg(rgb(t.hover)).border_color(rgb(t.active_border))
            })
        })
        .when(!enabled, |button| button.opacity(0.35))
        .child(icon(kind, t.muted))
}

pub(super) fn text_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    primary: bool,
) -> Stateful<Div> {
    command_button(id, text, primary, true)
}

pub(super) fn command_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    primary: bool,
    availability: impl Into<ButtonAvailability>,
) -> Stateful<Div> {
    let button = action_button(id.into(), None, text.into(), primary, availability.into());
    #[cfg(all(test, windows))]
    let button = super::repo_tabs::native_test::track(button);
    button
}

/// A short validation read keeps the normal tone but never receives
/// enabled hover, focus or action handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ButtonAvailability {
    Enabled,
    Checking,
    Disabled,
}

impl ButtonAvailability {
    pub(super) fn for_refresh(enabled: bool, checking: bool) -> Self {
        if enabled {
            Self::Enabled
        } else if checking {
            Self::Checking
        } else {
            Self::Disabled
        }
    }

    pub(super) fn enabled(self) -> bool {
        self == Self::Enabled
    }

    pub(super) fn describe(self, button: Stateful<Div>) -> Stateful<Div> {
        if self == Self::Checking {
            let tip = githalo::tr!(NAV_CHECKING_STATE);
            button
                .aria_description(tip)
                .tooltip(tooltip(tip.to_owned()))
        } else {
            button
        }
    }
}

impl From<bool> for ButtonAvailability {
    fn from(value: bool) -> Self {
        if value { Self::Enabled } else { Self::Disabled }
    }
}

pub(super) fn icon_text_button(
    id: impl Into<ElementId>,
    leading_icon: Icon,
    text: impl Into<SharedString>,
    primary: bool,
    availability: impl Into<ButtonAvailability>,
) -> Stateful<Div> {
    action_button(
        id.into(),
        Some(leading_icon),
        text.into(),
        primary,
        availability.into(),
    )
}

fn action_button(
    id: ElementId,
    leading_icon: Option<Icon>,
    text: SharedString,
    primary: bool,
    availability: ButtonAvailability,
) -> Stateful<Div> {
    let dimmed = availability == ButtonAvailability::Disabled;
    let t = theme();
    let has_icon = leading_icon.is_some();
    let ico_color = if dimmed {
        t.subtle
    } else if primary {
        t.primary_text
    } else {
        t.muted
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(text.clone())
        .aria_disabled(!availability.enabled())
        .h(rems(if has_icon { 1.625 } else { 1.6875 }))
        .px(px(if has_icon { 9. } else { 10. }))
        .gap(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if primary && !dimmed {
            t.primary_border
        } else {
            t.border_strong
        }))
        .bg(rgb(if primary && !dimmed {
            t.primary_bg
        } else {
            t.card
        }))
        .text_color(rgb(if dimmed {
            t.subtle
        } else if primary {
            t.primary_text
        } else {
            t.text
        }))
        .when(primary && !dimmed, |b| b.font_weight(FontWeight::MEDIUM))
        .when(availability.enabled(), |button| {
            button
                .tab_index(0)
                .button_feedback_for(if primary {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Neutral
                })
                .focus_visible(move |s| s.border_color(rgb(t.brand)))
        })
        .map(|button| availability.describe(button))
        .when_some(leading_icon, |button, kind| {
            button.child(icon(kind, ico_color))
        })
        .child(text)
}

pub(super) fn danger_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    let t = theme();
    let text = text.into();
    let button = div().id(id);
    #[cfg(all(test, windows))]
    let button = super::repo_tabs::native_test::track(button);
    button
        .role(Role::Button)
        .aria_label(text.clone())
        .aria_disabled(!enabled)
        .h(rems(1.6875))
        .px(px(10.))
        .gap(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if enabled { t.danger_border } else { t.border }))
        .bg(rgb(if enabled { t.danger_bg } else { t.card }))
        .text_color(rgb(if enabled { t.error } else { t.subtle }))
        .when(enabled, |button| {
            button
                .tab_index(0)
                .button_feedback_for(ButtonTone::Danger)
                .focus_visible(move |s| s.border_color(rgb(t.error)))
        })
        .child(text)
}

pub(super) const SPLITTER_THICKNESS: Pixels = px(6.);

fn splitter(id: &'static str, label: &'static str, axis: gpui::Axis) -> Stateful<Div> {
    let bar = div()
        .id(id)
        .role(Role::Splitter)
        .aria_label(label)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .hover(|s| s.bg(rgb(theme().brand_bg)))
        .active(|s| s.bg(rgb(theme().brand_border)))
        .children((0..3).map(|_| {
            div()
                .size(px(2.))
                .flex_shrink_0()
                .rounded_full()
                .bg(rgb(theme().subtle))
        }));
    match axis {
        gpui::Axis::Horizontal => bar.h(SPLITTER_THICKNESS).cursor(CursorStyle::ResizeUpDown),
        gpui::Axis::Vertical => bar
            .flex_col()
            .w(SPLITTER_THICKNESS)
            .self_stretch()
            .cursor(CursorStyle::ResizeLeftRight),
    }
}

pub(super) fn horizontal_splitter(id: &'static str, label: &'static str) -> Stateful<Div> {
    splitter(id, label, gpui::Axis::Horizontal)
}

pub(super) fn vertical_splitter(id: &'static str, label: &'static str) -> Stateful<Div> {
    splitter(id, label, gpui::Axis::Vertical)
}

pub(super) const PILL_HORIZONTAL_PADDING: Pixels = px(6.);
pub(super) const PILL_TEXT_REMS: f32 = 0.6875;

pub(super) fn pill(text: impl Into<SharedString>, bg: u32, border: u32, fg: u32) -> Div {
    div()
        .flex_shrink_0()
        .px(PILL_HORIZONTAL_PADDING)
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_size(rems(PILL_TEXT_REMS))
        .line_height(rems(0.95))
        .text_color(rgb(fg))
        .child(text.into())
}

pub(super) fn workspace_tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .role(Role::Tab)
        .aria_label(label.into())
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(5.))
        .h(rems(1.5625))
        .px(px(9.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if active {
            t.border_strong
        } else {
            t.sidebar_bg
        }))
        .bg(rgb(if active { t.panel } else { t.sidebar_bg }))
        // Keep text metrics stable when selection moves between tabs.
        .text_color(rgb(if active { t.brand_text } else { t.muted }))
        .selectable_button_feedback(active)
        .focus_visible(move |tab| tab.border_color(rgb(t.brand)))
}

pub(super) fn closable_tab<V: 'static>(
    tab: Stateful<Div>,
    button: Stateful<Div>,
    cx: &Context<V>,
    close: impl Fn(&mut V, &mut Window, &mut Context<V>) + Clone + 'static,
) -> Stateful<Div> {
    // The close button blocks the parent hitbox, so both need the middle-click handler.
    #[cfg(all(test, windows))]
    let button = super::repo_tabs::native_test::track(button);
    let middle_close = close.clone();
    let middle =
        move |view: &mut V, event: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<V>| {
            if event.is_middle_click() {
                cx.stop_propagation();
                middle_close(view, window, cx);
            }
        };
    tab.on_aux_click(cx.listener(middle.clone())).child(
        button
            .block_mouse_except_scroll()
            .on_aux_click(cx.listener(middle))
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                close(view, window, cx);
            })),
    )
}

pub(super) fn workspace_tab_close(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.into())
        .size(px(16.))
        .rounded(px(3.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .text_color(rgb(theme().subtle))
        .button_feedback()
        .child("×")
}

pub(super) fn app_mark(size: f32) -> impl IntoElement {
    static MARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let image = MARK.get_or_init(|| {
        std::sync::Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::PNG,
            include_bytes!("../../../docs/design/githalo-logo.png").to_vec(),
        ))
    });
    gpui::img(image.clone()).size(px(size))
}

pub(super) fn saved_at_label(unix_secs: i64) -> String {
    chrono::DateTime::from_timestamp(unix_secs, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// Page header shared by the history, diff and saved-change workspaces.
pub(super) fn workspace_header(
    title: impl Into<SharedString>,
    context: impl Into<SharedString>,
) -> Div {
    workspace_header_with_badge(title, context, None)
}

pub(super) fn workspace_header_with_badge(
    title: impl Into<SharedString>,
    context: impl Into<SharedString>,
    badge: Option<Div>,
) -> Div {
    let title = elide(title)
        .text_size(rems(1.20))
        .line_height(rems(1.55))
        .font_weight(FontWeight::SEMIBOLD);
    let title = match badge {
        Some(badge) => div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(rems(0.55))
            .child(title)
            .child(badge),
        None => title,
    };
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(rems(1.))
        .py(rems(0.65))
        .bg(rgb(theme().panel))
        .border_b_1()
        .border_color(rgb(theme().border))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(title)
                .child(
                    elide(context)
                        .text_size(rems(0.73))
                        .text_color(rgb(theme().muted)),
                ),
        )
}

pub(super) fn workspace_empty(
    symbol: Icon,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .items_center()
        .justify_center()
        .gap(rems(0.65))
        .p(rems(1.))
        .text_center()
        .child(
            div()
                .size(rems(2.6))
                .rounded(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(theme().brand_bg))
                .child(icon_sized(symbol, theme().brand_text, 21.)),
        )
        .child(
            div()
                .text_size(rems(1.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            div()
                .max_w(rems(28.))
                .text_size(rems(0.8))
                .text_color(rgb(theme().muted))
                .child(detail.into()),
        )
}

pub(super) fn empty(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .p(px(16.))
        .text_center()
        .text_color(rgb(theme().subtle))
        .child(text.into())
}

struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        tooltip_body(self.0.clone())
    }
}

pub(super) fn tooltip_body(content: SharedString) -> Div {
    let t = theme();
    div()
        .bg(rgb(t.popup))
        .border_1()
        .border_color(rgb(t.border_strong))
        .rounded(px(5.))
        .px(px(7.))
        .py(px(3.5))
        .max_w(px(320.))
        .text_size(rems(0.72))
        .line_height(rems(1.05))
        .text_color(rgb(t.muted))
        .child(content)
}

pub(super) fn tooltip(content: String) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    let content: SharedString = content.into();
    move |_, cx| cx.new(|_| Tooltip(content.clone())).into()
}

pub(super) fn optional_icon(kind: Option<Icon>, color: u32) -> AnyElement {
    match kind {
        Some(kind) => icon(kind, color).into_any_element(),
        None => div().size(rems(1.0)).flex_shrink_0().into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::ButtonAvailability;

    #[test]
    fn checking_preserves_the_tone_but_cannot_enable_an_action() {
        use ButtonAvailability::*;
        let pending = ButtonAvailability::for_refresh(false, true);
        assert_eq!(pending, Checking);
        assert!(!pending.enabled());
        assert_eq!(ButtonAvailability::for_refresh(false, false), Disabled);
        assert_eq!(ButtonAvailability::for_refresh(true, false), Enabled);
    }
}
