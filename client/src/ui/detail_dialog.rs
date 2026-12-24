use super::code_editor::CodeEditor;
use super::*;
use githalo::git::diagnostics::Diagnostic;

pub(super) enum DetailDismissal {
    None,
    Diagnostics(Vec<Rc<Diagnostic>>),
    StatusMessage,
}

pub(super) struct DetailDialog {
    pub(super) title: String,
    text: gpui::SharedString,
    pub(super) editor: Entity<CodeEditor>,
    height: Pixels,
    dismissal: DetailDismissal,
}

impl DesktopView {
    pub(super) fn open_detail_dialog(
        &mut self,
        title: String,
        detail: DetailText,
        dismissal: DetailDismissal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let height = px(16.
            + detail.text.lines().take(24).count() as f32 * githalo::code_style::row_height_px());
        let editor = cx.new(|cx| {
            CodeEditor::for_details(
                detail.text.to_string(),
                detail.color,
                &detail.highlights,
                cx,
            )
        });
        let focus = editor.focus_handle(cx);
        self.open_confirmation(
            Dialog::ErrorDetail(DetailDialog {
                title,
                text: detail.text,
                editor,
                height,
                dismissal,
            }),
            window,
            cx,
        );
        focus.focus(window, cx);
    }

    fn close_detail_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ErrorDetail(dialog))) = self.overlay.as_ref() else {
            return;
        };
        match &dialog.dismissal {
            DetailDismissal::None => {}
            DetailDismissal::Diagnostics(shown) => {
                self.git_diagnostics
                    .retain(|entry| !shown.iter().any(|message| Rc::ptr_eq(entry, message)));
            }
            DetailDismissal::StatusMessage => {
                for message in [
                    &mut self.notice,
                    &mut self.workspace.daily.error,
                    &mut self.workspace.daily.notice,
                    &mut self.workspace.message,
                ] {
                    if message.as_deref() == Some(dialog.text.as_str()) {
                        *message = None;
                    }
                }
            }
        }
        self.close_overlay(window, cx);
    }

    pub(super) fn error_detail_dialog(
        &self,
        dialog: &DetailDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let copy_text = dialog.text.clone();
        let close = text_button("error-detail-close", tr!(COMMON_CLOSE), true);
        #[cfg(all(test, windows))]
        let close = repo_tabs::native_test::track(close);
        let body = div().id("error-detail-body");
        #[cfg(all(test, windows))]
        let body = repo_tabs::native_test::track(body);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(dialog.title.clone()))
            .child(
                body.h(dialog
                    .height
                    .clamp(px(84.), (viewport_height * 0.5).clamp(px(140.), px(360.))))
                    .min_h_0()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .overflow_hidden()
                    .child(dialog.editor.clone()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("error-detail-copy", tr!(WINDOW_COPY_DETAILS), false).on_click(
                            cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_text.to_string(),
                                ));
                                view.notice = Some(tr!(WINDOW_COPIED_CLIPBOARD).to_owned());
                                cx.notify();
                            }),
                        ),
                    )
                    .child(close.on_click(
                        cx.listener(|view, _, window, cx| view.close_detail_dialog(window, cx)),
                    )),
            )
    }
}
