use super::*;
use crate::ui::commands::{Command, FILE_MENU, LOCAL_BRANCH_MENU};

type Row = (&'static str, &'static str);

impl DesktopView {
    pub(in crate::ui) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_section = SettingsSection::Shortcuts;
        self.open_settings_dialog(window, cx);
        self.shortcut_filter.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn shortcut_controls(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .px(px(22.))
            .pt(px(12.))
            .gap(px(8.))
            .child(settings_card().child(settings_toggle_row(
                "workflow-keys",
                tr!(WORKFLOW_KEYS),
                if self.workflow_keys {
                    tr!(WORKFLOW_KEYS_HINT)
                } else {
                    tr!(SHORTCUTS_CLASSIC)
                },
                None,
                self.workflow_keys,
                false,
                cx.listener(|view, _, _, cx| {
                    view.workflow_keys = !view.workflow_keys;
                    view.save_preferences();
                    cx.notify();
                }),
            )))
            .child(self.shortcut_filter.clone())
    }

    pub(super) fn settings_shortcuts_pane(&self, cx: &Context<Self>) -> Div {
        use Command::*;
        let profile = self.workflow_keys;
        let filter = self.shortcut_filter.read(cx).text().trim().as_bytes();
        let matches = |s: &str| {
            filter.is_empty()
                || s.as_bytes()
                    .windows(filter.len())
                    .any(|part| part.eq_ignore_ascii_case(filter))
        };
        let mut sections = Vec::new();
        let mut group = |title: &'static str, commands: &[&[Command]], extra: &[Row]| {
            let category_match = matches(title);
            let mut rows = commands
                .iter()
                .copied()
                .flatten()
                .map(|&cmd| (cmd.label(), cmd.hint(profile)))
                .chain(extra.iter().copied())
                .filter(|&(label, key)| {
                    !key.is_empty() && (category_match || matches(label) || matches(key))
                })
                .peekable();
            if rows.peek().is_none() {
                return;
            }
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(title))
                    .child(settings_card().children(rows.enumerate().map(
                        |(index, (label, key))| {
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .when(index > 0, |row| {
                                    row.border_t_1().border_color(rgb(theme().border))
                                })
                                .px(px(12.))
                                .py(px(8.))
                                .child(elide(label).flex_1().text_size(px(12.)))
                                .child(div().flex().flex_shrink_0().gap(px(4.)).children(
                                    key.split(" / ").enumerate().map(|(index, chord)| {
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .when(index > 0, |row| row.child("/"))
                                            .children(chord.split('+').map(keycap))
                                    }),
                                ))
                        },
                    ))),
            );
        };

        macro_rules! key {
            ($k:literal) => {
                concat!(primary_key!(), $k)
            };
            (shift, $k:literal) => {
                concat!(primary_key!(shift), $k)
            };
        }
        let mac = cfg!(target_os = "macos");
        group(
            tr!(SHORTCUTS_WORKING),
            FILE_MENU,
            &[
                (tr!(SHORTCUTS_FILTER_FILES), key!("F")),
                (tr!(SHORTCUTS_NAVIGATION), "↑ / ↓"),
                (tr!(SHORTCUTS_EXTEND), "Shift+↑ / Shift+↓"),
                (tr!(COMMON_SELECT_ALL), key!("A")),
                (
                    tr!(COMMON_COPY_RELATIVE_PATH),
                    if profile { key!("C") } else { "" },
                ),
                (tr!(SHORTCUTS_CONTEXT), "Shift+F10"),
            ],
        );
        group(
            tr!(COMMON_REPOSITORY),
            &[&[Commit, RepoLog, Refresh, RepoSettings, UndoLastCommit]],
            &[
                (tr!(WORKFLOW_OPEN_REPO), key!("O")),
                (
                    tr!(WORKFLOW_CLOSE_REPO),
                    crate::ui::commands::close_repository_hint(profile),
                ),
                (
                    tr!(MENU_RELOAD_ALL_DISK),
                    if mac { "⌥⌘Y" } else { "Ctrl+Alt+Y" },
                ),
                (
                    tr!(MENU_SEARCH_COMMIT_LOG),
                    if profile { "" } else { key!("L") },
                ),
                (tr!(SHORTCUTS_CONTEXT), "Shift+F10"),
            ],
        );
        group(
            tr!(COMMON_REMOTE),
            &[&[Pull, Push, PushTo, Sync, Fetch]],
            &[(
                tr!(SETTINGS_PUSH_CURRENT_BRANCH),
                if profile { key!(shift, "K") } else { "" },
            )],
        );
        group(
            tr!(BRANCH_MENU_BRANCH),
            LOCAL_BRANCH_MENU,
            &[
                (NewBranch.label(), NewBranch.hint(profile)),
                (BranchDelete.label(), "Backspace"),
                (tr!(SHORTCUTS_CONTEXT), "Shift+F10"),
            ],
        );
        group(
            tr!(COMMON_COMMIT_MESSAGE),
            &[],
            &[
                (tr!(MENU_COMMIT_COMMIT_BOX), key!("Enter")),
                (tr!(MENU_COMMIT_PUSH), key!(shift, "Enter")),
            ],
        );
        group(
            tr!(SHORTCUTS_GRAPH),
            &[&[RepoLog, ResetCommit, PushTo]],
            &[
                (tr!(EDITOR_COPY_COMMIT_HASH), key!("C")),
                (tr!(SHORTCUTS_NAVIGATION), "↑ / ↓"),
                (tr!(SHORTCUTS_EXTEND), "Shift+↑ / Shift+↓"),
                (tr!(COMMON_SELECT_ALL), key!("A")),
                (tr!(SHORTCUTS_CONTEXT), "Shift+F10"),
                (tr!(CHANGE_SHOW_DIFF), if profile { "" } else { key!("D") }),
            ],
        );
        group(
            tr!(SHORTCUTS_HISTORY),
            &[&[Show, HistoryLog, Blame, Investigate, Edit, CopyPath]],
            &[
                (
                    CopyRelative.label(),
                    if profile { CopyRelative.hint(true) } else { "" },
                ),
                (tr!(WORKFLOW_SHOW), if profile { "Enter" } else { "" }),
                (tr!(CHANGE_EDIT_SOURCE), key!("↓")),
                (tr!(CHANGE_SHOW_DIFF), key!("D")),
                (tr!(SHORTCUTS_NAVIGATION), "↑ / ↓"),
                (tr!(SHORTCUTS_CONTEXT), "Shift+F10"),
            ],
        );
        group(
            tr!(MENU_PROJECT_FILES),
            &[],
            &[(Log.label(), Log.hint(true))],
        );
        group(
            tr!(SHORTCUTS_DETACHED),
            &[],
            &[
                (Log.label(), Log.hint(true)),
                (ResetCommit.label(), ResetCommit.hint(true)),
                (tr!(EDITOR_COPY_COMMIT_HASH), "Ctrl+C"),
                (tr!(COMMON_SELECT_ALL), "Ctrl+A"),
                (tr!(SHORTCUTS_NAVIGATION), "↑ / ↓"),
                (tr!(SHORTCUTS_EXTEND), "Shift+↑ / Shift+↓"),
                (Show.label(), Show.hint(true)),
                (Show.label(), "Enter"),
                (Blame.label(), Blame.hint(true)),
                (Edit.label(), Edit.hint(true)),
                (CopyPath.label(), CopyPath.hint(true)),
                (CopyRelative.label(), CopyRelative.hint(true)),
                (tr!(CHANGE_SHOW_DIFF_NEW_TAB), "Ctrl+D"),
                (tr!(SHORTCUTS_CONTEXT), "Shift+F10"),
            ],
        );
        group(
            tr!(SHORTCUTS_DIFF),
            &[],
            &[
                (tr!(MENU_FIND_FILE_ACTION), "Ctrl+F"),
                (tr!(COMMON_PREVIOUS_DIFFERENCE), "Alt+↑"),
                (tr!(COMMON_NEXT_DIFFERENCE), "Alt+↓"),
                (tr!(COMMIT_HEAD), "Alt+1"),
                (tr!(COMMIT_INDEX), "Alt+2"),
                (tr!(COMMIT_WORKING_TREE), "Alt+3"),
                (tr!(COMMON_SAVE), "Ctrl+S"),
                (tr!(WORKFLOW_RELOAD), "F5"),
                (tr!(COMMON_CLOSE), "Ctrl+W"),
                (tr!(MENU_TOGGLE_FULL_SCREEN), "F11"),
                (tr!(SHORTCUTS_MAIN_MENU), "F10"),
                (tr!(MENU_FILE), "Alt+F"),
                (tr!(COMMON_EDIT), "Alt+E"),
                (tr!(MENU_VIEW), "Alt+V"),
                (tr!(WORKFLOW_GO_TO), "Alt+G"),
                (tr!(MENU_WINDOW), "Alt+W"),
            ],
        );
        group(
            tr!(SHORTCUTS_SEARCH),
            &[],
            &[
                (tr!(WORKFLOW_NEXT), "F3"),
                (tr!(WORKFLOW_PREVIOUS), "Shift+F3"),
                (tr!(WORKFLOW_NEXT), "Enter"),
                (tr!(WORKFLOW_PREVIOUS), "Shift+Enter"),
            ],
        );
        group(
            tr!(MENU_CODE_EDITOR),
            &[],
            &[
                (tr!(MENU_SAVE_ACTIVE_FILE), key!("S")),
                (tr!(MENU_FIND_FILE_ACTION), key!("F")),
                (
                    tr!(MENU_REPLACE_FILE_ACTION),
                    if mac { "⌥⌘F" } else { "Ctrl+Alt+F" },
                ),
                (
                    tr!(MENU_REPLACE_FILE_ACTION),
                    if mac { "" } else { "Ctrl+H" },
                ),
                (tr!(MENU_GO_LINE_ACTION), key!("G")),
                (tr!(MENU_TOGGLE_LINE_BOOKMARK), "F3"),
                (tr!(SHORTCUTS_CONTEXT), "Shift+F10"),
                (tr!(MENU_UNDO), key!("Z")),
                (tr!(MENU_REDO), key!(shift, "Z")),
                (tr!(MENU_REDO), key!("Y")),
                (tr!(MENU_CUT), key!("X")),
                (tr!(COMMON_COPY), key!("C")),
                (tr!(COMMON_COPY), "Ctrl+Insert"),
                (tr!(MENU_PASTE), key!("V")),
                (tr!(MENU_PASTE), "Shift+Insert"),
                (tr!(COMMON_SELECT_ALL), key!("A")),
                (tr!(MENU_INDENT_OUTDENT), "Tab / Shift+Tab"),
                (tr!(MENU_TOGGLE_MARKDOWN_SPLIT_PREVIEW), key!(shift, "V")),
            ],
        );
        group(
            tr!(MENU_GENERAL_LAYOUT),
            &[],
            &[
                (tr!(MENU_FIND_ACTION_ACTION), key!(shift, "P")),
                (tr!(WORKFLOW_PREFERENCES), key!(",")),
                (tr!(MENU_CLOSE_ACTIVE_TAB), key!("W")),
                (tr!(MENU_TOGGLE_SIDEBAR), key!("\\")),
                (tr!(MENU_TOGGLE_BRANCHES_PANEL), key!("B")),
                (tr!(WORKFLOW_GRAPH), key!("1")),
                (tr!(MENU_PROJECT_FILES), key!("2")),
                (tr!(COMMIT_WORKING_TREE), key!("3")),
                (tr!(WORKFLOW_LINKED), key!("4")),
                (tr!(ACTION_SHOW_STASH_SHELF_PANEL), key!("5")),
                (tr!(COMMON_PREVIOUS_DIFFERENCE), "Shift+F6"),
                (tr!(COMMON_NEXT_DIFFERENCE), "F6"),
                (tr!(MENU_ZOOM), key!("=")),
                (
                    if profile {
                        tr!(SHORTCUTS_ZOOM_OUT)
                    } else {
                        tr!(MENU_ZOOM_OUT)
                    },
                    key!("-"),
                ),
                (tr!(MENU_ACTUAL_SIZE_100), key!("0")),
                (
                    tr!(MENU_INCREASE_CODE_FONT),
                    if mac { "⌥⌘=" } else { "Ctrl+Alt+=" },
                ),
                (
                    tr!(MENU_DECREASE_CODE_FONT),
                    if mac { "⌥⌘-" } else { "Ctrl+Alt+-" },
                ),
                (
                    tr!(MENU_RESET_CODE_FONT_13PX),
                    if mac { "⌥⌘0" } else { "Ctrl+Alt+0" },
                ),
                (
                    tr!(MENU_TOGGLE_FULL_SCREEN),
                    if mac { "Ctrl+⌘F" } else { "F11" },
                ),
                (tr!(COMMON_MINIMIZE), if profile { "" } else { key!("M") }),
                (tr!(SHORTCUTS_FOCUS), "Tab / Shift+Tab"),
                (tr!(SETTINGS_DISMISS_DIALOG_OR_MENU), "Esc"),
                (tr!(MENU_QUIT_GITHALO), key!("Q")),
            ],
        );
        #[cfg(windows)]
        group(
            tr!(SHORTCUTS_MENUS),
            &[],
            &[
                (tr!(SHORTCUTS_MAIN_MENU), "F10"),
                (tr!(COMMON_REPOSITORY), "Alt+R"),
                (tr!(COMMON_EDIT), "Alt+E"),
                (tr!(MENU_VIEW), "Alt+V"),
                (tr!(COMMON_REMOTE), "Alt+M"),
                (tr!(COMMON_LOCAL), "Alt+L"),
                (tr!(BRANCH_MENU_BRANCH), "Alt+B"),
                (tr!(WORKFLOW_QUERY), "Alt+Q"),
                (tr!(WORKFLOW_TOOLS), "Alt+T"),
                (tr!(WORKFLOW_REVIEW), "Alt+I"),
                (tr!(MENU_WINDOW), "Alt+W"),
                (tr!(MENU_HELP), "Alt+H"),
            ],
        );
        group(
            tr!(SHORTCUTS_DIAGNOSTICS),
            &[],
            &[
                (tr!(PERFORMANCE_COPY_SELECTED), key!("C")),
                (tr!(PERFORMANCE_COPY_SELECTED), "Ctrl+Insert"),
                (tr!(COMMON_SELECT_ALL), key!("A")),
            ],
        );
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .when(sections.is_empty(), |pane| {
                pane.child(tr!(TOOLBAR_NO_MATCHING_ACTIONS))
            })
            .children(sections)
    }
}
