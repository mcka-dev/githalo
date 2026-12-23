use super::*;
use githalo::i18n::{AutoFetchInterval, AutoFetchScope};
use gpui::AnimationExt;
use std::time::Duration;

fn last_check(at: Option<std::time::SystemTime>) -> String {
    match at {
        Some(at) => tr_format!(MonitorLast, time = format_fetch_time(at)),
        None => tr!(MONITOR_NEVER).to_owned(),
    }
}

pub(super) fn repo_hint(status: githalo::workspace::MonitorStatus) -> String {
    let last = last_check(status.last_success);
    let note = if status.checking {
        tr!(MONITOR_CHECKING)
    } else if status.failed {
        tr!(MONITOR_FAILED)
    } else if status.stale {
        tr!(MONITOR_STALE)
    } else {
        return last;
    };
    format!("{note}\n{last}")
}

impl DesktopView {
    pub(super) fn monitor_button(
        &self,
        group: &GroupView,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let id = group.id;
        let key = group_order_key(id) as usize;
        let marked = self.workspace.group_monitored(group);
        let enabled = marked && self.auto_fetch_interval != AutoFetchInterval::Off;
        let mut eligible = 0;
        let mut failed = 0;
        let mut checking = false;
        let mut last = None;
        let mut due: Option<Duration> = None;
        for row in group
            .members
            .iter()
            .filter_map(|&id| self.workspace.repo(id))
        {
            let status = self.workspace.monitor_status(row);
            if status.eligible {
                eligible += 1;
                failed += usize::from(status.failed);
                checking |= status.checking;
                last = last.max(status.last_success);
                due = due.into_iter().chain(status.due_in).min();
            }
        }
        let label = if marked {
            tr!(MONITOR_DISABLE)
        } else {
            tr!(MONITOR_ENABLE)
        };
        let mut lines = vec![label.to_owned()];
        if self.auto_fetch_scope != AutoFetchScope::MonitoredGroups {
            lines.push(tr!(MONITOR_SWITCH).into());
        }
        lines.push(tr_format!(
            MonitorCounts,
            count = group.members.len(),
            eligible,
            failed
        ));
        if eligible > 0 {
            lines.push(last_check(last));
        }
        let paused = !self.window_active && !self.auto_fetch_inactive;
        if self.auto_fetch_interval == AutoFetchInterval::Off {
            lines.push(tr!(MONITOR_OFF).into());
        } else if enabled {
            lines.push(if paused {
                tr!(MONITOR_PAUSED).into()
            } else if self.workspace.auto_fetch_offline() {
                tr!(MONITOR_OFFLINE).into()
            } else if checking {
                tr!(MONITOR_CHECKING).into()
            } else if let Some(wait) = due {
                if wait.as_secs() < 60 {
                    tr!(MONITOR_DUE).into()
                } else {
                    tr_format!(MonitorNext, minutes = wait.as_secs().div_ceil(60))
                }
            } else {
                tr!(MONITOR_NO_UPSTREAM).into()
            });
        }
        let tint = if !enabled {
            theme().subtle
        } else if failed > 0 || self.workspace.auto_fetch_offline() {
            theme().warning
        } else {
            theme().brand_text
        };
        let tip = lines.join("\n");
        let button = div()
            .id(("monitor-group", key))
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(marked)
            .aria_description(tip.clone())
            .tab_index(0)
            .tooltip(tooltip(tip))
            .size(rems(1.5))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .when(marked, |b| b.bg(rgb(theme().brand_bg)))
            .selectable_button_feedback(marked)
            .focus_visible(|s| s.border_1().border_color(rgb(theme().link)))
            .child(icon(Icon::Radar, tint))
            .on_click(window.listener_for(entity, move |v, _, _, cx| {
                cx.stop_propagation();
                v.toggle_group_monitor(id, cx);
            }));
        #[cfg(all(test, windows))]
        let button = super::super::repo_tabs::native_test::track(button);
        if enabled
            && checking
            && self.window_active
            && !self.repo_tabs.reduce_motion
            && !self.repo_tabs.system_reduce_motion
        {
            button
                .with_animation(
                    ("monitor-pulse", key),
                    gpui::Animation::new(Duration::from_millis(1200)).repeat(),
                    |el, t| el.opacity(0.6 + 0.8 * (t - 0.5).abs()),
                )
                .into_any_element()
        } else {
            button.into_any_element()
        }
    }
}
