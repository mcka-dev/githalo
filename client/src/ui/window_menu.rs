use super::change_menu::{FileAction, FileState};
use super::edit_menu::{EditCommand, EditMenuHost};
use super::history::DiffSelectionSide;
use super::stash::StashMenuAction;
use super::*;
use Item::*;
use workflow::APPLICATION_BAR_HEIGHT;

pub(super) const MENU_WIDTH: f32 = 310.;
pub(super) type MenuBounds = Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>;

pub(super) fn menu_bar<T: 'static>(
    names: impl Iterator<Item = gpui::SharedString>,
    bounds: &MenuBounds,
    active: Option<usize>,
    change: impl Fn(&mut T, Option<usize>, &mut Window, &mut Context<T>) + std::marker::Copy + 'static,
    cx: &mut Context<T>,
) -> Div {
    let bounds = bounds.clone();
    let titles = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h_full()
        .on_children_prepainted(move |buttons, _, _| *bounds.borrow_mut() = buttons)
        .when(active.is_some(), |titles| {
            titles
                .on_mouse_down_out(
                    cx.listener(move |view, event: &gpui::MouseDownEvent, w, cx| {
                        if event.position.y < APPLICATION_BAR_HEIGHT
                            && matches!(event.button, MouseButton::Left | MouseButton::Right)
                        {
                            change(view, None, w, cx);
                            cx.stop_propagation();
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, _, w, cx| {
                        change(view, None, w, cx);
                        cx.stop_propagation();
                    }),
                )
        })
        .children(names.enumerate().map(|(i, name)| {
            div()
                .id(("app-menu", i))
                .role(Role::Button)
                .aria_label(name.clone())
                .tab_index(0)
                .flex_shrink_0()
                .px(px(6.))
                .when(active == Some(i), |s| s.bg(rgb(theme().active)))
                .rounded(px(4.))
                .button_feedback()
                .focus_visible(|s| s.bg(rgb(theme().active)))
                .child(name)
                .on_mouse_move(cx.listener(move |view, _, w, cx| {
                    if active.is_some_and(|section| section != i) {
                        change(view, Some(i), w, cx);
                    }
                }))
                .on_click(cx.listener(move |view, _, w, cx| {
                    change(view, (active != Some(i)).then_some(i), w, cx);
                }))
        }));
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(APPLICATION_BAR_HEIGHT)
        .px(px(6.))
        .border_b_1()
        .border_color(rgb(theme().border))
        .bg(rgb(theme().panel))
        .child(titles)
        .child(div().flex_1().min_w_0())
}

pub(super) fn shortcut_row(
    id: impl Into<gpui::ElementId>,
    label: gpui::SharedString,
    shortcut: &'static str,
    checked: bool,
) -> gpui::Stateful<Div> {
    let row = overlay::menu_row(checked).id(id);
    #[cfg(all(test, windows))]
    let row = super::repo_tabs::native_test::track(row);
    row.role(Role::MenuItem)
        .when(checked, |row| row.aria_toggled(gpui::Toggled::True))
        .aria_label(label.clone())
        .tab_index(0)
        .py(px(4.))
        .min_h(px(27.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .button_feedback()
        .focus_visible(|s| s.bg(rgb(theme().active)))
        .child(elide(label).flex_1().text_color(rgb(theme().text)))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(rgb(theme().subtle))
                .child(shortcut),
        )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    Editor(usize, EditCommand, bool),
    Diff(DiffSelectionSide, EditCommand, bool),
    CopyLine(DiffSelectionSide, usize),
    Save,
    Reload,
    Close,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    FindNext,
    FindPrevious,
    FindCommit,
    CopyHash,
    CopyMessage,
    LogAt,
    LogWorking,
    LogPick,
    LogRevert,
    LogBranch,
    LogTag,
    LogReset,
    LogReuseMessage,
    LogComments,
    LogAuthor,
    LogRebase,
    LogCompare,
    LogSelectBase,
    LogCompareBase,
    LogUndo,
    LogPush,
    LogRef(commands::Command, bool),
    LogStash(StashMenuAction, bool),
    HiddenRef(usize),
    Changed(FileAction),
    Previous,
    Next,
    Split,
    Lines,
    Head,
    Index,
    Working,
    TakeHead,
    TakeWorking,
    TakeLeft,
    TakeRight,
    Restore,
    Minimize,
    Maximize,
    Fullscreen,
}

impl Item {
    pub(super) fn enabled(self, availability: Availability) -> bool {
        if availability.graph.git_unavailable
            && matches!(
                self,
                LogAt
                    | LogWorking
                    | LogCompare
                    | LogCompareBase
                    | LogPick
                    | LogRevert
                    | LogReset
                    | LogReuseMessage
                    | LogComments
                    | LogAuthor
                    | LogRebase
                    | LogUndo
                    | LogBranch
                    | LogTag
                    | LogPush
            )
        {
            return false;
        }
        match self {
            Editor(_, _, enabled) | Diff(_, _, enabled) | LogStash(_, enabled) => enabled,
            Changed(FileAction::Rule) => false,
            Changed(action) => availability.file.is_some_and(|s| action.enabled(s)),
            LogRef(action, enabled) => {
                enabled
                    && availability.graph.active
                    && availability.graph.count == 1
                    && (action == commands::Command::CopyBranch
                        || !availability.graph.git_unavailable)
            }
            CopyHash | CopyMessage => availability.has_commit,
            LogAt => availability.graph.count == 1,
            LogWorking => availability.graph.active,
            LogCompare => availability.graph.active && availability.graph.count == 2,
            LogSelectBase => availability.graph.active && availability.graph.count == 1,
            LogCompareBase => {
                availability.graph.compare_base && LogSelectBase.enabled(availability)
            }
            LogPick | LogRevert => {
                availability.graph.pick
                    && availability.graph.count > 0
                    && !availability.graph.batch_merge
            }
            LogReuseMessage | LogComments => {
                availability.graph.active
                    && availability.graph.count == 1
                    && availability.has_commit
            }
            LogAuthor => {
                availability.graph.pick
                    && availability.graph.count == 1
                    && availability.graph.edit_author
            }
            LogReset | LogRebase => availability.graph.pick && availability.graph.count == 1,
            LogUndo => availability.graph.pick && availability.graph.undo,
            LogBranch | LogTag | LogPush => {
                availability.graph.write && availability.graph.count == 1
            }
            Copy if availability.log => availability.can_copy,
            SelectAll if availability.log => availability.can_select_all,
            Previous | Next | Split if availability.log => availability.has_diff,
            Save => availability.save,
            Reload => {
                availability.reload && !(availability.log && availability.graph.git_unavailable)
            }
            TakeLeft | TakeRight => availability.take_block,
            Undo | Redo | Cut | Paste => availability.edit_text,
            Split => !availability.edit_text,
            _ => true,
        }
    }

    pub(super) fn dispatch_editor(self, w: &mut Window, cx: &mut App) {
        let action: Box<dyn gpui::Action> = match self {
            Undo => Box::new(code_editor::Undo),
            Redo => Box::new(code_editor::Redo),
            Cut => Box::new(code_editor::Cut),
            Copy => Box::new(code_editor::Copy),
            Paste => Box::new(code_editor::Paste),
            SelectAll => Box::new(code_editor::SelectAll),
            _ => return,
        };
        w.dispatch_action(action, cx);
    }

    fn caption(self) -> (&'static str, &'static str) {
        match self {
            Editor(_, command, _) | Diff(_, command, _) => command.caption(),
            CopyLine(..) => (tr!(DIALOG_COPY_LINE), ""),
            Save => (tr!(COMMON_SAVE), "Ctrl+S"),
            Reload => (tr!(WORKFLOW_RELOAD), "F5"),
            Close => (tr!(COMMON_CLOSE), "Ctrl+W"),
            Undo => (tr!(MENU_UNDO), "Ctrl+Z"),
            Redo => (tr!(MENU_REDO), "Ctrl+Y"),
            Cut => (tr!(MENU_CUT), "Ctrl+X"),
            Copy => (tr!(COMMON_COPY), "Ctrl+C"),
            Paste => (tr!(MENU_PASTE), "Ctrl+V"),
            SelectAll => (tr!(COMMON_SELECT_ALL), "Ctrl+A"),
            Find => (tr!(MENU_FIND_FILE_ACTION), "Ctrl+F"),
            FindNext => (tr!(WORKFLOW_NEXT), "F3"),
            FindPrevious => (tr!(WORKFLOW_PREVIOUS), "Shift+F3"),
            CopyHash => (tr!(EDITOR_COPY_COMMIT_HASH), "Ctrl+C"),
            CopyMessage => (tr!(CHERRY_PICK_DIALOG_COPY_COMMIT_MESSAGE), ""),
            LogAt => (tr!(WORKFLOW_HISTORY), commands::FILE_LOG_SHORTCUT),
            LogStash(action, _) => (action.description().1, ""),
            LogWorking => (tr!(COMMIT_WORKING_TREE), ""),
            LogPick => (tr!(CHERRY_PICK_DIALOG_CHERRY_PICK_COMMIT_ACTION), ""),
            LogRevert => (tr!(CHERRY_PICK_DIALOG_REVERT_COMMIT_ACTION), ""),
            LogBranch => (tr!(CHERRY_PICK_DIALOG_NEW_BRANCH_HERE_ACTION), ""),
            LogTag => (tr!(CHERRY_PICK_DIALOG_NEW_TAG_ACTION), ""),
            LogReset => (
                tr!(CHERRY_PICK_DIALOG_RESET_CURRENT_BRANCH_HERE_ACTION),
                commands::Command::ResetCommit.hint(true),
            ),
            LogReuseMessage => (tr!(TOOLS_REUSE_MESSAGE), ""),
            LogComments => (tr!(TOOLS_COMMENT_COMMIT), ""),
            LogAuthor => (tr!(TOOLS_EDIT_AUTHOR), ""),
            LogRebase => (tr!(CHERRY_PICK_DIALOG_INTERACTIVE_REBASE_HERE_ACTION), ""),
            LogSelectBase | LogCompareBase => (tr!(DIALOG_COMPARE_REVISIONS), ""),
            LogCompare => (
                tr!(CHERRY_PICK_DIALOG_COMPARE_SELECTED_2_COMMITS_ACTION),
                "",
            ),
            LogUndo => (tr!(CHERRY_PICK_DIALOG_UNDO_COMMIT_ACTION), ""),
            LogPush => (tr!(CHERRY_PICK_DIALOG_PUSH_UP_HERE_ACTION), ""),
            LogRef(action, _) => (action.label(), ""),
            HiddenRef(_) => (tr!(BRANCH_MENU_BRANCHES_TAGS), ""),
            FindCommit => (tr!(MENU_SEARCH_COMMIT_LOG_ACTION), ""),
            Changed(FileAction::NewTab) => (tr!(CHANGE_SHOW_DIFF_NEW_TAB), "Ctrl+D"),
            Changed(action) => action.caption(),
            Previous => (tr!(COMMON_PREVIOUS_DIFFERENCE), "Alt+Up"),
            Next => (tr!(COMMON_NEXT_DIFFERENCE), "Alt+Down"),
            Split => (tr!(ACTION_TOGGLE_SPLIT_UNIFIED_DIFF), ""),
            Lines => (tr!(WORKFLOW_LINES), ""),
            Head => (tr!(COMMIT_HEAD), "Alt+1"),
            Index => (tr!(COMMIT_INDEX), "Alt+2"),
            Working => (tr!(COMMIT_WORKING_TREE), "Alt+3"),
            TakeHead => (tr!(WORKFLOW_TAKE_HEAD), ""),
            TakeWorking => (tr!(WORKFLOW_TAKE_WORKING), ""),
            TakeLeft => (tr!(COMPARE_TAKE_LEFT), ""),
            TakeRight => (tr!(COMPARE_TAKE_RIGHT), ""),
            Restore => (tr!(WORKFLOW_RESTORE), ""),
            Minimize => (tr!(COMMON_MINIMIZE), ""),
            Maximize => (tr!(MENU_ZOOM_MENU), ""),
            Fullscreen => (tr!(MENU_TOGGLE_FULL_SCREEN), "F11"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
pub(super) struct Run(pub(super) Item);

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
struct Open(usize);

pub(super) struct CommitContext {
    pub(super) target: Option<branches::GraphBranch>,
    pub(super) short: String,
    pub(super) branch: String,
    pub(super) base: Option<String>,
}

impl CommitContext {
    fn label(&self, item: Item, default: &'static str) -> gpui::SharedString {
        let short = &self.short;
        match item {
            LogRef(action, _) if let Some(target) = &self.target => target.label(action).into(),
            CopyHash => tr_format!(CherryPickDialogCopyCommitHash, short).into(),
            LogSelectBase => tr_format!(CherryPickDialogSelectCompare, short).into(),
            LogCompareBase if let Some(from_short) = &self.base => {
                tr_format!(CherryPickDialogCompareAction, from_short).into()
            }
            _ => default.into(),
        }
    }

    fn subtitle(&self, item: Item) -> Option<String> {
        let short = &self.short;
        Some(match item {
            LogRef(commands::Command::BranchLog, _) => self.target.as_ref()?.name().to_owned(),
            LogPick => tr_format!(
                CherryPickDialogApplyOnto,
                short,
                target_branch = self.branch
            ),
            LogRevert => tr_format!(CherryPickDialogCreateNewCommitReverting, short),
            LogPush => tr_format!(CherryPickDialogAdvanceRemoteBranch, short),
            LogComments => tr!(TOOLS_COMMIT_COMMENTS).into(),
            LogReuseMessage => tr!(TOOLS_REUSE_MESSAGE).into(),
            LogAuthor => tr!(TOOLS_AUTHOR_VALUE).into(),
            LogRebase => tr!(CHERRY_PICK_DIALOG_REORDER_SQUASH_FIXUP_REWORD_OR_DROP_COMMITS).into(),
            LogUndo => tr!(CHERRY_PICK_DIALOG_SOFT_RESET_PARENT_KEEP_CHANGES_STAGED).into(),
            LogCompareBase => format!("{} → {short}", self.base.as_ref()?),
            _ => return None,
        })
    }
}

#[derive(Clone)]
pub(super) struct Popup {
    scroll: gpui::ScrollHandle,
    pub(super) section: Option<usize>,
    position: Point<Pixels>,
    items: Rc<[Item]>,
    commit: Option<Rc<CommitContext>>,
    hidden: Option<Rc<history::HiddenRefs>>,
    pub(super) stash: Option<Rc<githalo::stash::StashEntry>>,
    selected: Option<usize>,
}

impl Popup {
    #[cfg(all(test, windows))]
    pub(super) fn editor_item(&self, command: EditCommand) -> Item {
        *self
            .items
            .iter()
            .find(|item| matches!(item, Editor(_, c, _) if *c == command))
            .unwrap()
    }

    #[cfg(test)]
    pub(super) fn assert_branch_actions(
        &self,
        repo: &githalo::worktree::WorktreeTarget,
        oid: &str,
        reference: &str,
        undo: bool,
    ) {
        let expected = branches::GraphBranch::new(repo.clone(), oid.into(), reference.into());
        let mut commands = Vec::new();
        for &item in self.items.iter() {
            if let LogRef(command, _) = item {
                let target = self.branch_for(item).unwrap();
                assert_eq!(target, &expected, "{command:?}");
                commands.push(command);
            } else if item == LogUndo {
                assert_eq!(self.branch_for(item), Some(&expected));
            } else {
                assert!(self.branch_for(item).is_none());
            }
        }
        assert_eq!(commands, expected.commands());
        self.items
            .iter()
            .find_map(|&item| self.branch_for(item))
            .unwrap()
            .assert_actions(reference);
        assert!(!self.items.contains(&LogAt));
        assert!(!self.items.contains(&LogPush));
        assert_eq!(self.items.contains(&LogUndo), undo);
    }

    fn for_section(kind: WindowKind, section: usize) -> Self {
        Self {
            scroll: Default::default(),
            section: Some(section),
            position: Default::default(),
            items: sections(kind)[section].1.into(),
            hidden: None,
            stash: None,
            commit: None,
            selected: None,
        }
    }

    fn for_text(
        position: Point<Pixels>,
        command_item: impl Fn(EditCommand) -> Item,
        extra: &[Item],
    ) -> Self {
        let mut items = Vec::with_capacity(EditCommand::ALL.len() + 3 + extra.len());
        for command in EditCommand::ALL {
            if command.starts_group() {
                items.push(Changed(FileAction::Rule));
            }
            items.push(command_item(command));
        }
        if !extra.is_empty() {
            items.push(Changed(FileAction::Rule));
            items.extend_from_slice(extra);
        }
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items: items.into(),
            hidden: None,
            stash: None,
            commit: None,
            selected: None,
        }
    }

    pub(super) fn for_editor(
        pane: usize,
        position: Point<Pixels>,
        editor: &code_editor::CodeEditor,
        extra: &[Item],
        cx: &App,
    ) -> Self {
        let mut menu = Self::for_text(
            position,
            |command| {
                let enabled = if command == EditCommand::Paste {
                    editor.can_paste(cx)
                } else {
                    editor.edit_command_enabled(command)
                };
                Editor(pane, command, enabled)
            },
            extra,
        );
        menu.step(true, Availability::default());
        menu
    }

    pub(super) fn diff_side(&self) -> Option<DiffSelectionSide> {
        match self.items.first()? {
            Diff(side, ..) => Some(*side),
            _ => None,
        }
    }

    pub(super) fn for_diff(
        position: Point<Pixels>,
        patch: &history::ParsedPatch,
        side: DiffSelectionSide,
        row: Option<usize>,
    ) -> Self {
        let selected = patch.selection.has_selection();
        let has_text = patch.has_code(side);
        let line = row.map(|row| CopyLine(side, row));
        let mut popup = Self::for_text(
            position,
            |command| Diff(side, command, command.read_only_enabled(selected, has_text)),
            line.as_slice(),
        );
        popup.step(true, Availability::default());
        popup
    }

    pub(super) fn for_log_commit(
        position: Point<Pixels>,
        availability: Availability,
        commit: Option<CommitContext>,
        owner: Option<&DesktopView>,
    ) -> Self {
        const RULE: Item = Changed(FileAction::Rule);
        let items: &'static [Item] = if availability.graph.count > 1 {
            &[
                LogCompare,
                RULE,
                LogPick,
                LogRevert,
                RULE,
                CopyHash,
                CopyMessage,
            ]
        } else {
            &[
                LogAt,
                RULE,
                LogPick,
                LogRevert,
                LogReset,
                LogReuseMessage,
                LogComments,
                LogAuthor,
                LogRebase,
                LogUndo,
                RULE,
                LogPush,
                LogBranch,
                LogTag,
                RULE,
                LogSelectBase,
                LogCompareBase,
                RULE,
                CopyHash,
                CopyMessage,
            ]
        };
        let branch = commit.as_ref().and_then(|c| c.target.as_ref());
        let actions = branch.into_iter().flat_map(|target| {
            target.commands().iter().map(move |&action| {
                LogRef(action, owner.is_some_and(|v| target.enabled(action, v)))
            })
        });
        let items: Rc<[Item]> = actions
            .chain(items.iter().copied().filter(|item| match item {
                LogAt | LogPush => branch.is_none(),
                LogUndo => availability.graph.undo,
                LogCompareBase => availability.graph.compare_base,
                _ => true,
            }))
            .collect();
        Self {
            scroll: Default::default(),
            section: None,
            position,
            selected: items.iter().position(|i| i.enabled(availability)),
            items,
            hidden: None,
            stash: None,
            commit: commit.map(Rc::new),
        }
    }

    pub(super) fn for_hidden_refs(
        position: Point<Pixels>,
        hidden: Rc<history::HiddenRefs>,
    ) -> Self {
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items: (0..hidden.len()).map(HiddenRef).collect(),
            hidden: Some(hidden),
            stash: None,
            commit: None,
            selected: Some(0),
        }
    }

    pub(super) fn hidden_choice(
        &self,
        index: usize,
        target: &githalo::worktree::WorktreeTarget,
        oid: &str,
    ) -> Option<(Point<Pixels>, &githalo::history::CommitRef)> {
        let hidden = self.hidden.as_ref()?;
        if target != &hidden.target || oid != hidden.oid {
            return None;
        }
        Some((self.position, hidden.choice(index)?))
    }

    pub(super) fn for_stash(
        position: Point<Pixels>,
        entry: &githalo::stash::StashEntry,
        enabled: impl Fn(StashMenuAction) -> bool,
    ) -> Self {
        let mut items = Vec::new();
        for action in StashMenuAction::ALL {
            if action.separator() {
                items.push(Changed(FileAction::Rule));
            }
            items.push(LogStash(action, enabled(action)));
        }
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items: items.into(),
            hidden: None,
            stash: Some(Rc::new(entry.clone())),
            commit: None,
            selected: Some(0),
        }
    }

    pub(super) fn for_log_file(position: Point<Pixels>, state: FileState) -> Self {
        const ITEMS: [Item; FileAction::MENU.len()] = {
            let mut list = [Changed(FileAction::Rule); FileAction::MENU.len()];
            let mut i = 0;
            while i < list.len() {
                list[i] = Changed(FileAction::MENU[i]);
                i += 1;
            }
            list
        };
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items: Rc::new(ITEMS),
            hidden: None,
            stash: None,
            commit: None,
            selected: FileAction::MENU.iter().position(|a| a.enabled(state)),
        }
    }

    pub(super) fn refresh_branch_actions(
        &mut self,
        enabled: impl Fn(&branches::GraphBranch, commands::Command) -> bool,
    ) {
        let Some(target) = self.commit.as_ref().and_then(|c| c.target.as_ref()) else {
            return;
        };
        for i in 0..self.items.len() {
            if let LogRef(action, old) = self.items[i] {
                let ready = enabled(target, action);
                if ready != old {
                    Rc::make_mut(&mut self.items)[i] = LogRef(action, ready);
                }
            }
        }
    }

    pub(super) fn branch_for(&self, item: Item) -> Option<&branches::GraphBranch> {
        let branch = self.commit.as_ref()?.target.as_ref()?;
        match item {
            LogRef(action, _) if branch.commands().contains(&action) => Some(branch),
            LogUndo if self.items.contains(&LogUndo) => Some(branch),
            _ => None,
        }
    }

    fn owns_items(&self, items: &Rc<[Item]>) -> bool {
        Rc::ptr_eq(&self.items, items)
    }

    fn step(&mut self, forward: bool, availability: Availability) {
        let count = self.items.len();
        let mut i = self.selected.unwrap_or(if forward { count - 1 } else { 0 });
        for _ in 0..count {
            i = (i + if forward { 1 } else { count - 1 }) % count;
            if self.items[i].enabled(availability) {
                self.selected = Some(i);
                self.scroll.scroll_to_item(i);
                return;
            }
        }
    }
}

pub(super) fn bind_keys(cx: &mut App) {
    for context in ["Inspector", "IndexWindow"] {
        for (i, key) in ["alt-f", "alt-e", "alt-v", "alt-g", "alt-w"]
            .into_iter()
            .enumerate()
        {
            cx.bind_keys([KeyBinding::new(key, Open(i), Some(context))]);
        }
        cx.bind_keys([
            KeyBinding::new("f10", Open(0), Some(context)),
            KeyBinding::new("ctrl-w", Run(Close), Some(context)),
            KeyBinding::new("f11", Run(Fullscreen), Some(context)),
            KeyBinding::new("shift-f6", Run(Previous), Some(context)),
            KeyBinding::new("f6", Run(Next), Some(context)),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("ctrl-a", Run(SelectAll), Some("InspectorLog")),
        KeyBinding::new("alt-up", Run(Previous), Some("Inspector")),
        KeyBinding::new("alt-down", Run(Next), Some("Inspector")),
        KeyBinding::new("alt-up", Run(Previous), Some("IndexWindow")),
        KeyBinding::new("alt-down", Run(Next), Some("IndexWindow")),
        KeyBinding::new("f5", Run(Reload), Some("IndexWindow")),
        KeyBinding::new("f5", Run(Reload), Some("Inspector")),
        KeyBinding::new("f3", Run(FindNext), Some("Inspector > CodeEditor")),
        KeyBinding::new("f3", Run(FindNext), Some("IndexWindow > CodeEditor")),
        KeyBinding::new("alt-1", Run(Head), Some("IndexWindow")),
        KeyBinding::new("alt-2", Run(Index), Some("IndexWindow")),
        KeyBinding::new("alt-3", Run(Working), Some("IndexWindow")),
        KeyBinding::new("escape", Dismiss, Some("IndexWindow")),
    ]);
    cx.bind_keys(file_bindings());
}

fn file_bindings() -> Vec<KeyBinding> {
    use commands::Command;
    let graph = Some("Inspector > (InspectorGraph && !MenuOpen)");
    let files = Some("Inspector > InspectorFiles");
    let editor = Some("(Inspector || IndexWindow) > (CodeEditor && !EditMenuTarget)");
    let list = Some("Inspector > (InspectorFiles && !MenuOpen)");
    let mut keys = vec![
        KeyBinding::new("shift-f10", workflow::FilePopup, graph),
        KeyBinding::new("menu", workflow::FilePopup, graph),
        KeyBinding::new("ctrl-c", Run(CopyHash), graph),
        KeyBinding::new(Command::Log.shortcut(true).0, Run(LogAt), graph),
        KeyBinding::new(Command::ResetCommit.shortcut(true).0, Run(LogReset), graph),
        KeyBinding::new("up", LogSelectPrev, graph),
        KeyBinding::new("ctrl-a", LogSelectAll, graph),
        KeyBinding::new("down", LogSelectNext, graph),
        KeyBinding::new("shift-down", LogExtendNext, graph),
        KeyBinding::new("shift-up", LogExtendPrev, graph),
        KeyBinding::new("shift-f10", workflow::FilePopup, list),
        KeyBinding::new("menu", workflow::FilePopup, list),
        KeyBinding::new("shift-f10", workflow::FilePopup, editor),
        KeyBinding::new("menu", workflow::FilePopup, editor),
        KeyBinding::new("up", workflow::PreviousFile, list),
        KeyBinding::new("down", workflow::NextFile, list),
        KeyBinding::new("enter", Run(Changed(FileAction::Show)), list),
    ];
    for (key, action) in [
        (Command::Show.shortcut(true).0, FileAction::Show),
        (Command::Log.shortcut(true).0, FileAction::Log),
        (Command::Blame.shortcut(true).0, FileAction::Blame),
        (Command::Edit.shortcut(true).0, FileAction::Edit),
        ("ctrl-d", FileAction::NewTab),
        (Command::CopyPath.shortcut(true).0, FileAction::CopyPath),
        (
            Command::CopyRelative.shortcut(true).0,
            FileAction::CopyRelative,
        ),
    ] {
        keys.push(KeyBinding::new(key, Run(Changed(action)), files));
    }
    keys
}

pub(super) fn run_editor_command(
    editor: &Entity<code_editor::CodeEditor>,
    command: EditCommand,
    window: &mut Window,
    cx: &mut App,
) {
    if editor.focus_handle(cx).is_focused(window) {
        editor.update(cx, |editor, cx| {
            if editor.edit_command_enabled(command) {
                editor.run_edit_command(command, window, cx);
            }
        });
    }
}

pub(super) trait MenuHost: Sized + 'static {
    fn active_menu(&mut self) -> &mut Option<Popup>;
    fn run_item(&mut self, item: Item, menu: Option<Popup>, w: &mut Window, cx: &mut Context<Self>);
    fn execute(&mut self, item: Item, w: &mut Window, cx: &mut Context<Self>) {
        let menu = self.active_menu().take();
        cx.notify();
        match item {
            Minimize => w.minimize_window(),
            Maximize => w.zoom_window(),
            Fullscreen => w.toggle_fullscreen(),
            _ => self.run_item(item, menu, w, cx),
        }
    }
}

fn sections(kind: WindowKind) -> [(&'static str, &'static [Item]); 5] {
    const WINDOW: &[Item] = &[Minimize, Maximize, Fullscreen];
    if kind == WindowKind::LogGraph {
        use FileAction as File;
        const RULE: Item = Changed(File::Rule);
        return [
            (
                tr!(MENU_FILE),
                &[
                    Changed(File::OpenVersion),
                    Changed(File::OpenLocal),
                    Changed(File::Reveal),
                    Changed(File::Edit),
                    RULE,
                    Changed(File::Patch),
                    RULE,
                    Reload,
                    Close,
                ],
            ),
            (
                tr!(COMMON_EDIT),
                &[
                    Copy,
                    SelectAll,
                    RULE,
                    CopyHash,
                    Changed(File::CopyName),
                    Changed(File::CopyPath),
                    Changed(File::CopyRelative),
                    RULE,
                    Find,
                    FindNext,
                    FindPrevious,
                ],
            ),
            (
                tr!(MENU_VIEW),
                &[
                    Split,
                    RULE,
                    Changed(File::Show),
                    Changed(File::NewTab),
                    Changed(File::CompareLocal),
                    Changed(File::CompareBefore),
                ],
            ),
            (
                tr!(WORKFLOW_GO_TO),
                &[
                    FindCommit,
                    LogWorking,
                    Changed(File::Log),
                    Changed(File::Blame),
                    Changed(File::History),
                    RULE,
                    Previous,
                    Next,
                ],
            ),
            (tr!(MENU_WINDOW), WINDOW),
        ];
    }
    let index = kind == WindowKind::Index;
    [
        (tr!(MENU_FILE), &[Save, Reload, Close]),
        (
            tr!(COMMON_EDIT),
            if index {
                &[
                    Undo,
                    Redo,
                    Cut,
                    Copy,
                    Paste,
                    SelectAll,
                    TakeHead,
                    TakeWorking,
                    Restore,
                    Find,
                    FindNext,
                    FindPrevious,
                ]
            } else {
                &[
                    TakeLeft,
                    TakeRight,
                    Undo,
                    Redo,
                    Cut,
                    Copy,
                    Paste,
                    SelectAll,
                    Find,
                    FindNext,
                    FindPrevious,
                ]
            },
        ),
        (tr!(MENU_VIEW), if index { &[Lines] } else { &[Split] }),
        (
            tr!(WORKFLOW_GO_TO),
            if index {
                &[Previous, Next, Head, Index, Working]
            } else {
                &[Previous, Next]
            },
        ),
        (tr!(MENU_WINDOW), WINDOW),
    ]
}

#[derive(Clone, Copy, Default)]
pub(super) struct GraphState {
    pub(super) git_unavailable: bool,
    pub(super) count: usize,
    pub(super) active: bool,
    pub(super) pick: bool,
    pub(super) write: bool,
    pub(super) undo: bool,
    pub(super) compare_base: bool,
    pub(super) batch_merge: bool,
    pub(super) edit_author: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Availability {
    pub(super) graph: GraphState,
    pub(super) file: Option<FileState>,
    pub(super) log: bool,
    pub(super) has_commit: bool,
    pub(super) has_diff: bool,
    pub(super) can_copy: bool,
    pub(super) can_select_all: bool,
    pub(super) save: bool,
    pub(super) reload: bool,
    pub(super) take_block: bool,
    pub(super) edit_text: bool,
}

pub(super) fn with_menu<T: MenuHost>(
    root: Div,
    active: Option<Popup>,
    viewport: gpui::Size<Pixels>,
    kind: WindowKind,
    bounds: &MenuBounds,
    availability: Availability,
    cx: &mut Context<T>,
) -> Div {
    let sections = sections(kind);
    let active_section = active.as_ref().and_then(|m| m.section);
    let bar = menu_bar(
        sections.iter().map(|(name, _)| (*name).into()),
        bounds,
        active_section,
        move |view, section, _, cx| {
            *view.active_menu() = section.map(|i| Popup::for_section(kind, i));
            cx.notify();
        },
        cx,
    );
    let root = root
        .relative()
        .on_action(cx.listener(move |v, action: &Open, _, cx| {
            *v.active_menu() = Some(Popup::for_section(kind, action.0));
            cx.notify();
        }))
        .on_action(cx.listener(move |v, run: &Run, w, cx| {
            // File shortcuts revalidate the live selection in the inspector.
            if matches!(run.0, Changed(_)) || run.0.enabled(availability) {
                v.execute(run.0, w, cx);
            }
        }))
        .child(bar);
    let Some(popup) = active else {
        return root;
    };
    // Bound actions run before raw keys. Keep navigation in the menu even over a diff or editor.
    let navigate = move |v: &mut T, key: &str, w: &mut Window, cx: &mut Context<T>| {
        let Some(menu) = v.active_menu().as_mut() else {
            return;
        };
        match key {
            "up" | "down" => menu.step(key == "down", availability),
            "right" | "left" => {
                if let Some(current) = menu.section {
                    let count = sections.len();
                    let delta = if key == "right" { 1 } else { count - 1 };
                    *menu = Popup::for_section(kind, (current + delta) % count);
                }
            }
            "escape" => *v.active_menu() = None,
            "enter" => {
                if let Some(i) = menu.selected {
                    let item = menu.items[i];
                    if item.enabled(availability) {
                        v.execute(item, w, cx);
                    }
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    };
    let hidden = popup.hidden.is_some();
    let root = root
        .capture_action(
            cx.listener(move |v, action: &list_keys::Move, w, cx| match action {
                list_keys::Move::Up => navigate(v, "up", w, cx),
                list_keys::Move::Down => navigate(v, "down", w, cx),
                _ => {}
            }),
        )
        .capture_action(cx.listener(move |v, _: &code_editor::Up, w, cx| navigate(v, "up", w, cx)))
        .capture_action(
            cx.listener(move |v, _: &code_editor::Down, w, cx| navigate(v, "down", w, cx)),
        )
        .capture_action(
            cx.listener(move |v, _: &code_editor::Newline, w, cx| navigate(v, "enter", w, cx)),
        )
        .capture_key_down(cx.listener(move |v, event: &gpui::KeyDownEvent, w, cx| {
            let key = &event.keystroke;
            if hidden
                && ((key.key == "menu" && key.modifiers == Default::default())
                    || (key.key == "f10" && key.modifiers == gpui::Modifiers::shift()))
            {
                navigate(v, "enter", w, cx);
            } else {
                navigate(v, &key.key, w, cx);
            }
        }));

    let (placement, width, top) = if let Some(section) = popup.section {
        let Some(button) = bounds.borrow().get(section).copied() else {
            return root;
        };
        (
            gpui::anchored()
                .position(button.bottom_left())
                .snap_to_window_with_margin(px(8.)),
            MENU_WIDTH,
            APPLICATION_BAR_HEIGHT,
        )
    } else {
        let files = matches!(popup.items.first(), Some(Changed(_)));
        (
            overlay::cursor_menu(popup.position),
            if files {
                368.
            } else if popup.commit.is_some() || popup.hidden.is_some() {
                MENU_WIDTH
            } else {
                288.
            },
            px(0.),
        )
    };
    let mut menu = overlay::menu_panel(
        "window-popup",
        px(width + overlay::MENU_GUTTER).min((viewport.width - px(16.)).max(px(1.))),
        (viewport.height - top - px(16.)).max(px(1.)),
    )
    .track_scroll(&popup.scroll);
    for (offset, &item) in popup.items.iter().enumerate() {
        if item == Changed(FileAction::Rule) {
            menu = menu.child(overlay::menu_rule());
            continue;
        }
        let (name, hint) = item.caption();
        let count = availability.graph.count;
        let name: gpui::SharedString = match item {
            LogPick if count > 1 => {
                tr_format!(CherryPickDialogCherryPickSelectedCommitsAction, count).into()
            }
            LogRevert if count > 1 => {
                tr_format!(CherryPickDialogRevertSelectedCommitsAction, count).into()
            }
            _ if let Some(commit) = &popup.commit => commit.label(item, name),
            _ => name.into(),
        };
        let id = ("window-command", offset);
        if !item.enabled(availability) {
            menu = menu.child(commands::disabled_item(id, name, hint, false));
            continue;
        }
        let row = if let (HiddenRef(index), Some(hidden)) = (item, &popup.hidden) {
            let source = popup.items.clone();
            hidden.row(index).on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    if v.active_menu()
                        .as_ref()
                        .is_some_and(|menu| menu.owns_items(&source))
                    {
                        v.execute(item, w, cx);
                    }
                }),
            )
        } else if let Some(commit) = &popup.commit
            && hint.is_empty()
        {
            overlay::menu_item_row(id, name, false, commit.subtitle(item))
        } else {
            shortcut_row(id, name, hint, false)
        };
        // Two branches on the same commit can have identical menu entries.
        // A late click from a dismissed popup must not use the new popup's target.
        let source = popup.items.clone();
        let hover_source = source.clone();
        menu = menu.child(
            row.when(popup.selected == Some(offset), |s| {
                s.bg(rgb(theme().active))
            })
            .on_mouse_move(cx.listener(move |view, _, _, cx| {
                if let Some(menu) = view.active_menu()
                    && menu.owns_items(&hover_source)
                    && menu.selected != Some(offset)
                {
                    menu.selected = Some(offset);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                if v.active_menu()
                    .as_ref()
                    .is_some_and(|menu| menu.owns_items(&source))
                {
                    v.execute(item, w, cx);
                }
            })),
        );
    }
    let mut backdrop = div().absolute().inset_0().top(top).occlude();
    for button in [MouseButton::Left, MouseButton::Right] {
        backdrop = backdrop.on_mouse_down(
            button,
            cx.listener(|v, _, _, cx| {
                *v.active_menu() = None;
                cx.stop_propagation();
                cx.notify();
            }),
        );
    }
    root.child(gpui::deferred(
        div()
            .absolute()
            .inset_0()
            .child(backdrop)
            .child(placement.child(menu)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_keys_follow_the_active_inspector_pane() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(file_bindings());
        for (root, pane, enabled) in [
            ("Inspector", "InspectorGraph", true),
            ("Inspector", "InspectorFiles RowEdges", true),
            ("Inspector", "CodeEditor", true),
            ("IndexWindow", "CodeEditor", true),
            ("IndexWindow", "TextField EditMenuTarget", false),
            ("Inspector", "CodeEditor EditMenuTarget", false),
            ("Inspector", "InspectorGraph MenuOpen", false),
            ("Inspector", "InspectorFiles MenuOpen", false),
            ("GitClient", "CodeEditor", false),
        ] {
            let contexts = [
                KeyContext::parse(root).unwrap(),
                KeyContext::parse(pane).unwrap(),
            ];
            for key in ["menu", "shift-f10"] {
                let hits = map
                    .bindings_for_input(&[Keystroke::parse(key).unwrap()], &contexts)
                    .0;
                assert_eq!(hits.len(), usize::from(enabled), "{root} {pane} {key}");
                if enabled {
                    assert!(hits[0].action().as_any().is::<workflow::FilePopup>());
                }
            }
        }
    }

    #[test]
    fn changed_file_shortcuts_require_the_detached_file_list() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(file_bindings());
        for (key, action) in [
            ("f4", FileAction::Show),
            ("enter", FileAction::Show),
            ("ctrl-l", FileAction::Log),
            ("ctrl-shift-l", FileAction::Blame),
            ("ctrl-e", FileAction::Edit),
            ("ctrl-d", FileAction::NewTab),
            ("alt-insert", FileAction::CopyPath),
            ("alt-shift-insert", FileAction::CopyRelative),
        ] {
            for focus in ["InspectorFiles", "TextField", "CodeEditor", "DiffSearch"] {
                let hits = map
                    .bindings_for_input(
                        &[Keystroke::parse(key).unwrap()],
                        &[
                            KeyContext::parse("Inspector").unwrap(),
                            KeyContext::parse(focus).unwrap(),
                        ],
                    )
                    .0;
                if focus == "InspectorFiles" {
                    assert_eq!(hits.len(), 1);
                    assert_eq!(
                        hits[0].action().as_any().downcast_ref::<Run>(),
                        Some(&Run(Changed(action)))
                    );
                } else {
                    assert!(hits.is_empty(), "{key} in {focus}");
                }
            }
        }
    }

    #[test]
    fn stash_popup_keeps_the_clicked_entry_and_disables_unavailable_actions() {
        use super::super::stash::StashOperation;
        use branches::test_git as git;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "--initial-branch=main"]);
        git(root, &["config", "user.name", "UI Test"]);
        git(root, &["config", "user.email", "ui@example.test"]);
        git(root, &["commit", "--allow-empty", "-m", "base"]);
        std::fs::write(root.join("note"), "changed").unwrap();
        git(root, &["stash", "push", "-u", "-m", "note"]);
        let snapshot = githalo::stash::read_stashes(&githalo::worktree::WorktreeTarget {
            id: githalo::worktree::WorktreeId::new(1).unwrap(),
            root: root.canonicalize().unwrap(),
            path_revision: 0,
        })
        .unwrap();
        let entry = &snapshot.entries()[0];
        let popup = Popup::for_stash(Default::default(), entry, |a| {
            a == StashMenuAction::CopyMessage
        });
        assert_eq!(popup.stash.as_deref(), Some(entry));
        let actions = popup
            .items
            .iter()
            .filter_map(|item| match item {
                LogStash(action, _) => Some(*action),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(actions, StashMenuAction::ALL);
        assert_eq!(
            actions.last(),
            Some(&StashMenuAction::Review(StashOperation::Drop))
        );
        assert!(popup.items[0].enabled(Default::default()));
        assert!(
            popup.items[1..]
                .iter()
                .all(|i| !i.enabled(Default::default()))
        );
    }

    #[test]
    fn graph_commands_require_the_right_selection_and_worktree() {
        let mut a = Availability {
            has_commit: true,
            graph: GraphState {
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(CopyHash.enabled(a) && LogAt.enabled(a));
        for item in [
            LogWorking,
            LogCompare,
            LogPick,
            LogRevert,
            LogBranch,
            LogPush,
            LogReset,
            LogTag,
            LogComments,
            LogReuseMessage,
            LogAuthor,
            LogRebase,
            LogUndo,
        ] {
            assert!(!item.enabled(a));
        }
        a.graph.active = true;
        a.graph.write = true;
        a.graph.pick = true;
        assert!(LogComments.enabled(a) && LogReuseMessage.enabled(a));
        assert!(!LogAuthor.enabled(a));
        a.graph.edit_author = true;
        assert!(LogAuthor.enabled(a) && LogReset.enabled(a) && LogTag.enabled(a));
        assert!(!LogUndo.enabled(a));
        a.graph.count = 2;
        assert!(!LogComments.enabled(a) && !LogReuseMessage.enabled(a));
        assert!(!LogAuthor.enabled(a) && !LogReset.enabled(a) && !LogAt.enabled(a));
        assert!(LogCompare.enabled(a) && LogPick.enabled(a));
        a.graph.batch_merge = true;
        assert!(!LogPick.enabled(a) && !LogRevert.enabled(a));
        let menu = Popup::for_log_commit(Default::default(), a, None, None);
        assert_eq!(menu.items[menu.selected.unwrap()], LogCompare);
    }

    #[test]
    fn graph_menu_distinguishes_the_commit_from_local_and_remote_badges() {
        use commands::Command::{
            BranchDelete, BranchLog, BranchPush, BranchPushTo, BranchRename, Checkout,
        };
        use githalo::history::{CommitRef, CommitRefKind::*};
        use githalo::worktree::{WorktreeId, WorktreeTarget};

        let badge = |kind, name: &str| {
            branches::GraphBranch::reference(&CommitRef {
                kind,
                name: name.into(),
            })
        };
        assert_eq!(badge(Head, "develop"), badge(LocalBranch, "develop"));
        assert_eq!(badge(Head, "HEAD"), None);
        assert_eq!(badge(Tag, "develop"), None);
        let mut a = Availability::default();
        a.graph.active = true;
        a.graph.count = 1;
        let menu = |reference: Option<String>| {
            let info = CommitContext {
                short: "12345678".into(),
                branch: "develop".into(),
                base: None,
                target: reference.map(|r| {
                    branches::GraphBranch::new(
                        WorktreeTarget {
                            id: WorktreeId::new(1).unwrap(),
                            root: Default::default(),
                            path_revision: 0,
                        },
                        "1".repeat(40),
                        r,
                    )
                }),
            };
            Popup::for_log_commit(Default::default(), a, Some(info), None)
        };
        let commit = menu(None);
        assert!(commit.items.contains(&LogPush));
        assert!(!commit.items.iter().any(|i| matches!(i, LogRef(..))));
        let local = menu(badge(Head, "develop"));
        let remote = menu(badge(RemoteBranch, "origin/develop"));
        let has = |m: &Popup, cmd| {
            m.items
                .iter()
                .any(|i| matches!(i, LogRef(c, _) if *c == cmd))
        };
        for m in [&local, &remote] {
            assert!(has(m, BranchLog) && has(m, Checkout) && has(m, BranchDelete));
            assert!(!m.items.contains(&LogPush));
            assert!(m.items.contains(&LogPick) && m.items.contains(&CopyHash));
        }
        for cmd in [BranchPush, BranchPushTo, BranchRename] {
            assert!(has(&local, cmd));
            assert!(!has(&remote, cmd));
        }
        assert_eq!(
            remote.branch_for(LogRef(BranchLog, false)).unwrap().name(),
            "origin/develop"
        );
        let mut open = remote;
        assert!(open.items.contains(&LogRef(BranchLog, false)));
        open.refresh_branch_actions(|target, action| {
            target.name() == "origin/develop" && action == BranchLog
        });
        assert!(open.items.contains(&LogRef(BranchLog, true)));
        assert!(open.items.contains(&LogRef(BranchDelete, false)));
        assert!(LogRef(BranchLog, true).enabled(a));
        a.graph.git_unavailable = true;
        assert!(!LogRef(BranchLog, true).enabled(a));
        open.refresh_branch_actions(|_, _| false);
        assert!(open.items.contains(&LogRef(BranchLog, false)));
    }

    #[test]
    fn overflow_keyboard_navigation_reaches_the_last_hidden_branch() {
        use githalo::history::{Commit, CommitRef, CommitRefKind};
        use githalo::worktree::{WorktreeId, WorktreeTarget};
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: Default::default(),
            path_revision: 0,
        };
        let commit = Commit {
            oid: "b".repeat(40),
            parents: vec![],
            author: String::new(),
            subject: String::new(),
            date: String::new(),
            author_email: String::new(),
            gravatar: None,
            timestamp: None,
            refs: (0..100)
                .map(|i| CommitRef {
                    kind: CommitRefKind::LocalBranch,
                    name: format!("feature/{i}"),
                })
                .collect(),
            is_unpushed: false,
            stash: None,
        };
        let hidden = history::HiddenRefs::new(&target, &commit, commit.refs.iter(), 3).unwrap();
        let mut popup = Popup::for_hidden_refs(Default::default(), hidden);
        assert_eq!(popup.items.len(), 97);
        assert_eq!(popup.selected, Some(0));
        popup.step(false, Availability::default());
        let HiddenRef(index) = popup.items[popup.selected.unwrap()] else {
            panic!("expected overflow choice")
        };
        let (_, badge) = popup.hidden_choice(index, &target, &commit.oid).unwrap();
        assert_eq!(badge.name, "feature/99");
        popup.step(true, Availability::default());
        assert_eq!(popup.selected, Some(0));
    }

    #[test]
    fn shared_commit_routes_each_badge_menu_to_its_own_full_ref() {
        use githalo::history::{Commit, CommitRef, CommitRefKind::*};
        use githalo::worktree::{WorktreeId, WorktreeTarget};
        use std::cell::RefCell;

        let repo = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: Default::default(),
            path_revision: 0,
        };
        // The last two labels look identical but live in different namespaces.
        let commit = Commit {
            oid: "a".repeat(40),
            parents: vec![],
            author: "Alice".into(),
            author_email: String::new(),
            gravatar: None,
            subject: "shared tip".into(),
            date: "2026-01-01".into(),
            timestamp: None,
            refs: [
                (Head, "dev"),
                (LocalBranch, "origin/dev"),
                (RemoteBranch, "origin/dev"),
            ]
            .into_iter()
            .map(|(kind, name)| CommitRef {
                kind,
                name: name.into(),
            })
            .collect(),
            is_unpushed: false,
            stash: None,
        };
        let mut a = Availability::default();
        a.graph.active = true;
        a.graph.count = 1;
        let menus = RefCell::new(Vec::new());
        let columns = history::LogColumns::new(
            px(1200.),
            None,
            Default::default(),
            false,
            Default::default(),
        );
        let _row = columns.row(
            &commit,
            0,
            true,
            commit.refs.iter(),
            |badge, reference| {
                let context = CommitContext {
                    short: history::short_oid(&commit.oid).to_owned(),
                    branch: "dev".into(),
                    base: None,
                    target: Some(branches::GraphBranch::new(
                        repo.clone(),
                        commit.oid.clone(),
                        reference,
                    )),
                };
                menus.borrow_mut().push(Popup::for_log_commit(
                    Default::default(),
                    a,
                    Some(context),
                    None,
                ));
                badge
            },
            |_, _, _| {},
        );
        let menus = menus.into_inner();
        let expected = [
            "refs/heads/dev",
            "refs/heads/origin/dev",
            "refs/remotes/origin/dev",
        ];
        assert_eq!(menus.len(), expected.len());
        for (menu, reference) in menus.iter().zip(expected) {
            menu.assert_branch_actions(&repo, &commit.oid, reference, false);
        }
        assert!(menus[0].clone().owns_items(&menus[0].items));
        assert!(!menus[1].owns_items(&menus[0].items));
        assert!(!menus[2].owns_items(&menus[1].items));
    }

    #[test]
    fn single_commit_menu_identifies_target_and_available_comparison() {
        let info = CommitContext {
            target: None,
            short: history::short_oid("34bd1c22174e1be2dd2d5fed98bf9f1f56a7e719").into(),
            branch: "develop".into(),
            base: Some("01234567".into()),
        };
        assert!(info.label(CopyHash, "").contains("34bd1c22"));
        assert!(info.label(LogSelectBase, "").contains("34bd1c22"));
        assert!(info.label(LogCompareBase, "").contains("01234567"));
        for item in [LogPick, LogRevert, LogPush] {
            assert!(info.subtitle(item).unwrap().contains("34bd1c22"));
        }
        let mut a = Availability::default();
        a.graph.active = true;
        a.graph.count = 1;
        let menu = Popup::for_log_commit(Default::default(), a, None, None);
        assert!(menu.items.contains(&LogSelectBase));
        assert!(!menu.items.contains(&LogCompareBase));
        assert!(!menu.items.contains(&LogUndo));
        a.graph.compare_base = true;
        let menu = Popup::for_log_commit(Default::default(), a, Some(info), None);
        assert!(menu.items.contains(&LogCompareBase));
        assert!(LogCompareBase.enabled(a));
        a.graph.count = 2;
        assert!(!LogSelectBase.enabled(a) && !LogCompareBase.enabled(a));
    }

    #[test]
    fn open_menu_owns_navigation_and_enter() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(file_bindings());
        let stack = [
            KeyContext::parse("Inspector").unwrap(),
            KeyContext::parse("InspectorFiles MenuOpen").unwrap(),
        ];
        for key in ["up", "down", "enter"] {
            assert!(
                map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &stack)
                    .0
                    .is_empty()
            );
        }
    }

    #[test]
    fn missing_git_blocks_graph_and_file_commands_but_keeps_clipboard_and_local_files() {
        let a = Availability {
            has_commit: true,
            graph: GraphState {
                count: 1,
                active: true,
                write: true,
                pick: true,
                git_unavailable: true,
                ..Default::default()
            },
            file: Some(FileState {
                active: true,
                single: true,
                writable: true,
                local: true,
                git_unavailable: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        for item in [
            LogAt,
            LogPick,
            LogReset,
            LogBranch,
            LogPush,
            LogTag,
            LogWorking,
            Changed(FileAction::Log),
            Changed(FileAction::Blame),
            Changed(FileAction::Revert),
        ] {
            assert!(!item.enabled(a));
        }
        for item in [
            CopyHash,
            CopyMessage,
            Changed(FileAction::Edit),
            Changed(FileAction::Reveal),
            Changed(FileAction::CopyPath),
        ] {
            assert!(item.enabled(a));
        }
    }

    #[test]
    fn changed_file_menu_skips_unavailable_commands_and_separators() {
        use FileAction::*;
        let mut state = FileState {
            active: true,
            single: true,
            deleted: true,
            ..Default::default()
        };
        let mut menu = Popup::for_log_file(Default::default(), state);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(Show));
        let available = Availability {
            file: Some(state),
            ..Default::default()
        };
        menu.step(true, available);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(Log));
        menu.step(true, available);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(NewTab));
        assert!(!OpenVersion.enabled(state) && !Edit.enabled(state) && !Blame.enabled(state));
        state.local = true;
        state.working_change = true;
        state.writable = true;
        state.multiple_files = true;
        assert!(Edit.enabled(state) && WorkingTree.enabled(state) && CompareLocal.enabled(state));
        assert!(Extract.enabled(state) && Drop.enabled(state));
        state.merge = true;
        assert!(!Extract.enabled(state) && !Drop.enabled(state));
        state.active = false;
        let mut menu = Popup::for_log_file(Default::default(), state);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(Log));
        menu.step(
            false,
            Availability {
                file: Some(state),
                ..Default::default()
            },
        );
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(CopyRelative));
        for &action in FileAction::MENU {
            assert_eq!(
                action.enabled(state),
                matches!(action, Log | CopyName | CopyPath | CopyRelative)
            );
        }
    }

    #[test]
    fn keyboard_skips_disabled_save() {
        let mut file = Popup::for_section(WindowKind::Compare, 0);
        file.step(true, Availability::default());
        assert_eq!(file.selected, Some(2));
        file.step(
            false,
            Availability {
                reload: true,
                save: false,
                ..Default::default()
            },
        );
        assert_eq!(file.selected, Some(1));
        file.step(
            false,
            Availability {
                reload: true,
                save: true,
                ..Default::default()
            },
        );
        assert_eq!(file.selected, Some(0));
    }

    #[test]
    fn diff_menu_has_standard_commands_and_skips_disabled_entries() {
        use DiffSelectionSide::*;
        let patch = history::ParsedPatch::for_path("@@ -1 +1 @@\n-старое\n+новое\n", None);
        for side in [SplitLeft, SplitRight, Unified] {
            patch.selection.clear();
            let popup = Popup::for_diff(Default::default(), &patch, side, None);
            assert_eq!(popup.selected, Some(8));
            let rule = Changed(FileAction::Rule);
            assert_eq!(
                &*popup.items,
                &[
                    Diff(side, EditCommand::Undo, false),
                    Diff(side, EditCommand::Redo, false),
                    rule,
                    Diff(side, EditCommand::Cut, false),
                    Diff(side, EditCommand::Copy, false),
                    Diff(side, EditCommand::Paste, false),
                    Diff(side, EditCommand::Delete, false),
                    rule,
                    Diff(side, EditCommand::SelectAll, true),
                ]
            );
            assert!(patch.select_all_for_side(side));
            let mut menu = Popup::for_diff(Default::default(), &patch, side, Some(1));
            assert_eq!(menu.selected, Some(4));
            assert_eq!(menu.items[4], Diff(side, EditCommand::Copy, true));
            assert_eq!(menu.items[4].caption(), EditCommand::Copy.caption());
            for (forward, expected) in [(true, 8), (true, 10), (true, 4), (false, 10)] {
                menu.step(forward, Availability::default());
                assert_eq!(menu.selected, Some(expected));
            }
            assert_eq!(menu.items[10], CopyLine(side, 1));
        }
        let added = history::ParsedPatch::for_path("@@ -0,0 +1 @@\n+новое\n", None);
        let empty = Popup::for_diff(Default::default(), &added, SplitLeft, None);
        assert_eq!(empty.selected, None);
        assert!(
            empty
                .items
                .iter()
                .all(|i| !i.enabled(Availability::default()))
        );
    }

    #[test]
    fn log_menu_uses_the_selected_commit_and_file_without_editor_commands() {
        let sections = sections(WindowKind::LogGraph);
        let all: Vec<_> = sections
            .iter()
            .flat_map(|(_, items)| items.iter().copied())
            .collect();
        assert!(all.contains(&Reload));
        for command in [Save, Undo, Redo, Cut, Paste, TakeLeft, TakeRight] {
            assert!(!all.contains(&command));
        }
        let empty = Availability {
            log: true,
            ..Default::default()
        };
        for command in [
            CopyHash,
            Copy,
            SelectAll,
            Split,
            Previous,
            Next,
            Changed(FileAction::Log),
        ] {
            assert!(all.contains(&command));
            assert!(!command.enabled(empty));
        }
        assert!(FindCommit.enabled(empty));
        let mut file = Popup::for_section(WindowKind::LogGraph, 0);
        file.step(true, empty);
        assert_eq!(file.items[file.selected.unwrap()], Close);
        let loaded = Availability {
            has_commit: true,
            has_diff: true,
            file: Some(FileState {
                active: true,
                single: true,
                ..Default::default()
            }),
            ..empty
        };
        file.step(true, loaded);
        assert_eq!(
            file.items[file.selected.unwrap()],
            Changed(FileAction::OpenVersion)
        );
        file.step(true, loaded);
        assert_eq!(
            file.items[file.selected.unwrap()],
            Changed(FileAction::Patch)
        );
        assert!(CopyHash.enabled(loaded) && Split.enabled(loaded));
        for action in [
            FileAction::Show,
            FileAction::NewTab,
            FileAction::Log,
            FileAction::Blame,
            FileAction::CompareLocal,
            FileAction::CopyName,
            FileAction::CopyPath,
            FileAction::CopyRelative,
        ] {
            assert!(all.contains(&Changed(action)) && Changed(action).enabled(loaded));
        }
    }

    #[test]
    fn editor_commands_are_scoped_to_their_window() {
        for kind in [WindowKind::Index, WindowKind::Compare] {
            let index = kind == WindowKind::Index;
            let menus = sections(kind);
            assert_eq!(
                menus.map(|s| s.0),
                ["File", "Edit", "View", "Go To", "Window"]
            );
            assert_eq!(menus[1].1.contains(&TakeHead), index);
            assert!(menus[3].1.contains(&Previous));
            assert_eq!(menus[3].1.contains(&Head), index);
            assert!(menus[0].1.contains(&Save) && menus[0].1.contains(&Close));
        }
    }
}
