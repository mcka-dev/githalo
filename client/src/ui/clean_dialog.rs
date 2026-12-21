use std::{rc::Rc, sync::Arc};

use crate::ui::list_keys::ScrollKeys;
use githalo::{
    clean::{self, CleanOptions, CleanPreview},
    tr,
    workspace::DailyAction,
    worktree::WorktreeTarget,
};
use gpui::{Context, Div, Pixels, Role, Toggled, Window, div, prelude::*, px, rgb};

use super::{
    DesktopView,
    components::*,
    daily::check_indicator,
    overlay::{Dialog, Overlay, dialog_heading},
};

pub(super) struct CleanDialog {
    target: WorktreeTarget,
    options: CleanOptions,
    pending: Option<Rc<()>>,
    result: Option<Result<Arc<CleanPreview>, String>>,
}

impl DesktopView {
    #[cfg(all(test, windows))]
    pub(in crate::ui) fn test_clean_has_preview(&self) -> bool {
        matches!(&self.overlay, Some(Overlay::Dialog(Dialog::Clean(form)))
            if form.result.as_ref().is_some_and(|result| result.as_ref().is_ok_and(|preview| !preview.is_empty())))
    }

    pub(super) fn open_clean_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .active_worktree()
            .filter(|_| self.repo_operation_idle())
            .cloned()
        else {
            return;
        };
        self.open_confirmation(
            Dialog::Clean(CleanDialog {
                target,
                options: CleanOptions::default(),
                pending: None,
                result: None,
            }),
            w,
            cx,
        );
    }

    fn clean_form_mut(&mut self) -> Option<&mut CleanDialog> {
        match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::Clean(form))) => Some(form),
            _ => None,
        }
    }

    pub(super) fn preview_clean(&mut self, cx: &mut Context<Self>) {
        if !self.repo_operation_idle() {
            return;
        }
        let Some(form) = self.clean_form_mut() else {
            return;
        };
        let request = Rc::new(());
        form.pending = Some(request.clone());
        form.result = None;
        let target = form.target.clone();
        let options = form.options;
        let task =
            cx.background_spawn(async move { clean::preview(target, options).map(Arc::new) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(form) = view.clean_form_mut().filter(|form| {
                    form.pending
                        .as_ref()
                        .is_some_and(|current| Rc::ptr_eq(current, &request))
                }) else {
                    return;
                };
                form.pending = None;
                form.result = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn confirm_clean(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Clean(form))) = &self.overlay else {
            return;
        };
        if !self.repo_operation_idle() || self.active_worktree() != Some(&form.target) {
            return;
        }
        let Some(Ok(preview)) = form
            .result
            .as_ref()
            .filter(|result| result.as_ref().is_ok_and(|preview| !preview.is_empty()))
        else {
            return;
        };
        let preview = preview.clone();
        self.close_overlay(w, cx);
        self.dispatch_daily(DailyAction::CleanWorkingTree(preview), cx);
    }

    pub(super) fn render_clean_dialog(
        &self,
        form: &CleanDialog,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let option = |id, label, checked, is_ignored, cx: &mut Context<Self>| {
            div()
                .id(id)
                .role(Role::CheckBox)
                .selectable_button_feedback(checked)
                .tab_index(0)
                .aria_toggled(if checked {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .min_h(px(26.))
                .child(check_indicator(checked))
                .child(label)
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(form) = view.clean_form_mut() {
                        if is_ignored {
                            form.options.ignored_only = !form.options.ignored_only;
                        } else {
                            form.options.directories = !form.options.directories;
                        }
                        form.pending = None;
                        form.result = None;
                        cx.notify();
                    }
                }))
        };
        let available = self.active_worktree() == Some(&form.target) && self.repo_operation_idle();
        let can_preview = available && form.pending.is_none();
        let preview = form.result.as_ref().and_then(|result| result.as_ref().ok());
        let can_clean = available && preview.is_some_and(|result| !result.is_empty());
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(dialog_heading(tr!(CLEAN_DIALOG)))
            .child(elide(
                githalo::platform::display_path(&form.target.root)
                    .to_string_lossy()
                    .into_owned(),
            ))
            .child(option(
                "clean-option-ignored",
                tr!(CLEAN_IGNORED_ONLY),
                form.options.ignored_only,
                true,
                cx,
            ))
            .child(option(
                "clean-option-directories",
                tr!(CLEAN_DIRECTORIES),
                form.options.directories,
                false,
                cx,
            ))
            .when(form.pending.is_some(), |panel| {
                panel.child(tr!(CLEAN_PREVIEW_PROGRESS))
            })
            .when_some(
                form.result
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
                    .cloned(),
                |panel, error| panel.child(div().text_color(rgb(theme().warning)).child(error)),
            )
            .when_some(preview, |panel, preview| {
                if preview.is_empty() {
                    panel.child(tr!(CLEAN_EMPTY))
                } else {
                    panel
                        .child(
                            div()
                                .text_color(rgb(theme().warning))
                                .child(tr!(CLEAN_REVIEW)),
                        )
                        .child(
                            div()
                                .id("clean-preview-paths")
                                .max_h((height * 0.38).max(px(64.)))
                                .overflow_y_scroll()
                                .p(px(8.))
                                .bg(rgb(theme().panel))
                                .child(preview.changed_paths().into_owned())
                                .keyboard_scroll(),
                        )
                }
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        command_button(
                            "clean-preview",
                            tr!(CLEAN_PREVIEW),
                            !can_clean,
                            can_preview,
                        )
                        .when(can_preview, |button| {
                            button.on_click(cx.listener(|view, _, _, cx| view.preview_clean(cx)))
                        }),
                    )
                    .child(
                        command_button("clean-confirm", tr!(CLEAN_CONFIRM), can_clean, can_clean)
                            .when(can_clean, |button| {
                                button.on_click(
                                    cx.listener(|view, _, w, cx| view.confirm_clean(w, cx)),
                                )
                            }),
                    )
                    .child(
                        text_button("clean-cancel", tr!(COMMON_CANCEL), false)
                            .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                    ),
            )
    }
}
