//! Window-level library, repository selector, and per-worktree controls.
use super::*;
use sidebar::SidebarBadgeCounts;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Placement {
    Below,
    Beside,
    Hidden,
}

impl DesktopView {
    fn placement(&self) -> Placement {
        if self.show_branches_drawer && !self.show_branches_panel && self.board_visible() {
            Placement::Below
        } else if self.show_branches_panel || self.branch_column_visible() {
            Placement::Beside
        } else {
            Placement::Hidden
        }
    }
    pub(super) fn board_visible(&self) -> bool {
        if self.repo_tabs.narrow {
            self.repo_tabs.drawer
        } else {
            self.sidebar_visible
        }
    }
    // The Working Tree row uses the Commit data model inside the Log Graph tab.
    pub(super) fn repo_view_panel(&self) -> Panel {
        if self.log_worktree_selected() {
            Panel::Repositories
        } else {
            self.workspace.panel
        }
    }

    pub(super) fn branch_column_visible(&self) -> bool {
        (self.show_branches_panel || self.show_branches_drawer && !self.board_visible())
            && self.repo_view_panel() == Panel::Repositories
    }
    pub(super) fn branches_drawer_visible(&self) -> bool {
        self.placement() == Placement::Below && self.workspace.selected.is_some()
    }

    pub(super) fn set_branches_drawer(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.set_placement(
            if visible {
                Placement::Below
            } else {
                Placement::Hidden
            },
            cx,
        );
    }

    fn set_placement(&mut self, placement: Placement, cx: &mut Context<Self>) {
        if placement != Placement::Hidden {
            self.repo_tabs.prefer_column = placement == Placement::Beside;
            self.repo_tabs.drawer = placement == Placement::Below && self.repo_tabs.narrow;
        }
        self.show_branches_drawer = placement == Placement::Below;
        self.show_branches_panel = placement == Placement::Beside;
        if placement == Placement::Below {
            self.sidebar_visible = true;
        }
        self.ensure_branches_loaded_if_visible(cx);
        self.save_preferences();
        self.refresh_app_menus(cx);
        cx.notify();
    }
    pub(super) fn swap_branch_position(&mut self, cx: &mut Context<Self>) {
        let placement = match self.placement() {
            Placement::Below => Placement::Beside,
            Placement::Beside => Placement::Below,
            Placement::Hidden if self.repo_tabs.prefer_column => Placement::Beside,
            Placement::Hidden => Placement::Below,
        };
        self.set_placement(placement, cx);
    }
    pub(super) fn toggle_library(&mut self, cx: &mut Context<Self>) {
        if self.repo_tabs.narrow {
            self.repo_tabs.drawer = !self.repo_tabs.drawer;
        } else {
            self.sidebar_visible = !self.sidebar_visible;
            self.save_preferences();
        }
        self.refresh_app_menus(cx);
        cx.notify();
    }
    pub(super) fn show_repo_view(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.repo_tabs.drawer = false;
        self.commit_diff_expanded = false;
        self.custom_tabs.active_id = None;
        if panel != Panel::ProjectFiles && self.workspace.active_project_file.is_some() {
            self.workspace.dispatch(Action::ActivateProjectFile(None));
        }
        if panel == Panel::Stash {
            self.open_stash_panel(None, cx);
        } else {
            self.dispatch(Action::ShowPanel(panel), cx);
        }
        self.refresh_app_menus(cx);
    }
    // Includes the splitter so the graph and file viewer get the same remaining width.
    pub(super) fn task_width(&self, available: Pixels) -> Pixels {
        if self.repo_view_panel() == Panel::Repositories {
            return px(0.);
        }
        let scale = self.ui_scale as f32 / 100.;
        let default = (available * 0.265)
            .clamp(px(224. * scale), px(312. * scale))
            .min(available * 0.44);
        if self.repo_view_panel() == Panel::ProjectFiles {
            let width = self.files_sidebar_width.unwrap_or(default);
            (self.clamp_files_sidebar_width(width, available) + SPLITTER_THICKNESS).min(available)
        } else {
            default
        }
    }

    pub(super) fn clamp_files_sidebar_width(&self, width: Pixels, project: Pixels) -> Pixels {
        let scale = self.ui_scale as f32 / 100.;
        let space = (project - SPLITTER_THICKNESS).max(px(0.));
        let min = px(180. * scale).min(space * 0.44);
        let max = (space - px(320. * scale)).min(space * 0.60).max(min);
        width.clamp(min, max)
    }

    fn files_sidebar_splitter(&self, width: Pixels, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        vertical_splitter("files-sidebar-splitter", tr!(NAV_FILES)).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                if event.click_count >= 2 {
                    view.files_sidebar_drag = None;
                    if view.files_sidebar_width.take().is_some() {
                        view.save_preferences();
                        cx.notify();
                    }
                } else {
                    view.files_sidebar_drag = Some((event.position.x, width));
                }
                cx.stop_propagation();
            }),
        )
    }

    pub(super) fn navigation(
        &mut self,
        viewport: Pixels,
        height: Pixels,
        counts: SidebarBadgeCounts,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.ui_scale as f32 / 100.;
        let narrow = viewport < px(1080. * scale);
        if narrow != self.repo_tabs.narrow {
            self.repo_tabs.drawer = false;
            self.repo_tabs.narrow = narrow;
            self.refresh_app_menus(cx);
        }
        let side = if narrow {
            px(340. * scale).min(viewport * 0.75)
        } else {
            self.sidebar_width_for(viewport)
        };
        let project = self.main_content_width(viewport);
        let task = self.task_width(project);
        let available = project - task;
        let h = height - px(82. * scale);
        let picked = self.workspace.selected.is_some();
        let mut center = div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .overflow_hidden()
            .child(self.repo_tab_strip(project, cx));
        if picked {
            center = center.child(self.local_bar(project, counts, cx));
            if self.can_restore_location() {
                center = center.child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(9.))
                        .gap(px(8.))
                        .h(rems(2.))
                        .flex_shrink_0()
                        .bg(rgb(theme().brand_bg))
                        .text_color(rgb(theme().muted))
                        .child(icon(Icon::Target, theme().brand))
                        .child(elide(tr_format!(
                            CrossLocated,
                            commit = self
                                .workspace
                                .selected_commit
                                .as_deref()
                                .unwrap_or_default()
                                .chars()
                                .take(8)
                                .collect::<String>()
                        )))
                        .child(div().flex_1())
                        .child(
                            text_button("back-to-cross", tr!(CROSS_BACK), false)
                                .on_click(cx.listener(|v, _, w, cx| v.reopen_cross(w, cx))),
                        )
                        .child(
                            text_button("back-to-repo", tr!(CROSS_RESTORE), false)
                                .on_click(cx.listener(|v, _, w, cx| v.restore_location(w, cx))),
                        ),
                );
            }
            let wide_working = self.working_patch_open()
                && self.repo_view_panel() == Panel::Commit
                && project >= px(860. * scale)
                && height >= px(640. * scale);
            center = center.child(if wide_working {
                self.working_layout(project, height, cx)
            } else {
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .when(task > px(0.), |row| {
                        if self.repo_view_panel() == Panel::ProjectFiles {
                            let width = (task - SPLITTER_THICKNESS).max(px(0.));
                            row.child(self.task_sidebar(width, cx))
                                .child(self.files_sidebar_splitter(width, cx))
                        } else {
                            row.child(self.task_sidebar(task, cx))
                        }
                    })
                    .child(self.history(available, h, cx))
            });
        } else {
            center = center.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .child(tr!(NAV_EMPTY))
                    .child(text_button("tab-open-empty", tr!(NAV_OPEN), true).on_click(
                        cx.listener(|v, _, w, cx| {
                            v.open_toolbar_picker(PickerKind::Repositories, w, cx)
                        }),
                    )),
            );
        }
        let mut body = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .border_t_1()
            .border_color(rgb(theme().border));
        if self.sidebar_visible && !narrow {
            body = body
                .child(self.repository_board(side, height, cx))
                .child(self.sash(side, cx));
        }
        body = body.child(center);
        if narrow && self.repo_tabs.drawer {
            let top = if !picked { px(0.) } else { px(82. * scale) };
            body = body
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .top(top)
                        .id("dismiss-library")
                        .occlude()
                        .bg(gpui::rgba(theme().backdrop_rgba))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, _, _, cx| {
                                v.toggle_library(cx);
                                cx.stop_propagation();
                            }),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(top)
                        .bottom_0()
                        .left_0()
                        .w(side)
                        .flex()
                        .occlude()
                        .border_r_1()
                        .border_color(rgb(theme().border))
                        .child(self.repository_board(side, height - top, cx)),
                );
        }
        body
    }
}
