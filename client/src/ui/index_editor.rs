use super::code_editor::CodeEditor;
mod navigation;
use super::window_menu::{Item, MenuHost};
use super::*;
use githalo::staging::{ChangesSnapshot, IndexDocument, IndexRevision};
use gpui::WeakEntity;
use navigation::Navigation;
use std::sync::Arc;

#[cfg(all(test, windows))]
mod native_test;

pub(super) struct IndexWindow {
    panes: panes::Layout<Self>,
    menu: Option<window_menu::Popup>,
    menu_bounds: window_menu::MenuBounds,
    find: Entity<TextField>,
    search_pane: usize,
    find_case: bool,
    owner: WeakEntity<DesktopView>,
    revision: IndexRevision,
    navigation: Navigation,
    editors: [Entity<CodeEditor>; 3],
    saving: bool,
    confirm_close: bool,
    message: Option<String>,
}

impl DesktopView {
    pub(super) fn has_index_window(&mut self, cx: &mut Context<Self>) -> bool {
        self.index_windows.retain(|w| w.upgrade().is_some());
        self.compare_windows.retain(|w| w.upgrade().is_some());
        if self.index_windows.is_empty()
            && !self
                .compare_windows
                .iter()
                .filter_map(|w| w.upgrade())
                .any(|w| w.read(cx).has_draft(cx))
        {
            return false;
        }
        self.notice = Some(tr!(WORKFLOW_CLOSE_EDITOR).to_owned());
        cx.notify();
        true
    }

    pub(super) fn open_index(
        &mut self,
        snapshot: Arc<ChangesSnapshot>,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if !self
            .workspace
            .daily
            .changes
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &snapshot))
            || self.workspace.daily.changes_loading
            || !self.daily_can_write()
        {
            return;
        }
        let target = snapshot.worktree.clone();
        let task = cx
            .background_executor()
            .spawn(async move { load_index(&snapshot, &path) });
        cx.spawn(async move |owner, cx| {
            let result = task.await;
            let opened = owner.update(cx, |view, cx| {
                if view.active_worktree() != Some(&target) {
                    return None;
                }
                match result {
                    Ok((doc, navigation)) => {
                        let title = format!(
                            "{} · {} · GitHalo",
                            doc.revision.path().display(),
                            tr!(WORKFLOW_INDEX)
                        );
                        let options = super::detached::options(
                            title,
                            view.window_placements.get(&WindowKind::Index),
                            cx,
                        );
                        let parent = cx.weak_entity();
                        Some(cx.open_window(options, move |window, cx| {
                            cx.new(|cx| IndexWindow::new(parent, doc, navigation, window, cx))
                        }))
                    }
                    Err(error) => {
                        view.notice = Some(error);
                        cx.notify();
                        None
                    }
                }
            });
            let Some(opened) = opened.ok().flatten() else {
                return;
            };
            match opened.await {
                Ok(handle) => {
                    let registered = owner.update(cx, |view, cx| {
                        if view.active_worktree() != Some(&target) {
                            return false;
                        }
                        let Ok(entity) = handle.entity(cx) else {
                            return false;
                        };
                        view.index_windows.retain(|w| w.upgrade().is_some());
                        view.index_windows.push(entity.downgrade());
                        cx.notify();
                        true
                    });
                    if !matches!(registered, Ok(true)) {
                        cx.update(|cx| {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        });
                    }
                }
                Err(error) => {
                    let _ = owner.update(cx, |view, cx| {
                        if view.active_worktree() == Some(&target) {
                            view.notice = Some(error.to_string());
                            cx.notify();
                        }
                    });
                }
            }
        })
        .detach();
    }
}

fn load_index(
    snapshot: &ChangesSnapshot,
    path: &std::path::Path,
) -> Result<(IndexDocument, Navigation), String> {
    let doc = IndexDocument::load(snapshot, path)?;
    Ok((doc, Navigation::load(snapshot, path)))
}

impl panes::Host for IndexWindow {
    fn layout(&mut self) -> &mut panes::Layout<Self> {
        &mut self.panes
    }
    fn save_split(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.panes.save_to(&self.owner, id, cx);
    }
}

impl IndexWindow {
    fn new(
        owner: WeakEntity<DesktopView>,
        doc: IndexDocument,
        navigation: Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = doc.revision.path();
        let editor = |content, read_only, cx: &mut Context<Self>| {
            cx.new(|cx| CodeEditor::new(path.to_owned(), content, 0, None, read_only, cx))
        };
        let editors = [
            editor(doc.head, true, cx),
            editor(doc.staged, false, cx),
            editor(doc.working, true, cx),
        ];
        editors[1].focus_handle(cx).focus(window, cx);
        let find = cx.new(|cx| TextField::search(githalo::i18n::msg::WORKFLOW_FIND, cx));
        cx.subscribe_in(&find, window, |view, _, _: &text_field::Changed, w, cx| {
            view.search(None, w, cx);
        })
        .detach();
        for (i, editor) in editors.iter().enumerate() {
            if i != 1 {
                cx.observe(editor, |_, _, cx| cx.notify()).detach();
            }
            cx.subscribe_in(
                editor,
                window,
                move |view, _, event: &code_editor::EditorEvent, w, cx| {
                    match event {
                        code_editor::EditorEvent::OpenFind { initial_query, .. } => {
                            if let Some(query) = initial_query {
                                view.find
                                    .update(cx, |field, cx| field.set_text(query.clone(), cx));
                            }
                        }
                        code_editor::EditorEvent::OpenGotoLine => view
                            .find
                            .update(cx, |field, cx| field.set_text(":".into(), cx)),
                        _ => return,
                    }
                    view.set_search_pane(i, cx);
                    view.find.focus_handle(cx).focus(w, cx);
                },
            )
            .detach();
        }
        cx.observe(&editors[1], |view, _, cx| {
            if !view.saving {
                cx.notify();
            }
        })
        .detach();
        let weak = cx.weak_entity();
        window_placement::observe(WindowKind::Index, owner.clone(), window, cx);
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |v, cx| v.can_close(cx)).unwrap_or(true)
        });
        Self {
            panes: panes::Layout::detached(&owner, cx),
            menu: None,
            menu_bounds: Default::default(),
            find,
            find_case: false,
            search_pane: 1,
            owner,
            revision: doc.revision,
            navigation,
            editors,
            saving: false,
            confirm_close: false,
            message: None,
        }
    }

    fn search(&mut self, step: Option<bool>, w: &Window, cx: &mut Context<Self>) {
        let field = self.find.read(cx);
        if field.is_composing() {
            return;
        }
        search_nav::editor_search(
            &self.editors[self.search_pane],
            &self.find,
            self.find_case,
            step,
            w,
            cx,
        );
        cx.notify();
    }

    fn set_search_pane(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.search_pane == index {
            return;
        }
        search_nav::switch_editor(
            &self.editors[self.search_pane],
            &self.editors[index],
            &self.find,
            self.find_case,
            cx,
        );
        self.search_pane = index;
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if self.editors[1].read(cx).is_dirty() {
            self.message = Some(tr!(WORKFLOW_RELOAD_INDEX).into());
            return;
        }
        let target = self.revision.target().clone();
        let path = self.revision.path().to_owned();
        self.saving = true;
        let task = cx.background_spawn(async move {
            let snapshot = githalo::staging::changes(&target)?;
            load_index(&snapshot, &path)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |v, cx| {
                v.saving = false;
                if v.editors[1].read(cx).is_dirty() {
                    v.message = Some(tr!(WORKFLOW_RELOAD_INDEX).into());
                } else {
                    match result {
                        Ok((doc, navigation)) => {
                            v.revision = doc.revision;
                            v.navigation = navigation;
                            v.message = None;
                            for (ed, text) in
                                v.editors.iter().zip([doc.head, doc.staged, doc.working])
                            {
                                ed.update(cx, |ed, cx| {
                                    ed.sync_saved_revision(
                                        &text,
                                        ed.base_revision() + 1,
                                        None,
                                        false,
                                        true,
                                        cx,
                                    )
                                });
                            }
                        }
                        Err(e) => v.message = Some(e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.saving {
            return false;
        }
        if !self.editors[1].read(cx).is_dirty() {
            return true;
        }
        self.confirm_close = true;
        cx.notify();
        false
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let editor = self.editors[1].read(cx);
        if self.saving || !editor.is_dirty() {
            return;
        }
        let content = if editor.uses_crlf() {
            editor.text().replace('\n', "\r\n")
        } else {
            editor.text().to_owned()
        };
        let Ok(receiver) = self.owner.update(cx, |owner, cx| {
            let rx = owner
                .workspace
                .save_index_document(self.revision.clone(), content.clone());
            cx.notify();
            rx
        }) else {
            return;
        };
        self.saving = true;
        self.message = None;
        self.confirm_close = false;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let result = receiver
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr!(WORKFLOW_SAVE_ERROR).into()));
            let _ = weak.update(cx, |view, cx| {
                view.saving = false;
                match result {
                    Ok(revision) => {
                        view.revision = revision;
                        view.navigation = Navigation::default();
                        view.editors[1].update(cx, |editor, cx| {
                            editor.sync_saved_revision(
                                &content,
                                editor.base_revision() + 1,
                                None,
                                true,
                                false,
                                cx,
                            )
                        });
                        view.message = Some(tr!(WORKFLOW_SAVED).into());
                    }
                    Err(e) => view.message = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_editor_menu(&mut self, index: usize, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.set_search_pane(index, cx);
        let extra: &[Item] = match index {
            0 => &[Item::TakeHead, Item::Find, Item::Lines],
            2 => &[Item::TakeWorking, Item::Find, Item::Lines],
            _ => &[Item::Find, Item::Save],
        };
        self.menu = Some(window_menu::Popup::for_editor(
            index,
            position,
            self.editors[index].read(cx),
            extra,
            cx,
        ));
        cx.notify();
    }

    fn pane(&self, index: usize, title: &'static str, cx: &mut Context<Self>) -> Div {
        div()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, _, cx| v.set_search_pane(index, cx)),
            )
            .on_action(cx.listener(move |v, _: &workflow::FilePopup, w, cx| {
                let editor = &v.editors[index];
                if v.menu.is_none()
                    && editor.focus_handle(cx).is_focused(w)
                    && let Some(anchor) = editor.read(cx).caret_menu_anchor()
                {
                    v.open_editor_menu(index, anchor, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, event: &gpui::MouseDownEvent, w, cx| {
                    v.editors[index].focus_handle(cx).focus(w, cx);
                    v.open_editor_menu(index, event.position, cx);
                    cx.stop_propagation();
                }),
            )
            .flex()
            .flex_col()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(
                div()
                    .h(px(36.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(8.))
                    .child(elide(format!("{} ({title})", self.revision.path().display())).flex_1())
                    .when(index == 1, |row| {
                        row.child(
                            icon_button(
                                "restore-index-head",
                                Icon::Rollback,
                                tr!(WORKFLOW_RESTORE),
                            )
                            .on_click(
                                cx.listener(|view, _, w, cx| view.execute(Item::Restore, w, cx)),
                            ),
                        )
                    }),
            )
            .child(self.editors[index].clone())
    }
}

impl MenuHost for IndexWindow {
    fn active_menu(&mut self) -> &mut Option<window_menu::Popup> {
        &mut self.menu
    }
    fn run_item(
        &mut self,
        item: Item,
        _menu: Option<window_menu::Popup>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self
            .editors
            .iter()
            .position(|editor| editor.focus_handle(cx).is_focused(w))
            .unwrap_or(self.search_pane);
        match item {
            Item::Editor(pane, command, true) => {
                window_menu::run_editor_command(&self.editors[pane], command, w, cx);
            }
            Item::Save => self.save(cx),
            Item::Reload => self.reload(cx),
            Item::Previous | Item::Next => {
                if let Some(lines) = self.navigation.step(item == Item::Next) {
                    for (editor, line) in self.editors.iter().zip(lines) {
                        editor.update(cx, |ed, cx| ed.goto_line(line, w, cx));
                    }
                } else {
                    self.message = Some(tr!(WORKFLOW_NO_HUNKS).into());
                }
            }
            Item::Close => {
                if self.can_close(cx) {
                    w.remove_window();
                }
            }
            Item::Head | Item::Index | Item::Working => {
                let pane = if item == Item::Head {
                    0
                } else if item == Item::Index {
                    1
                } else {
                    2
                };
                self.set_search_pane(pane, cx);
                self.editors[pane].focus_handle(cx).focus(w, cx);
            }
            Item::TakeHead | Item::TakeWorking | Item::Restore => {
                let source = self.editors[if item == Item::TakeWorking { 2 } else { 0 }].read(cx);
                let text = if item == Item::Restore {
                    source.text()
                } else {
                    source.selected_text()
                }
                .to_owned();
                if item == Item::Restore || !text.is_empty() {
                    self.editors[1].update(cx, |ed, cx| {
                        if item == Item::Restore {
                            ed.replace_draft(&text, w, cx);
                        } else {
                            ed.insert_selection(&text, w, cx);
                        }
                    });
                    self.editors[1].focus_handle(cx).focus(w, cx);
                }
            }
            Item::Lines => {
                let visible = !self.editors[1].read(cx).show_line_numbers();
                for editor in &self.editors {
                    editor.update(cx, |ed, cx| ed.set_show_line_numbers(visible, cx));
                }
            }
            Item::Find => {
                self.set_search_pane(active, cx);
                self.find.focus_handle(cx).focus(w, cx);
            }
            Item::FindNext | Item::FindPrevious => {
                self.set_search_pane(active, cx);
                self.search(Some(item == Item::FindNext), w, cx);
            }
            Item::Undo | Item::Redo | Item::Cut | Item::Copy | Item::Paste | Item::SelectAll => {
                let target = if matches!(item, Item::Copy | Item::SelectAll) {
                    active
                } else {
                    1
                };
                self.editors[target].focus_handle(cx).focus(w, cx);
                item.dispatch_editor(w, cx);
            }
            _ => {}
        }
    }
}

impl Render for IndexWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dirty = self.editors[1].read(cx).is_dirty();
        let query = self.find.read(cx).text();
        let status = if query.is_empty() || search_nav::line_number(query).is_some() {
            search_nav::Status::Idle
        } else {
            search_nav::Status::editor(self.editors[self.search_pane].read(cx))
        };
        let root = div()
            .key_context("IndexWindow")
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme().panel))
            .text_color(rgb(theme().text))
            .text_size(px(13.))
            .on_action(cx.listener(|view, _: &SaveFile, _, cx| view.save(cx)))
            .on_action(cx.listener(|view, _: &Dismiss, w, cx| {
                if view.menu.take().is_none() {
                    view.editors[view.search_pane].focus_handle(cx).focus(w, cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &workflow::FocusDiffSearch, w, cx| {
                view.execute(Item::Find, w, cx)
            }))
            .on_action(cx.listener(|view, _: &workflow::FindPrevious, w, cx| {
                view.execute(Item::FindPrevious, w, cx)
            }))
            .on_action(cx.listener(|view, _: &workflow::FindNext, w, cx| {
                view.execute(Item::FindNext, w, cx)
            }))
            .on_action(cx.listener(|v, _: &Quit, w, cx| {
                if v.can_close(cx) {
                    w.remove_window();
                }
            }));
        let (head, working) = self.panes.columns(
            window.viewport_size().width,
            ("index-head", 1. / 3., px(160.)),
            ("index-working", 1. / 3., px(160.)),
            px(180.),
        );
        window_menu::with_menu(
            panes::track(root, cx),
            self.menu.clone(),
            window.viewport_size(),
            WindowKind::Index,
            &self.menu_bounds,
            window_menu::Availability {
                save: dirty && !self.saving,
                reload: !dirty && !self.saving,
                edit_text: true,
                ..Default::default()
            },
            cx,
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .p(px(4.))
                .gap(px(8.))
                .child(
                    command_button("save-index", tr!(COMMON_SAVE), true, dirty && !self.saving)
                        .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
                )
                .child(
                    icon_button("index-reload", Icon::Reload, tr!(WORKFLOW_RELOAD))
                        .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Reload, w, cx))),
                )
                .child(
                    icon_button(
                        "index-previous",
                        Icon::ChevronUp,
                        tr!(COMMON_PREVIOUS_DIFFERENCE),
                    )
                    .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Previous, w, cx))),
                )
                .child(
                    icon_button(
                        "index-next-change",
                        Icon::ChevronDown,
                        tr!(COMMON_NEXT_DIFFERENCE),
                    )
                    .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Next, w, cx))),
                )
                .child(
                    text_button("index-take-head", tr!(WORKFLOW_TAKE_HEAD), false)
                        .on_click(cx.listener(|v, _, w, cx| v.execute(Item::TakeHead, w, cx))),
                )
                .child(
                    text_button("index-take-working", tr!(WORKFLOW_TAKE_WORKING), false)
                        .on_click(cx.listener(|v, _, w, cx| v.execute(Item::TakeWorking, w, cx))),
                )
                .child(
                    text_button("index-undo", tr!(MENU_UNDO), false)
                        .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Undo, w, cx))),
                )
                .child(
                    text_button("index-redo", tr!(MENU_REDO), false)
                        .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Redo, w, cx))),
                )
                .child(
                    div()
                        .key_context("DiffSearch")
                        .flex_1()
                        .min_w_0()
                        .child(self.find.clone()),
                )
                .child(
                    search_nav::case_button(self.find_case).on_click(cx.listener(|v, _, w, cx| {
                        v.find_case = !v.find_case;
                        v.search(None, w, cx);
                    })),
                )
                .child(search_nav::controls(
                    "index-nav",
                    status,
                    |v, forward, w, cx| v.search(Some(forward), w, cx),
                    cx,
                )),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    self.pane(0, tr!(COMMIT_HEAD), cx)
                        .w(head.width)
                        .flex_shrink_0(),
                )
                .child(head.after(tr!(COMMIT_HEAD), cx))
                .child(self.pane(1, tr!(COMMIT_INDEX), cx).flex_1())
                .child(working.before(tr!(COMMIT_WORKING_TREE), cx))
                .child(
                    self.pane(2, tr!(COMMIT_WORKING_TREE), cx)
                        .w(working.width)
                        .flex_shrink_0(),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .p(px(8.))
                .flex_shrink_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.message.clone().unwrap_or_default()),
                )
                .when(dirty, |row| row.child(tr!(WORKFLOW_DIRTY)))
                .when(self.confirm_close, |row| {
                    row.child(
                        text_button("discard-index", tr!(WORKFLOW_DISCARD), false)
                            .on_click(cx.listener(|_, _, w, _| w.remove_window())),
                    )
                    .child(
                        text_button("cancel-index", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.confirm_close = false;
                                cx.notify();
                            }),
                        ),
                    )
                }),
        )
    }
}
