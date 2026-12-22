use super::super::code_editor::CodeEditor;
use super::*;
use githalo::{
    project_files::{GutterDiffKind, GutterDiffMap},
    staging::{self, ChangeDiff, DraftBlock, IndexRevision},
};
use gpui::WeakEntity;

pub(super) struct Working {
    owner: WeakEntity<DesktopView>,
    diff: Arc<ChangeDiff>,
    pub(super) editor: Option<Entity<CodeEditor>>,
    pub(super) index: Option<Entity<CodeEditor>>,
    revision: Option<IndexRevision>,
    pub(super) blocks: Vec<DraftBlock>,
    pub(super) current_block: Option<usize>,
    compare_task: Option<gpui::Task<()>>,
    pub(super) comparing: bool,
    pub(super) active: usize,
    busy: bool,
    confirm: bool,
    error: Option<String>,
}

impl Working {
    pub(super) fn new(owner: WeakEntity<DesktopView>, diff: Arc<ChangeDiff>) -> Self {
        Self {
            owner,
            diff,
            editor: None,
            index: None,
            revision: None,
            blocks: Vec::new(),
            current_block: None,
            compare_task: None,
            comparing: false,
            active: 1,
            busy: false,
            confirm: false,
            error: None,
        }
    }
    pub(super) fn can_save(&self, cx: &App) -> bool {
        !self.busy && self.dirty(cx)
    }
    fn dirty(&self, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|e| e.read(cx).is_dirty())
            || self.index.as_ref().is_some_and(|e| e.read(cx).is_dirty())
    }

    pub(super) fn pane(&self, side: usize) -> Option<&Entity<CodeEditor>> {
        if side == 0 {
            self.index.as_ref()
        } else {
            self.editor.as_ref()
        }
    }

    pub(super) fn clear_comparison(&mut self) {
        self.compare_task = None;
        self.blocks.clear();
        self.current_block = None;
        self.comparing = false;
    }
}

impl Inspector {
    fn refresh_draft_blocks(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.edit else { return };
        let Some(left) = edit.index.clone() else {
            return;
        };
        let Some(right) = edit.editor.clone() else {
            return;
        };
        edit.clear_comparison();
        edit.comparing = true;
        let target = edit.diff.worktree.clone();
        edit.compare_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(130))
                .await;
            let (left, right) = cx.update(|cx| {
                (
                    left.read(cx).text().to_owned(),
                    right.read(cx).text().to_owned(),
                )
            });
            let result = cx
                .background_spawn(async move { staging::compare_drafts(&target, &left, &right) })
                .await;
            let _ = view.update(cx, |view, cx| {
                let Some(edit) = &mut view.edit else { return };
                edit.comparing = false;
                match result {
                    Ok(blocks) => {
                        edit.current_block = (!blocks.is_empty()).then_some(0);
                        edit.blocks = blocks;
                        for side in 0..2 {
                            if let Some(editor) = edit.pane(side) {
                                let gutter =
                                    draft_gutter(&edit.blocks, side, editor.read(cx).line_count());
                                editor.update(cx, |editor, cx| {
                                    editor.set_gutter_diff(Arc::new(gutter), cx)
                                });
                            }
                        }
                    }
                    Err(error) => edit.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn jump_draft_block(
        &mut self,
        forward: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(edit) = &mut self.edit else {
            return false;
        };
        if edit.index.is_none() {
            return false;
        }
        let count = edit.blocks.len();
        if count == 0 {
            return true;
        }
        let next = match (edit.current_block, forward) {
            (Some(i), true) => (i + 1) % count,
            (Some(i), false) => (i + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        edit.current_block = Some(next);
        for side in 0..2 {
            let line = edit.blocks[next].lines[side];
            if let Some(editor) = edit.pane(side) {
                editor.update(cx, |editor, cx| editor.goto_line(line, w, cx));
            }
        }
        cx.notify();
        true
    }

    pub(super) fn can_take_block(&self) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|edit| !edit.busy && !edit.comparing && edit.current_block.is_some())
    }

    pub(super) fn take_draft_block(
        &mut self,
        source: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_take_block() {
            return;
        }
        let Some(edit) = &mut self.edit else { return };
        let dest = 1 - source;
        let caret_line = edit
            .pane(edit.active)
            .map(|editor| editor.read(cx).cursor_line_col().0);
        let on_caret = caret_line.and_then(|line| {
            edit.blocks.iter().position(|block| {
                let start = block.lines[edit.active];
                (start..start + block.counts[edit.active].max(1)).contains(&line)
            })
        });
        let (Some(from), Some(to), Some(block)) = (
            edit.pane(source).cloned(),
            edit.pane(dest).cloned(),
            on_caret
                .or(edit.current_block)
                .and_then(|i| edit.blocks.get(i)),
        ) else {
            return;
        };
        let range = block.bytes[dest].clone();
        let Some(text) = from
            .read(cx)
            .text()
            .get(block.bytes[source].clone())
            .map(str::to_owned)
        else {
            return;
        };
        edit.clear_comparison();
        self.set_search_side(dest, cx);
        to.focus_handle(cx).focus(w, cx);
        to.update(cx, |editor, cx| {
            editor.replace_byte_range(range, &text, w, cx)
        });
    }

    pub(super) fn save_compare(&mut self, w: &Window, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.edit else { return };
        if let Some(side) = (0..2).find(|&side| {
            edit.pane(side)
                .is_some_and(|ed| ed.focus_handle(cx).contains_focused(w, cx))
        }) {
            edit.active = side;
        }
        if edit.active == 0 && edit.index.as_ref().is_some_and(|ed| ed.read(cx).is_dirty()) {
            self.save_compare_index(cx);
        } else if edit
            .editor
            .as_ref()
            .is_some_and(|ed| ed.read(cx).is_dirty())
        {
            self.save_working(cx);
        } else {
            self.save_compare_index(cx);
        }
    }

    pub(super) fn save_compare_index(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.as_mut().filter(|edit| !edit.busy) else {
            return;
        };
        let (Some(revision), Some(editor)) = (edit.revision.clone(), edit.index.as_ref()) else {
            return;
        };
        let editor = editor.read(cx);
        if !editor.is_dirty() {
            return;
        }
        let content = if editor.uses_crlf() {
            editor.text().replace('\n', "\r\n")
        } else {
            editor.text().to_owned()
        };
        let Ok(Some(receiver)) = edit.owner.update(cx, |owner, cx| {
            if owner.active_worktree() != Some(revision.target()) || !owner.daily_can_write() {
                return None;
            }
            let receiver = owner
                .workspace
                .save_index_document(revision, content.clone());
            cx.notify();
            Some(receiver)
        }) else {
            edit.error = Some(tr!(WORKFLOW_RETURN).into());
            cx.notify();
            return;
        };
        edit.busy = true;
        edit.confirm = false;
        edit.error = None;
        cx.spawn(async move |view, cx| {
            let result = receiver
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr!(WORKFLOW_SAVE_ERROR).into()));
            let _ = view.update(cx, |view, cx| {
                let Some(edit) = &mut view.edit else { return };
                edit.busy = false;
                match result {
                    Ok(revision) => {
                        edit.revision = Some(revision);
                        if let Some(editor) = &edit.index {
                            editor.update(cx, |editor, cx| {
                                editor.sync_saved_revision(
                                    &content,
                                    editor.base_revision() + 1,
                                    None,
                                    true,
                                    false,
                                    cx,
                                )
                            });
                        }
                    }
                    Err(error) => edit.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_draft_comparison(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let edit = self.edit.as_ref()?;
        let editors = [edit.index.as_ref()?, edit.editor.as_ref()?];
        let room = width - px(42.);
        let left = self.panes.column(
            "compare-editor",
            room,
            (room - SPLITTER_THICKNESS) * 0.5,
            px(160.),
            px(160.),
        );
        let can_take = self.can_take_block();
        let center = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .w(px(42.))
            .flex_shrink_0()
            .bg(rgb(theme().panel))
            .child(
                command_button("compare-take-left-center", "→", false, can_take)
                    .tooltip(tooltip(tr!(COMPARE_TAKE_LEFT).into()))
                    .when(can_take, |button| {
                        button
                            .on_click(cx.listener(|view, _, w, cx| view.take_draft_block(0, w, cx)))
                    }),
            )
            .child(
                command_button("compare-take-right-center", "←", false, can_take)
                    .tooltip(tooltip(tr!(COMPARE_TAKE_RIGHT).into()))
                    .when(can_take, |button| {
                        button
                            .on_click(cx.listener(|view, _, w, cx| view.take_draft_block(1, w, cx)))
                    }),
            );
        let pane = |side: usize, cx: &mut Context<Self>| {
            let editor = editors[side];
            let dirty = editor.read(cx).is_dirty();
            let enabled = dirty && !edit.busy;
            let label = if side == 0 {
                &self.labels.0
            } else {
                &self.labels.1
            };
            div()
                .flex()
                .flex_col()
                .when(side == 0, |p| p.w(left.width).flex_shrink_0())
                .when(side == 1, |p| p.flex_1())
                .min_w_0()
                .min_h_0()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |view, _, _, cx| view.set_search_side(side, cx)),
                )
                .on_action(cx.listener(move |view, _: &workflow::FilePopup, w, cx| {
                    if view.menu.is_none()
                        && let Some(editor) = view.edit.as_ref().and_then(|edit| edit.pane(side))
                        && editor.focus_handle(cx).is_focused(w)
                        && let Some(anchor) = editor.read(cx).caret_menu_anchor()
                    {
                        view.set_search_side(side, cx);
                        view.menu = Some(window_menu::Popup::for_compare_editor(anchor));
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, w, cx| {
                        view.set_search_side(side, cx);
                        if let Some(editor) = view.edit.as_ref().and_then(|edit| edit.pane(side)) {
                            editor.focus_handle(cx).focus(w, cx);
                        }
                        view.menu = Some(window_menu::Popup::for_compare_editor(event.position));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .flex_shrink_0()
                        .px(px(8.))
                        .py(px(4.))
                        .child(elide(label.clone()).flex_1())
                        .when(dirty, |header| header.child(tr!(WORKFLOW_DIRTY)))
                        .child(
                            command_button(
                                ("save-compare-pane", side),
                                tr!(COMMON_SAVE),
                                false,
                                enabled,
                            )
                            .when(enabled, |button| {
                                button.on_click(cx.listener(move |view, _, _, cx| {
                                    if side == 0 {
                                        view.save_compare_index(cx)
                                    } else {
                                        view.save_working(cx)
                                    }
                                }))
                            }),
                        ),
                )
                .child(editor.clone())
        };
        Some(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(pane(0, cx))
                .child(left.after(tr!(COMMIT_INDEX), cx))
                .child(center)
                .child(pane(1, cx)),
        )
    }

    pub(super) fn can_reload_working(&self, cx: &App) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|edit| !edit.busy && !edit.dirty(cx))
    }

    pub(super) fn reload_working(&mut self, cx: &mut Context<Self>) {
        if !self.can_reload_working(cx) {
            return;
        }
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        edit.busy = true;
        let diff = edit.diff.clone();
        let task = cx.background_spawn(async move { current_diff(&diff) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(edit) = &mut view.edit else { return };
                edit.busy = false;
                match result {
                    Ok(diff) if !edit.dirty(cx) => {
                        edit.editor = None;
                        edit.index = None;
                        edit.revision = None;
                        edit.clear_comparison();
                        edit.error = None;
                        edit.diff = diff.clone();
                        view.load_patch(
                            diff.file.path.clone(),
                            view.labels.clone(),
                            move || Ok(Source::Working(diff)),
                            cx,
                        );
                    }
                    Ok(_) => {}
                    Err(error) => edit.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(all(test, windows))]
    pub(in crate::ui) fn working_editor_ready(&self) -> bool {
        self.edit.as_ref().is_some_and(|e| e.editor.is_some())
    }

    #[cfg(all(test, windows))]
    pub(in crate::ui) fn test_compare_step(
        &mut self,
        phase: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match phase {
            0 => {
                self.edit_file(w, cx);
                true
            }
            1 if self.can_take_block() => {
                let edit = self.edit.as_ref().unwrap();
                let left = edit.index.as_ref().unwrap().clone();
                let original = left.read(cx).text().to_owned();
                let right = edit.editor.as_ref().unwrap().clone();
                let working = right.read(cx).text().to_owned();
                self.find.update(cx, |f, cx| f.set_text("WOR".into(), cx));
                self.search(None, w, cx);
                assert_eq!(right.read(cx).find_match_status(), (1, 1));
                assert_eq!(right.read(cx).selected_text(), "wor");
                self.set_search_side(0, cx);
                assert_eq!(right.read(cx).find_match_status(), (0, 0));
                assert_eq!(left.read(cx).find_match_status(), (0, 0));
                self.set_search_side(1, cx);
                assert_eq!(right.read(cx).find_match_status(), (1, 1));
                self.find.update(cx, TextField::reset);
                self.search(None, w, cx);
                self.take_draft_block(1, w, cx);
                assert_eq!(left.read(cx).text(), working);
                left.update(cx, |ed, cx| ed.replace_draft(&original, w, cx));
                true
            }
            2 if self.can_take_block() => {
                let editor = self.edit.as_ref().unwrap().editor.clone().unwrap();
                let expected = self
                    .edit
                    .as_ref()
                    .unwrap()
                    .index
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .text()
                    .to_owned();
                self.take_draft_block(0, w, cx);
                assert_eq!(editor.read(cx).text(), expected);
                editor.update(cx, |ed, cx| ed.replace_draft("updated\n", w, cx));
                if self.can_close(cx) {
                    return false;
                }
                w.dispatch_action(Box::new(SaveFile), cx);
                true
            }
            3 => !self.has_draft(cx) && self.patch.is_some(),
            _ => false,
        }
    }

    pub(in crate::ui) fn has_draft(&self, cx: &App) -> bool {
        self.edit.as_ref().is_some_and(|e| e.busy || e.dirty(cx))
    }

    pub(super) fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(edit) = self.edit.as_mut() else {
            return true;
        };
        if edit.busy {
            return false;
        }
        if !edit.dirty(cx) {
            return true;
        }
        edit.confirm = true;
        cx.notify();
        false
    }

    fn edit_file(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        if edit.busy || edit.editor.is_some() {
            return;
        }
        edit.busy = true;
        edit.error = None;
        let diff = edit.diff.clone();
        let task = cx.background_spawn(async move { diff.editable_compare() });
        cx.spawn_in(w, async move |weak, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                let _ = weak.update(cx, |v, cx| {
                    let edit = v.edit.as_mut().unwrap();
                    edit.busy = false;
                    match result {
                        Ok(document) => {
                            let path = edit.diff.file.path.clone();
                            let version = document.revision.working_version();
                            let left = cx.new(|cx| {
                                CodeEditor::new(path.clone(), document.index, 0, None, false, cx)
                            });
                            let right = cx.new(|cx| {
                                CodeEditor::new(path, document.working, 0, Some(version), false, cx)
                            });
                            for (side, editor) in [left.clone(), right.clone()].iter().enumerate() {
                                cx.subscribe_in(
                                    editor,
                                    w,
                                    move |view, _, event: &code_editor::EditorEvent, w, cx| {
                                        match event {
                                            code_editor::EditorEvent::Changed => {
                                                view.refresh_draft_blocks(cx);
                                                return;
                                            }
                                            code_editor::EditorEvent::OpenFind {
                                                initial_query,
                                                ..
                                            } => {
                                                if let Some(query) = initial_query {
                                                    view.find.update(cx, |field, cx| {
                                                        field.set_text(query.clone(), cx)
                                                    });
                                                }
                                            }
                                            code_editor::EditorEvent::OpenGotoLine => {
                                                view.find.update(cx, |field, cx| {
                                                    field.set_text(":".into(), cx)
                                                });
                                            }
                                            _ => return,
                                        }
                                        view.set_search_side(side, cx);
                                        view.find.focus_handle(cx).focus(w, cx);
                                    },
                                )
                                .detach();
                                cx.observe(editor, |_, _, cx| cx.notify()).detach();
                            }
                            right.focus_handle(cx).focus(w, cx);
                            edit.revision = Some(document.revision);
                            edit.index = Some(left);
                            edit.editor = Some(right);
                            edit.active = 1;
                            v.search(None, w, cx);
                            v.refresh_draft_blocks(cx);
                        }
                        Err(e) => edit.error = Some(e),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn save_working(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        if edit.busy {
            return;
        }
        let Some(save) = edit.editor.as_ref().and_then(|e| e.read(cx).pending_save()) else {
            return;
        };
        let diff = edit.diff.clone();
        let expected = save.expected;
        let content = save.content.clone();
        let Ok(Some(receiver)) = edit.owner.update(cx, |owner, cx| {
            if owner.active_worktree() != Some(&diff.worktree)
                || !owner.daily_can_write()
                || owner
                    .file_viewer_ui
                    .collect_dirty_save_for_path(&save.path, cx)
                    .is_some()
            {
                return None;
            }
            Some(owner.workspace.save_project_files(vec![save]))
        }) else {
            edit.error = Some(tr!(WORKFLOW_RETURN).into());
            cx.notify();
            return;
        };
        edit.busy = true;
        edit.confirm = false;
        edit.error = None;
        cx.spawn(async move |weak, cx| {
            let result = receiver
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr!(WORKFLOW_SAVE_ERROR).into()));
            let (result, content) = cx
                .background_spawn(async move {
                    (result.and_then(|_| expected.after_edit(&content)), content)
                })
                .await;
            let _ = weak.update(cx, |v, cx| {
                let edit = v.edit.as_mut().unwrap();
                edit.busy = false;
                match result {
                    Ok(version) => {
                        if let Some(revision) = &mut edit.revision {
                            revision.adopt_working_version(version);
                        }
                        edit.editor.as_ref().unwrap().update(cx, |e, cx| {
                            e.sync_saved_revision(
                                &content,
                                e.base_revision() + 1,
                                Some(version),
                                true,
                                false,
                                cx,
                            )
                        });
                        v.load_patch(
                            diff.file.path.clone(),
                            v.labels.clone(),
                            move || current_diff(&diff).map(Source::Working),
                            cx,
                        );
                    }
                    Err(e) => edit.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn edit_controls(&self, cx: &mut Context<Self>) -> Option<Div> {
        let edit = self.edit.as_ref()?;
        let dirty = edit.dirty(cx);
        let mut row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .pb(px(6.));
        if edit.editor.is_some() {
            row = row.when(dirty, |r| r.child(tr!(WORKFLOW_DIRTY)));
            if edit.confirm && !edit.busy {
                row = row
                    .child(
                        text_button("discard-working", tr!(WORKFLOW_DISCARD), false)
                            .on_click(cx.listener(|_, _, w, _| w.remove_window())),
                    )
                    .child(
                        text_button("cancel-working", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.edit.as_mut().unwrap().confirm = false;
                                cx.notify();
                            }),
                        ),
                    );
            }
        } else {
            row = row.child(
                command_button("edit-working", tr!(WORKFLOW_EDIT), false, !edit.busy)
                    .on_click(cx.listener(|v, _, w, cx| v.edit_file(w, cx))),
            );
        }
        Some(row.when_some(edit.error.clone(), |r, e| r.child(elide(e))))
    }
}

fn draft_gutter(blocks: &[DraftBlock], side: usize, line_count: usize) -> GutterDiffMap {
    let mut map = GutterDiffMap::default();
    for block in blocks {
        let count = block.counts[side];
        let start = block.lines[side]
            .saturating_sub(1)
            .min(line_count.saturating_sub(1));
        let kind = match (count, block.counts[1 - side]) {
            (0, _) => GutterDiffKind::DeletedAbove,
            (_, 0) => GutterDiffKind::Added,
            _ => GutterDiffKind::Modified,
        };
        // Keep gutter rendering bounded even when a whole large document changed.
        for line in start..(start + count.clamp(1, 512)).min(line_count) {
            map.line_kinds.insert(line, kind);
        }
    }
    map
}

fn current_diff(diff: &ChangeDiff) -> Result<Arc<ChangeDiff>, String> {
    let snapshot = staging::changes(&diff.worktree)?;
    let file = snapshot
        .unstaged
        .iter()
        .find(|f| f.path == diff.file.path)
        .ok_or_else(|| tr!(COMMIT_NO_CHANGES_PREVIEW).to_owned())?;
    let options = git_history::DiffQueryOptions {
        full_context: diff.full_context,
        ignore_whitespace: diff.ignore_whitespace,
    };
    staging::diff_with_options(&snapshot, DiffSide::Unstaged, file, options).map(Arc::new)
}
