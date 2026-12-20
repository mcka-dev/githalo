use githalo::tr;
use githalo::tr_format;
use std::path::PathBuf;

use githalo::code_style::DEFAULT_CODE_FONT_SIZE;
use githalo::i18n::{CommitDetailsPosition, LanguagePreference};
use githalo::theme::ThemePreference;
use githalo::updater::RELEASES_PAGE_URL;
use githalo::workspace::{Action, DailyAction, Panel};
use gpui::{
    App, ClipboardItem, Context, Div, Focusable, FontWeight, KeyBinding, Menu, MenuItem, OsAction,
    Stateful, SystemMenuType, Window, actions, div, prelude::*, px, rgb,
};

use super::commands::{Command, Invoke};
use super::components::*;
use super::file_viewer::{ProjectEntryFormKind, reveal_in_file_manager};
use super::git_access::GitRequirement;
use super::overlay::{Dialog, PathOperation, dialog_heading};
use super::{
    DesktopView, FocusSearch, OpenCommandPalette, Quit, SaveFile, StashSubTab, ToggleBranches,
    code_editor, text_field,
};

const GITHUB_URL: &str = env!("CARGO_PKG_REPOSITORY");
const ISSUES_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues");

actions!(
    app_menu,
    [
        // Application menu
        OpenAbout,
        CheckForUpdates,
        OpenSettings,
        HideApp,
        HideOtherApps,
        ShowAllApps,
        // File menu
        NewFile,
        NewFolder,
        NewGroup,
        InitRepo,
        CloneRepo,
        AddLocalRepo,
        ReloadFromDisk,
        CloseActiveTab,
        CloseRepository,
        RevealActiveRepo,
        // Edit menu
        MenuUndo,
        MenuRedo,
        MenuCut,
        MenuCopy,
        MenuPaste,
        MenuSelectAll,
        MenuFind,
        MenuReplace,
        MenuGotoLine,
        // View menu
        ToggleSidebar,
        ToggleWorkflowToolbar,
        ToggleStagedFiles,
        PreviousChange,
        NextChange,
        ToggleCommitDetails,
        SetCommitDetailsRight,
        SetCommitDetailsBottom,
        ShowPanelRepos,
        ShowPanelFiles,
        ShowPanelCommit,
        ShowPanelWorktrees,
        ShowPanelStash,
        SetDiffSideBySide,
        SetDiffUnified,
        SetThemeSystem,
        SetThemeLight,
        SetThemeDark,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        SetZoom90,
        SetZoom100,
        SetZoom110,
        SetZoom120,
        SetZoom130,
        CodeFontIncrease,
        CodeFontDecrease,
        CodeFontReset,
        SetCodeFont12,
        SetCodeFont14,
        SetCodeFont16,
        SetCodeFont18,
        ToggleDiffIgnoreWhitespace,
        ToggleDiffShowWhitespace,
        OpenCodeDiffSettings,
        // Git menu
        TriggerFetch,
        MenuNewBranch,
        MenuManageRemotes,
        MenuConfigureProxy,
        MenuManageWorktrees,
        MenuManageTags,
        MenuCreateTag,
        MenuOpenStash,
        MenuOpenShelf,
        MenuScanNested,
        // Window menu
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        // Help menu
        OpenShortcuts,
        OpenGitHub,
        OpenReleases,
        ReportIssue,
    ]
);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct AppMenuState {
    pub(super) sidebar_visible: bool,
    pub(super) show_branches_panel: bool,
    pub(super) show_commit_details: bool,
    pub(super) separate_staged_files: bool,
    pub(super) show_toolbar: bool,
    pub(super) commit_details_position: CommitDetailsPosition,
    pub(super) diff_side_by_side: bool,
    pub(super) theme_pref: ThemePreference,
    pub(super) language_pref: LanguagePreference,
    pub(super) ui_scale: u16,
    pub(super) code_font_size: u16,
    pub(super) diff_ignore_whitespace: bool,
    pub(super) diff_show_whitespace: bool,
    pub(super) panel: Panel,
}

impl Default for AppMenuState {
    fn default() -> Self {
        Self {
            sidebar_visible: true,
            show_branches_panel: false,
            show_commit_details: true,
            separate_staged_files: true,
            show_toolbar: true,
            commit_details_position: CommitDetailsPosition::Right,
            diff_side_by_side: true,
            theme_pref: ThemePreference::System,
            language_pref: LanguagePreference::System,
            ui_scale: 100,
            code_font_size: DEFAULT_CODE_FONT_SIZE,
            diff_ignore_whitespace: false,
            diff_show_whitespace: false,
            panel: Panel::Repositories,
        }
    }
}

pub(super) fn bindings() -> Vec<KeyBinding> {
    let mut bindings = vec![
        // VK_OEM_COMMA maps to a Cyrillic letter on the Russian layout.
        #[cfg(windows)]
        KeyBinding::new("ctrl-б", OpenSettings, Some("GitClient")),
        KeyBinding::new(primary_keystroke!(","), OpenSettings, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("o"), AddLocalRepo, Some("GitClient")),
        KeyBinding::new(
            primary_keystroke!("alt-", "y"),
            ReloadFromDisk,
            Some("GitClient"),
        ),
        KeyBinding::new(primary_keystroke!("w"), CloseActiveTab, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("\\"), ToggleSidebar, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("1"), ShowPanelRepos, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("2"), ShowPanelFiles, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("3"), ShowPanelCommit, Some("GitClient")),
        KeyBinding::new(
            primary_keystroke!("4"),
            ShowPanelWorktrees,
            Some("GitClient"),
        ),
        KeyBinding::new(primary_keystroke!("5"), ShowPanelStash, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("f"), MenuFind, Some("GitClient")),
        KeyBinding::new("shift-f6", PreviousChange, Some("GitClient")),
        KeyBinding::new("f6", NextChange, Some("GitClient")),
        KeyBinding::new(
            primary_keystroke!("alt-", "f"),
            MenuReplace,
            Some("GitClient"),
        ),
        KeyBinding::new(
            primary_keystroke!("g"),
            MenuGotoLine,
            Some("GitClient && !WorkflowKeys"),
        ),
        KeyBinding::new(primary_keystroke!("="), ZoomIn, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("+"), ZoomIn, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("-"), ZoomOut, Some("GitClient")),
        KeyBinding::new(primary_keystroke!("0"), ZoomReset, Some("GitClient")),
        KeyBinding::new(
            primary_keystroke!("alt-", "="),
            CodeFontIncrease,
            Some("GitClient"),
        ),
        KeyBinding::new(
            primary_keystroke!("alt-", "+"),
            CodeFontIncrease,
            Some("GitClient"),
        ),
        KeyBinding::new(
            primary_keystroke!("alt-", "-"),
            CodeFontDecrease,
            Some("GitClient"),
        ),
        KeyBinding::new(
            primary_keystroke!("alt-", "0"),
            CodeFontReset,
            Some("GitClient"),
        ),
        KeyBinding::new(
            primary_keystroke!("m"),
            MinimizeWindow,
            Some("GitClient && !WorkflowKeys"),
        ),
    ];
    if cfg!(windows) {
        bindings.push(KeyBinding::new(
            "ctrl-f4",
            CloseRepository,
            Some("GitClient && WorkflowKeys"),
        ));
    }
    if cfg!(target_os = "macos") {
        bindings.extend([
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOtherApps, None),
            KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, Some("GitClient")),
        ]);
    } else {
        bindings.push(KeyBinding::new("f11", ToggleFullScreen, Some("GitClient")));
    }
    bindings
}

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());

    // App-level actions that work even when no window element handles them
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApps, cx| cx.unhide_other_apps());
    cx.on_action(|_: &OpenGitHub, cx| cx.open_url(GITHUB_URL));
    cx.on_action(|_: &OpenReleases, cx| cx.open_url(RELEASES_PAGE_URL));
    cx.on_action(|_: &ReportIssue, cx| cx.open_url(ISSUES_URL));
}

#[cfg(windows)]
pub(super) fn shortcut_hint(action: &dyn gpui::Action, profile: bool) -> &'static str {
    let a = action.as_any();
    macro_rules! hint {
        ($($ty:ty => $key:expr),+ $(,)?) => {$(if a.is::<$ty>() { return $key; })+};
    }
    if profile {
        hint!(CloseRepository => "Ctrl+F4");
    }
    hint!(PreviousChange => "Shift+F6", NextChange => "F6");
    hint!(AddLocalRepo=>"Ctrl+O",SaveFile=>"Ctrl+S",OpenSettings=>"Ctrl+,",CloseActiveTab=>"Ctrl+W",MenuUndo=>"Ctrl+Z",MenuRedo=>"Ctrl+Y",MenuCopy=>"Ctrl+C",MenuCut=>"Ctrl+X",MenuPaste=>"Ctrl+V",MenuSelectAll=>"Ctrl+A",MenuFind=>"Ctrl+F",MenuReplace=>"Ctrl+Alt+F",ShowPanelRepos=>"Ctrl+1",ShowPanelFiles=>"Ctrl+2",ShowPanelCommit=>"Ctrl+3",ShowPanelWorktrees=>"Ctrl+4",ShowPanelStash=>"Ctrl+5",ToggleBranches=>"Ctrl+B",OpenCommandPalette=>"Ctrl+Shift+P",ToggleFullScreen=>"F11",ZoomIn=>"Ctrl++",ZoomOut=>"Ctrl+-",ZoomReset=>"Ctrl+0");
    if !profile {
        hint!(MenuGotoLine=>"Ctrl+G",MinimizeWindow=>"Ctrl+M",FocusSearch=>"Ctrl+L");
    }
    ""
}

fn command(c: Command) -> MenuItem {
    MenuItem::action(c.label(), Invoke(c))
}

pub(super) fn set_menus(cx: &mut App, state: AppMenuState) {
    cx.set_menus(build_menus(state));
}

fn build_menus(state: AppMenuState) -> Vec<Menu> {
    let reveal_label = if cfg!(target_os = "macos") {
        tr!(COMMON_REVEAL_REPOSITORY_FINDER)
    } else {
        tr!(COMMON_REVEAL_REPOSITORY_FILE_MANAGER)
    };

    let mut app_items = vec![
        MenuItem::action(tr!(COMMON_ABOUT_GITHALO), OpenAbout),
        MenuItem::action(tr!(MENU_CHECK_UPDATES_ACTION), CheckForUpdates),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_SETTINGS_ACTION), OpenSettings),
    ];
    if cfg!(target_os = "macos") {
        app_items.extend([
            MenuItem::separator(),
            MenuItem::os_submenu(tr!(MENU_SERVICES), SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(tr!(MENU_HIDE_GITHALO), HideApp),
            MenuItem::action(tr!(MENU_HIDE_OTHERS), HideOtherApps),
            MenuItem::action(tr!(MENU_SHOW_ALL), ShowAllApps),
        ]);
    }
    app_items.extend([
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_QUIT_GITHALO), Quit),
    ]);

    let file_menu = Menu::new(tr!(COMMON_REPOSITORY)).items([
        MenuItem::submenu(Menu::new(tr!(MENU_NEW)).items([
            MenuItem::action(tr!(COMMON_NEW_FILE_ACTION), NewFile),
            MenuItem::action(tr!(COMMON_NEW_FOLDER_ACTION), NewFolder),
            MenuItem::separator(),
            MenuItem::action(tr!(COMMON_NEW_REPOSITORY_GROUP_ACTION), NewGroup),
            MenuItem::action(tr!(MENU_INITIALIZE_REPOSITORY_ACTION), InitRepo),
            MenuItem::action(tr!(MENU_CLONE_REPOSITORY_ACTION), CloneRepo),
        ])),
        MenuItem::action(tr!(WORKFLOW_OPEN_REPO), AddLocalRepo),
        MenuItem::action(reveal_label, RevealActiveRepo),
        command(Command::Refresh),
        command(Command::RepoSettings),
        MenuItem::separator(),
        MenuItem::action(tr!(COMMON_SAVE), SaveFile),
        MenuItem::action(tr!(MENU_RELOAD_ALL_DISK), ReloadFromDisk),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_CLOSE_ACTIVE_TAB), CloseActiveTab),
        MenuItem::action(tr!(WORKFLOW_CLOSE_REPO), CloseRepository),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_QUIT_GITHALO), Quit),
    ]);

    let edit_menu = Menu::new(tr!(COMMON_EDIT)).items([
        MenuItem::os_action(tr!(MENU_UNDO), MenuUndo, OsAction::Undo),
        MenuItem::os_action(tr!(MENU_REDO), MenuRedo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action(tr!(MENU_CUT), MenuCut, OsAction::Cut),
        MenuItem::os_action(tr!(COMMON_COPY), MenuCopy, OsAction::Copy),
        MenuItem::os_action(tr!(MENU_PASTE), MenuPaste, OsAction::Paste),
        MenuItem::os_action(tr!(COMMON_SELECT_ALL), MenuSelectAll, OsAction::SelectAll),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_FIND_FILE_ACTION), MenuFind),
        MenuItem::action(tr!(MENU_REPLACE_FILE_ACTION), MenuReplace),
        MenuItem::action(tr!(MENU_GO_LINE_ACTION), MenuGotoLine),
        MenuItem::action(tr!(MENU_SEARCH_COMMIT_LOG_ACTION), FocusSearch),
        MenuItem::separator(),
        command(Command::CopyName),
        command(Command::CopyPath),
        command(Command::CopyRelative),
        MenuItem::separator(),
        MenuItem::action(tr!(WORKFLOW_PREFERENCES), OpenSettings),
    ]);

    let view_menu = Menu::new(tr!(MENU_VIEW)).items([
        MenuItem::action(tr!(COMMON_PREVIOUS_DIFFERENCE), PreviousChange),
        MenuItem::action(tr!(COMMON_NEXT_DIFFERENCE), NextChange),
        MenuItem::separator(),
        MenuItem::action(tr!(WORKFLOW_GRAPH), ShowPanelRepos)
            .checked(state.panel == Panel::Repositories),
        MenuItem::action(tr!(COMMIT_WORKING_TREE), ShowPanelCommit)
            .checked(state.panel == Panel::Commit),
        command(Command::Refresh),
        #[cfg(windows)]
        MenuItem::action(tr!(WORKFLOW_SHOW_TOOLBAR), ToggleWorkflowToolbar)
            .checked(state.show_toolbar),
        MenuItem::action(tr!(WORKFLOW_SEPARATE_INDEX), ToggleStagedFiles)
            .checked(state.separate_staged_files),
        command(Command::Show),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_FIND_ACTION_ACTION), OpenCommandPalette),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_SIDEBAR), ToggleSidebar).checked(state.sidebar_visible),
        MenuItem::action(tr!(MENU_STANDALONE_BRANCHES_COLUMN), ToggleBranches)
            .checked(state.show_branches_panel),
        MenuItem::action(tr!(MENU_COMMIT_DETAILS), ToggleCommitDetails)
            .checked(state.show_commit_details),
        MenuItem::submenu(
            Menu::new(tr!(MENU_COMMIT_DETAILS_POSITION)).items([
                MenuItem::action(tr!(COMMON_RIGHT), SetCommitDetailsRight)
                    .checked(state.commit_details_position == CommitDetailsPosition::Right),
                MenuItem::action(tr!(COMMON_BOTTOM), SetCommitDetailsBottom)
                    .checked(state.commit_details_position == CommitDetailsPosition::Bottom),
            ]),
        ),
        MenuItem::separator(),
        MenuItem::submenu(
            Menu::new(tr!(MENU_SIDEBAR_PANELS)).items([
                MenuItem::action(tr!(COMMON_REPOSITORIES), ShowPanelRepos)
                    .checked(state.panel == Panel::Repositories),
                MenuItem::action(tr!(MENU_PROJECT_FILES), ShowPanelFiles)
                    .checked(state.panel == Panel::ProjectFiles),
                MenuItem::action(tr!(MENU_COMMIT), ShowPanelCommit)
                    .checked(state.panel == Panel::Commit),
                MenuItem::action(tr!(MENU_WORKTREE), ShowPanelWorktrees)
                    .checked(state.panel == Panel::Worktrees),
                MenuItem::action("Stash / Shelf", ShowPanelStash)
                    .checked(state.panel == Panel::Stash),
            ]),
        ),
        MenuItem::submenu(
            Menu::new(tr!(MENU_DIFF_LAYOUT)).items([
                MenuItem::action(tr!(MENU_SIDE_SIDE), SetDiffSideBySide)
                    .checked(state.diff_side_by_side),
                MenuItem::action(tr!(COMMON_UNIFIED), SetDiffUnified)
                    .checked(!state.diff_side_by_side),
                MenuItem::separator(),
                MenuItem::action(
                    tr!(COMMON_IGNORE_WHITESPACE_CHANGES),
                    ToggleDiffIgnoreWhitespace,
                )
                .checked(state.diff_ignore_whitespace),
                MenuItem::action(
                    tr!(COMMON_SHOW_WHITESPACE_CHARACTERS),
                    ToggleDiffShowWhitespace,
                )
                .checked(state.diff_show_whitespace),
            ]),
        ),
        MenuItem::submenu(
            Menu::new(tr!(MENU_APPEARANCE)).items([
                MenuItem::action(tr!(MENU_FOLLOW_SYSTEM), SetThemeSystem)
                    .checked(state.theme_pref == ThemePreference::System),
                MenuItem::action(tr!(MENU_LIGHT), SetThemeLight)
                    .checked(state.theme_pref == ThemePreference::Light),
                MenuItem::action(tr!(MENU_DARK), SetThemeDark)
                    .checked(state.theme_pref == ThemePreference::Dark),
            ]),
        ),
        MenuItem::submenu(Menu::new(tr!(MENU_INTERFACE_SCALE)).items([
            MenuItem::action(tr!(MENU_ZOOM), ZoomIn),
            MenuItem::action(tr!(MENU_ZOOM_OUT), ZoomOut),
            MenuItem::action(tr!(MENU_ACTUAL_SIZE_100), ZoomReset),
            MenuItem::separator(),
            MenuItem::action("90%", SetZoom90).checked(state.ui_scale == 90),
            MenuItem::action("100%", SetZoom100).checked(state.ui_scale == 100),
            MenuItem::action("110%", SetZoom110).checked(state.ui_scale == 110),
            MenuItem::action("120%", SetZoom120).checked(state.ui_scale == 120),
            MenuItem::action("130%", SetZoom130).checked(state.ui_scale == 130),
        ])),
        MenuItem::submenu(Menu::new(tr!(COMMON_CODE_FONT_SIZE)).items([
            MenuItem::action(tr!(MENU_INCREASE_CODE_FONT), CodeFontIncrease),
            MenuItem::action(tr!(MENU_DECREASE_CODE_FONT), CodeFontDecrease),
            MenuItem::action(tr!(MENU_RESET_CODE_FONT_13PX), CodeFontReset),
            MenuItem::separator(),
            MenuItem::action("12px", SetCodeFont12).checked(state.code_font_size == 12),
            MenuItem::action("14px", SetCodeFont14).checked(state.code_font_size == 14),
            MenuItem::action("16px", SetCodeFont16).checked(state.code_font_size == 16),
            MenuItem::action("18px", SetCodeFont18).checked(state.code_font_size == 18),
            MenuItem::separator(),
            MenuItem::action(tr!(MENU_CODE_DIFF_SETTINGS_ACTION), OpenCodeDiffSettings),
        ])),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_TOGGLE_FULL_SCREEN), ToggleFullScreen),
    ]);

    let remote_menu = Menu::new(tr!(COMMON_REMOTE)).items([
        command(Command::Pull),
        command(Command::Sync),
        command(Command::Push),
        command(Command::PushTo),
        command(Command::Fetch),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_MANAGE_REMOTES_ACTION), MenuManageRemotes),
        MenuItem::action(
            tr!(COMMON_CONFIGURE_REPOSITORY_PROXY_ACTION),
            MenuConfigureProxy,
        ),
    ]);
    let branch_menu = Menu::new(tr!(BRANCH_MENU_BRANCH)).items([
        command(Command::Checkout),
        command(Command::Switch),
        command(Command::NewBranch),
        MenuItem::separator(),
        command(Command::Merge),
        command(Command::Rebase),
        command(Command::Pick),
        command(Command::Revert),
        command(Command::Reset),
        command(Command::ResetAdvanced),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_NEW_TAG_ACTION), MenuCreateTag),
        MenuItem::action(tr!(COMMON_MANAGE_TAGS_ACTION), MenuManageTags),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_MANAGE_WORKTREES_ACTION), MenuManageWorktrees),
    ]);
    let local_menu = Menu::new(tr!(COMMON_LOCAL)).items([
        command(Command::Commit),
        MenuItem::separator(),
        command(Command::Stage),
        command(Command::Unstage),
        command(Command::Index),
        command(Command::Rename),
        MenuItem::separator(),
        command(Command::Conflict),
        command(Command::Resolve),
        command(Command::Ignore),
        command(Command::SetExec),
        command(Command::UnsetExec),
        command(Command::Assume),
        command(Command::Skip),
        MenuItem::separator(),
        command(Command::UndoLastCommit),
        MenuItem::separator(),
        command(Command::Discard),
        command(Command::Clean),
        command(Command::Remove),
        command(Command::Delete),
        MenuItem::separator(),
        command(Command::SaveStash),
        command(Command::StashSelection),
        command(Command::ApplyStash),
        MenuItem::action(tr!(MENU_SHELVE_CHANGES_ACTION), MenuOpenShelf),
        MenuItem::action(tr!(COMMON_SCAN_NESTED_REPOSITORIES_ACTION), MenuScanNested),
    ]);

    let query_menu = Menu::new(tr!(WORKFLOW_QUERY)).items([
        command(Command::Show),
        command(Command::Log),
        command(Command::Blame),
        command(Command::Investigate),
        MenuItem::action(tr!(MENU_SEARCH_COMMIT_LOG_ACTION), FocusSearch),
    ]);
    let tools_menu = Menu::new(tr!(WORKFLOW_TOOLS)).items([
        command(Command::Flow),
        MenuItem::action(tr!(MENU_FIND_ACTION_ACTION), OpenCommandPalette),
        MenuItem::action(tr!(MENU_CODE_DIFF_SETTINGS_ACTION), OpenCodeDiffSettings),
        MenuItem::action(tr!(MENU_SETTINGS_ACTION), OpenSettings),
    ]);
    let window_menu = Menu::new(tr!(MENU_WINDOW)).items([
        command(Command::RepoLog),
        MenuItem::action(tr!(COMMON_MINIMIZE), MinimizeWindow),
        MenuItem::action(tr!(MENU_ZOOM_MENU), ZoomWindow),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_TOGGLE_FULL_SCREEN), ToggleFullScreen),
    ]);

    let help_menu = Menu::new(tr!(MENU_HELP)).items([
        MenuItem::action(tr!(MENU_KEYBOARD_SHORTCUTS_ACTION), OpenShortcuts),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_GITHALO_GITHUB), OpenGitHub),
        MenuItem::action(tr!(MENU_RELEASES_CHANGELOG), OpenReleases),
        MenuItem::action(tr!(MENU_REPORT_ISSUE_ACTION), ReportIssue),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_CHECK_UPDATES_ACTION), CheckForUpdates),
        MenuItem::action(tr!(COMMON_ABOUT_GITHALO), OpenAbout),
    ]);

    vec![
        #[cfg(not(windows))]
        Menu::new("GitHalo").items(app_items),
        file_menu,
        edit_menu,
        view_menu,
        remote_menu,
        local_menu,
        branch_menu,
        query_menu,
        tools_menu,
        Menu::new(tr!(WORKFLOW_REVIEW)).items([command(Command::Review)]),
        window_menu,
        help_menu,
    ]
}

fn git_requirement(action: &dyn gpui::Action) -> GitRequirement {
    let a = action.as_any();
    if a.is::<InitRepo>() || a.is::<CloneRepo>() {
        return GitRequirement::Create;
    }
    if a.is::<TriggerFetch>() || a.is::<MenuScanNested>() {
        return GitRequirement::SelectedRepo;
    }
    if a.is::<MenuNewBranch>()
        || a.is::<MenuCreateTag>()
        || a.is::<MenuManageTags>()
        || a.is::<MenuManageRemotes>()
        || a.is::<MenuManageWorktrees>()
        || a.is::<MenuOpenStash>()
        || a.is::<MenuOpenShelf>()
    {
        return GitRequirement::ActiveWorktree;
    }
    GitRequirement::None
}

impl DesktopView {
    pub(super) fn git_menu_action_enabled(&self, action: &dyn gpui::Action) -> bool {
        git_requirement(action).met(self)
    }

    pub(super) fn menu_state(&self) -> AppMenuState {
        AppMenuState {
            sidebar_visible: self.board_visible(),
            show_branches_panel: self.show_branches_panel,
            separate_staged_files: self.commit_staging_view,
            show_toolbar: self.show_workflow_toolbar,
            show_commit_details: self.show_commit_details,
            commit_details_position: self.commit_details_position,
            diff_side_by_side: self.diff_side_by_side,
            theme_pref: self.theme_pref,
            language_pref: self.language_pref,
            ui_scale: self.ui_scale,
            code_font_size: self.code_font_size,
            diff_ignore_whitespace: self.diff_ignore_whitespace,
            diff_show_whitespace: self.diff_show_whitespace,
            panel: self.repo_view_panel(),
        }
    }

    pub(super) fn refresh_app_menus(&self, cx: &mut Context<Self>) {
        // Rebuilding the native application menu on every tab click is costly.
        // Its commands resolve the active target at invocation, not at construction.
        let state = self.menu_state();
        if self.installed_menu.get() != Some(state) {
            set_menus(cx, state);
            #[cfg(windows)]
            self.menu_titles.replace(
                cx.get_menus()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| m.name)
                    .collect(),
            );
            self.installed_menu.set(Some(state));
        }
    }

    pub(super) fn attach_menu_actions(
        &self,
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.on_action(cx.listener(|view, _: &OpenAbout, window, cx| {
            if view.overlay.is_none() {
                view.open_confirmation(Dialog::About, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &CheckForUpdates, window, cx| {
            if view.overlay.is_none() {
                view.open_update_dialog(window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &OpenSettings, window, cx| {
            if view.overlay.is_none() {
                view.open_settings_dialog(window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &OpenShortcuts, window, cx| {
            if view.overlay.is_none() {
                view.open_confirmation(Dialog::Shortcuts, window, cx);
            }
        }))
        // File menu actions
        .on_action(cx.listener(|view, _: &NewFile, window, cx| {
            if view.overlay.is_none() && view.active_worktree().is_some() {
                view.open_project_entry_form(
                    ProjectEntryFormKind::NewFile,
                    PathBuf::new(),
                    None,
                    window,
                    cx,
                );
            }
        }))
        .on_action(cx.listener(|view, _: &NewFolder, window, cx| {
            if view.overlay.is_none() && view.active_worktree().is_some() {
                view.open_project_entry_form(
                    ProjectEntryFormKind::NewDir,
                    PathBuf::new(),
                    None,
                    window,
                    cx,
                );
            }
        }))
        .on_action(cx.listener(|view, _: &NewGroup, window, cx| {
            if view.overlay.is_none() {
                view.open_group_name(None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &InitRepo, window, cx| {
            if view.overlay.is_none() {
                view.open_init_dialog(None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &CloneRepo, window, cx| {
            if view.overlay.is_none() {
                view.open_clone_dialog(None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &AddLocalRepo, window, cx| {
            if view.overlay.is_none() {
                view.select_path(PathOperation::Add(None), window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ReloadFromDisk, window, cx| {
            if view.overlay.is_some() {
                return;
            }
            if let Some(path) = view.workspace.active_project_file.clone()
                && view.file_viewer_ui.is_dirty(&path, cx)
            {
                view.request_reload_project_file(path, window, cx);
                return;
            }
            view.dispatch(Action::Reload, cx);
            if let Some(path) = view.workspace.active_project_file.clone() {
                view.force_reload_project_file(path, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &CloseActiveTab, window, cx| {
            if view.popup_menu_visible {
                view.close_popup_menu(cx);
            } else if view.overlay.is_some() {
                view.close_overlay(window, cx);
            } else if let Some(active_id) = view.custom_tabs.active_id {
                view.custom_tabs.close(active_id);
                cx.notify();
            } else if view.working_patch_open() {
                view.dispatch_daily(DailyAction::CloseChange, cx);
            } else if view.stash_patch_open() {
                view.close_stash_patch(cx);
            } else if view.shelf_patch_open() {
                view.close_shelf_patch(cx);
            } else if view.commit_diff_expanded && view.workspace.selected_file.is_some() {
                view.commit_diff_expanded = false;
                cx.notify();
            } else if let Some(path) = view.workspace.active_project_file.clone() {
                view.request_close_project_file(path, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &CloseRepository, window, cx| {
            if view.overlay.is_none()
                && !view.popup_menu_visible
                && let Some(id) = view.workspace.selected
            {
                view.close_repo_tab(id, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &RevealActiveRepo, _, cx| {
            if view.overlay.is_none()
                && let Some(target) = view.active_worktree()
                && let Err(err) = reveal_in_file_manager(&target.root, cx)
            {
                view.notice = Some(err);
                cx.notify();
            }
        }))
        // Edit menu routing (smart dispatch between CodeEditor, CommitLog, and TextField)
        .on_action(cx.listener(|view, _: &MenuUndo, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Undo), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Undo), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuRedo, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Redo), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Redo), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuCut, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Cut), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Cut), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuCopy, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Copy), cx);
            } else if view.focus.is_focused(window) && view.try_copy_diff_selection(cx) {
            } else {
                window.dispatch_action(Box::new(text_field::Copy), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuPaste, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Paste), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Paste), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuSelectAll, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::SelectAll), cx);
            } else if view.log_focus.is_focused(window) {
                window.dispatch_action(Box::new(super::LogSelectAll), cx);
            } else if view.focus.is_focused(window) && view.try_select_all_diff(cx) {
            } else {
                window.dispatch_action(Box::new(text_field::SelectAll), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuFind, window, cx| {
            if view.overlay.is_some() {
                return;
            }
            if view.active_open_project_file().is_some() {
                view.open_editor_find_bar(false, None, window, cx);
            } else {
                view.search.focus_handle(cx).focus(window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuReplace, window, cx| {
            if view.overlay.is_none() && view.active_open_project_file().is_some() {
                view.open_editor_find_bar(true, None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuGotoLine, window, cx| {
            if view.overlay.is_none() && view.active_open_project_file().is_some() {
                view.open_editor_goto_bar(window, cx);
            }
        }))
        // View menu actions
        .on_action(cx.listener(|view, _: &ToggleWorkflowToolbar, _, cx| {
            if cfg!(windows) && view.overlay.is_none() {
                view.show_workflow_toolbar = !view.show_workflow_toolbar;
                view.save_preferences();
                view.refresh_app_menus(cx);
                cx.notify();
            }
        }))
        .on_action(cx.listener(|view, _: &ToggleStagedFiles, _, cx| {
            if view.overlay.is_none() {
                view.toggle_separate_staged_files(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &PreviousChange, _, cx| {
            view.navigate_change(-1, cx);
        }))
        .on_action(cx.listener(|view, _: &NextChange, _, cx| {
            view.navigate_change(1, cx);
        }))
        .on_action(cx.listener(|view, _: &ToggleSidebar, _, cx| {
            if view.overlay.is_none() {
                view.toggle_library(cx);
                view.refresh_app_menus(cx);
                cx.notify();
            }
        }))
        .on_action(cx.listener(|view, _: &ToggleCommitDetails, _, cx| {
            if view.overlay.is_none() {
                view.show_commit_details = !view.show_commit_details;
                view.save_preferences();
                view.refresh_app_menus(cx);
                cx.notify();
            }
        }))
        .on_action(cx.listener(|view, _: &SetCommitDetailsRight, _, cx| {
            if view.overlay.is_none() {
                view.set_commit_details_position(CommitDetailsPosition::Right, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &SetCommitDetailsBottom, _, cx| {
            if view.overlay.is_none() {
                view.set_commit_details_position(CommitDetailsPosition::Bottom, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelRepos, _, cx| {
            if view.overlay.is_none() {
                view.sidebar_visible = true;
                view.show_repo_view(Panel::Repositories, cx);
                view.repo_tabs.drawer = view.repo_tabs.narrow;
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelFiles, _, cx| {
            if view.overlay.is_none() {
                view.show_repo_view(Panel::ProjectFiles, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelCommit, _, cx| {
            if view.overlay.is_none() {
                view.show_repo_view(Panel::Commit, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelWorktrees, _, cx| {
            if view.overlay.is_none() {
                view.show_repo_view(Panel::Worktrees, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelStash, _, cx| {
            if view.overlay.is_none() {
                view.open_stash_panel(None, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &SetDiffSideBySide, _, cx| {
            view.set_diff_side_by_side(true, cx);
            view.refresh_app_menus(cx);
        }))
        .on_action(cx.listener(|view, _: &SetDiffUnified, _, cx| {
            view.set_diff_side_by_side(false, cx);
            view.refresh_app_menus(cx);
        }))
        .on_action(cx.listener(|view, _: &SetThemeSystem, window, cx| {
            view.set_theme(ThemePreference::System, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetThemeLight, window, cx| {
            view.set_theme(ThemePreference::Light, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetThemeDark, window, cx| {
            view.set_theme(ThemePreference::Dark, window, cx);
        }))
        .on_action(cx.listener(|view, _: &ZoomIn, window, cx| {
            view.step_ui_scale(10, window, cx);
        }))
        .on_action(cx.listener(|view, _: &ZoomOut, window, cx| {
            view.step_ui_scale(-10, window, cx);
        }))
        .on_action(cx.listener(|view, _: &ZoomReset, window, cx| {
            view.set_ui_scale(100, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom90, window, cx| {
            view.set_ui_scale(90, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom100, window, cx| {
            view.set_ui_scale(100, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom110, window, cx| {
            view.set_ui_scale(110, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom120, window, cx| {
            view.set_ui_scale(120, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom130, window, cx| {
            view.set_ui_scale(130, window, cx);
        }))
        .on_action(cx.listener(|view, _: &CodeFontIncrease, _, cx| {
            view.step_code_font_size(1, cx);
        }))
        .on_action(cx.listener(|view, _: &CodeFontDecrease, _, cx| {
            view.step_code_font_size(-1, cx);
        }))
        .on_action(cx.listener(|view, _: &CodeFontReset, _, cx| {
            view.set_code_font_size(DEFAULT_CODE_FONT_SIZE, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont12, _, cx| {
            view.set_code_font_size(12, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont14, _, cx| {
            view.set_code_font_size(14, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont16, _, cx| {
            view.set_code_font_size(16, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont18, _, cx| {
            view.set_code_font_size(18, cx);
        }))
        .on_action(cx.listener(|view, _: &ToggleDiffIgnoreWhitespace, _, cx| {
            view.set_diff_ignore_whitespace(!view.diff_ignore_whitespace, cx);
        }))
        .on_action(cx.listener(|view, _: &ToggleDiffShowWhitespace, _, cx| {
            view.set_diff_show_whitespace(!view.diff_show_whitespace, cx);
        }))
        .on_action(cx.listener(|view, _: &OpenCodeDiffSettings, window, cx| {
            if view.overlay.is_none() {
                view.open_code_diff_settings_dialog(window, cx);
            }
        }))
        // Git menu actions
        .on_action(cx.listener(|view, action: &TriggerFetch, _, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_none()
                && let Some(id) = view.workspace.selected
            {
                view.dispatch(Action::FetchRepo(id), cx);
            }
        }))
        .on_action(cx.listener(|view, action: &MenuNewBranch, window, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_some() {
                return;
            }
            if let Some(snapshot) = view.active_branch_snapshot() {
                view.open_branch_form(snapshot, window, cx);
            } else if view.active_worktree().is_some() {
                view.pending_open_new_branch = true;
                view.dispatch_daily(DailyAction::LoadBranches, cx);
            }
        }))
        .on_action(cx.listener(|view, action: &MenuCreateTag, window, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_none()
                && let Some(oid) = view
                    .workspace
                    .selected_commit
                    .clone()
                    .or_else(|| view.workspace.commits.first().map(|c| c.oid.clone()))
            {
                view.open_create_tag_dialog(oid, window, cx);
            }
        }))
        .on_action(cx.listener(|view, action: &MenuManageTags, window, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_none()
                && let Some(target) = view.active_worktree().cloned()
            {
                view.open_tags_dialog(target, None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, action: &MenuManageRemotes, window, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_none()
                && let Some(target) = view.active_worktree().cloned()
            {
                view.open_remotes_dialog(target, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuConfigureProxy, window, cx| {
            if view.overlay.is_none()
                && let Some(id) = view.workspace.selected
                && let Some(repo) = view.workspace.repo(id)
            {
                let name = repo.name.clone();
                let root = repo.target.root.clone();
                view.open_proxy_dialog(Some((Some(id), name, root)), false, window, cx);
            }
        }))
        .on_action(cx.listener(|view, action: &MenuManageWorktrees, _, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_none() && view.active_worktree().is_some() {
                view.show_repo_view(Panel::Worktrees, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, action: &MenuOpenStash, _, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_some() {
                return;
            }
            view.open_stash_panel(Some(StashSubTab::Stash), cx);
            view.pending_open_stash_save = view.active_worktree().is_some();
        }))
        .on_action(cx.listener(|view, action: &MenuOpenShelf, window, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_some() {
                return;
            }
            view.open_stash_panel(Some(StashSubTab::Shelf), cx);
            view.open_shelve_dialog(Vec::new(), window, cx);
        }))
        .on_action(cx.listener(|view, action: &MenuScanNested, _, cx| {
            if !view.git_menu_action_enabled(action) {
                return;
            }
            if view.overlay.is_none()
                && let Some(id) = view.workspace.selected
            {
                view.dispatch(Action::ScanNested(id), cx);
            }
        }))
        // Window menu actions
        .on_action(|_: &MinimizeWindow, window, _| {
            window.minimize_window();
        })
        .on_action(|_: &ZoomWindow, window, _| {
            window.zoom_window();
        })
        .on_action(|_: &ToggleFullScreen, window, _| {
            window.toggle_fullscreen();
        })
    }

    fn code_editor_is_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.active_code_editor()
            .is_some_and(|ed| ed.focus_handle(cx).is_focused(window))
    }

    pub(super) fn about_dialog(&self, cx: &mut Context<Self>) -> Div {
        let version = env!("CARGO_PKG_VERSION");
        let diag = tr_format!(
            MenuDiagnostics,
            version,
            value = std::env::consts::OS,
            value_other = std::env::consts::ARCH,
            github_url = GITHUB_URL
        );
        let diag_copy = diag.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(dialog_heading("GitHalo"))
                    .child(pill(
                        format!("v{version}"),
                        theme().accent_bg,
                        theme().accent_border,
                        theme().link,
                    )),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(theme().muted))
                    .line_height(px(18.))
                    .child(tr!(MENU_FAST_OPEN_SOURCE_NATIVE_DESKTOP_GIT_CLIENT))
                    .child(div().child(tr!(WORKFLOW_ABOUT))),
            )
            .child(
                div()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(11.5))
                    .text_color(rgb(theme().subtle))
                    .child(format!("{}: Rust 2024 + GPUI + syntect", tr!(MENU_ENGINE)))
                    .child(format!(
                        "{}: {} ({})",
                        tr!(MENU_PLATFORM),
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    ))
                    .child(format!("{}: Apache License 2.0", tr!(MENU_LICENSE))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("about-copy-info", tr!(MENU_COPY_VERSION_INFO), false)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(diag_copy.clone()));
                                view.notice =
                                    Some(tr!(MENU_COPIED_VERSION_INFO_CLIPBOARD).to_owned());
                                cx.notify();
                            })),
                    )
                    .child(
                        text_button("about-check-updates", tr!(MENU_CHECK_UPDATES_ACTION), false)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_update_dialog(window, cx);
                            })),
                    )
                    .child(
                        text_button("about-github", "GitHub", false).on_click(cx.listener(
                            |_, _, _, cx| {
                                cx.open_url(GITHUB_URL);
                            },
                        )),
                    )
                    .child(
                        text_button("about-close", tr!(COMMON_CLOSE), true).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            )
    }

    pub(super) fn shortcuts_dialog(&self, cx: &mut Context<Self>) -> Div {
        let m = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let shift_primary = primary_key!(shift);
        let shift = if cfg!(target_os = "macos") {
            "⇧"
        } else {
            "Shift"
        };
        let opt = if cfg!(target_os = "macos") {
            "⌥"
        } else {
            "Alt+"
        };
        let mut sections: Vec<(&'static str, Vec<(String, &'static str)>)> = vec![
            (
                tr!(MENU_GENERAL_LAYOUT),
                vec![
                    (format!("{shift_primary}P"), tr!(MENU_SEARCH_MORE_ACTIONS)),
                    (format!("{m},"), tr!(MENU_OPEN_SETTINGS)),
                    (format!("{m}O"), tr!(MENU_ADD_LOCAL_REPOSITORY)),
                    (format!("{m}\\"), tr!(MENU_TOGGLE_SIDEBAR)),
                    (format!("{m}1 – {m}5"), tr!(MENU_SWITCH_SIDEBAR_PANELS)),
                    (format!("{m}B"), tr!(MENU_TOGGLE_BRANCHES_PANEL)),
                    (format!("{m}W"), tr!(MENU_CLOSE_ACTIVE_TAB_DIALOG)),
                    (
                        format!("{m}= / {m}- / {m}0"),
                        tr!(MENU_ZOOM_OUT_RESET_SCALE),
                    ),
                    (
                        format!("{opt}{m}= / {opt}{m}- / {opt}{m}0"),
                        tr!(MENU_INCREASE_DECREASE_RESET_CODE_FONT_SIZE),
                    ),
                ],
            ),
            (
                tr!(MENU_GIT_WORKFLOWS),
                vec![
                    (format!("{m}K"), tr!(MENU_OPEN_COMMIT_PANEL)),
                    (format!("{m}Enter"), tr!(MENU_COMMIT_COMMIT_BOX)),
                    (format!("{shift_primary}Enter"), tr!(MENU_COMMIT_PUSH)),
                    (
                        format!("{m}T / {shift_primary}T"),
                        if self.workflow_keys {
                            tr!(WORKFLOW_KEYS_HINT)
                        } else {
                            tr!(MENU_PULL_FETCH)
                        },
                    ),
                    (format!("{shift_primary}K"), tr!(MENU_PUSH)),
                    (
                        format!("{m}L"),
                        if self.workflow_keys {
                            tr!(WORKFLOW_LOG)
                        } else {
                            tr!(MENU_SEARCH_COMMIT_LOG)
                        },
                    ),
                    ("F4".to_owned(), tr!(WORKFLOW_COMPARE)),
                    (format!("{m}{opt}T"), tr!(WORKFLOW_INDEX)),
                    (
                        format!("{shift} / {m}Click · {shift} ↑/↓"),
                        tr!(MENU_MULTI_SELECT_COMMITS_COMBINED_DIFF),
                    ),
                ],
            ),
            (
                tr!(MENU_CODE_EDITOR),
                vec![
                    (format!("{m}S"), tr!(MENU_SAVE_ACTIVE_FILE)),
                    (format!("{m}F / {opt}{m}F"), tr!(MENU_FIND_REPLACE_FILE)),
                    (format!("{m}G"), tr!(MENU_GO_LINE)),
                    ("F3".to_owned(), tr!(MENU_TOGGLE_LINE_BOOKMARK)),
                    (format!("{m}Z / {shift_primary}Z"), tr!(MENU_UNDO_REDO)),
                    ("Tab / ⇧Tab".to_owned(), tr!(MENU_INDENT_OUTDENT)),
                    (
                        format!("{shift_primary}V"),
                        tr!(MENU_TOGGLE_MARKDOWN_SPLIT_PREVIEW),
                    ),
                ],
            ),
        ];

        if self.workflow_keys {
            use Command::*;
            for (title, commands) in [
                (
                    tr!(COMMIT_WORKING_TREE),
                    &[
                        Stage,
                        Unstage,
                        Index,
                        Show,
                        Blame,
                        Discard,
                        Ignore,
                        Rename,
                        Delete,
                        CopyPath,
                        CopyRelative,
                    ][..],
                ),
                (
                    tr!(BRANCH_MENU_BRANCH),
                    &[
                        NewBranch, Checkout, Merge, Rebase, Reset, BranchLog, CopyBranch,
                    ][..],
                ),
                (tr!(COMMON_REMOTE), &[Pull, Sync, Push, Refresh][..]),
            ] {
                sections.push((
                    title,
                    commands
                        .iter()
                        .map(|c| (c.hint(true).to_owned(), c.label()))
                        .collect(),
                ));
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(tr!(COMMON_KEYBOARD_SHORTCUTS)))
            .child(
                div()
                    .id("shortcuts-list")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(sections.into_iter().map(|(title, items)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme().link))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(theme().border))
                                    .bg(rgb(theme().panel))
                                    .p(px(6.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .children(items.into_iter().map(|(keys, desc)| {
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .px(px(4.))
                                            .py(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(rgb(theme().text))
                                                    .child(desc),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(rgb(theme().card))
                                                    .border_1()
                                                    .border_color(rgb(theme().border))
                                                    .font_family(crate::ui::history::mono_font())
                                                    .text_size(px(11.))
                                                    .text_color(rgb(theme().muted))
                                                    .child(keys),
                                            )
                                    })),
                            )
                    })),
            )
            .child(
                div().flex().justify_end().child(
                    text_button("shortcuts-close", tr!(COMMON_CLOSE), true).on_click(
                        cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                    ),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_menu_actions_use_their_own_target_and_leave_recovery_available() {
        assert_eq!(git_requirement(&InitRepo), GitRequirement::Create);
        assert_eq!(git_requirement(&CloneRepo), GitRequirement::Create);
        assert_eq!(git_requirement(&TriggerFetch), GitRequirement::SelectedRepo);
        assert_eq!(
            git_requirement(&MenuScanNested),
            GitRequirement::SelectedRepo
        );
        for action in [
            &MenuNewBranch as &dyn gpui::Action,
            &MenuCreateTag,
            &MenuManageTags,
            &MenuManageRemotes,
            &MenuManageWorktrees,
            &MenuOpenStash,
            &MenuOpenShelf,
        ] {
            assert_eq!(git_requirement(action), GitRequirement::ActiveWorktree);
        }
        for action in [
            &OpenSettings as &dyn gpui::Action,
            &CheckForUpdates,
            &MenuConfigureProxy,
            &AddLocalRepo,
            &RevealActiveRepo,
            &MenuCopy,
        ] {
            assert_eq!(git_requirement(action), GitRequirement::None);
        }
    }

    #[test]
    fn default_menu_state_tracks_expected_defaults() {
        let state = AppMenuState::default();
        assert!(state.sidebar_visible);
        assert!(!state.show_branches_panel);
        assert!(state.show_commit_details);
        assert_eq!(state.commit_details_position, CommitDetailsPosition::Right);
        assert!(state.diff_side_by_side);
        assert_eq!(state.code_font_size, DEFAULT_CODE_FONT_SIZE);
        assert!(!state.diff_ignore_whitespace);
        assert!(!state.diff_show_whitespace);
        assert_eq!(state.panel, Panel::Repositories);
    }

    #[cfg(windows)]
    #[test]
    fn repository_menu_distinguishes_close_repository_and_close_active_tab() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let menus = build_menus(AppMenuState::default());
        let expected = [
            "Repository",
            "Edit",
            "View",
            "Remote",
            "Local",
            "Branch",
            "Query",
            "Tools",
            "Review",
            "Window",
            "Help",
        ];
        assert!(menus.iter().map(|menu| menu.name.as_ref()).eq(expected));
        assert!(menus[0].items.iter().any(|item| matches!(item,
            MenuItem::Action { action, .. } if action.as_any().is::<CloseRepository>()
        )));
        assert!(menus[2].items.iter().any(|item| matches!(item,
            MenuItem::Action { action, checked: true, .. } if action.as_any().is::<ToggleWorkflowToolbar>()
        )));
        let map = Keymap::new(bindings());
        let context = [
            KeyContext::parse("GitClient WorkflowKeys").unwrap(),
            KeyContext::parse("WorkingFiles").unwrap(),
        ];
        let matches = |key| {
            map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &context)
                .0
        };
        assert!(
            matches("ctrl-f4")[0]
                .action()
                .as_any()
                .is::<CloseRepository>()
        );
        assert!(
            matches("ctrl-w")[0]
                .action()
                .as_any()
                .is::<CloseActiveTab>()
        );
        assert!(
            matches("shift-f6")[0]
                .action()
                .as_any()
                .is::<PreviousChange>()
        );
        assert!(matches("f6")[0].action().as_any().is::<NextChange>());
    }
}
