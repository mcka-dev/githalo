//! Appearance preferences and live system accent updates.
mod palette;
#[cfg(test)]
pub(super) use palette::contrast;
pub(super) use palette::theme;
#[cfg(all(test, windows))]
mod native_test;

use super::{DesktopView, TextField, text_field};
use githalo::{
    i18n::{AppPreferences, msg},
    theme::{AccentPreference, parse_rgb},
};
use gpui::{AppContext, Context, Entity};

pub(super) struct Accent {
    pub mode: AccentPreference,
    pub custom: u32,
    pub input: Entity<TextField>,
    pub system: Option<u32>,
    #[cfg(windows)]
    watcher: Option<gpui::Task<()>>,
}

impl Accent {
    pub fn new(prefs: &AppPreferences, cx: &mut Context<DesktopView>) -> Self {
        let custom = prefs.custom_accent;
        let input = cx
            .new(|cx| TextField::new(msg::EDITOR_FILTER_HEX, format!("#{custom:06X}"), false, cx));
        cx.subscribe(&input, |view, field, _: &text_field::Changed, cx| {
            if view.accent.mode == AccentPreference::Custom
                && let Some(color) = parse_rgb(field.read(cx).text())
                && view.accent.custom != color
            {
                view.accent.custom = color;
                palette::install(Some(color));
                view.save_preferences();
                cx.refresh_windows();
            }
            cx.notify();
        })
        .detach();
        let mut accent = Self {
            mode: prefs.accent,
            custom,
            input,
            system: None,
            #[cfg(windows)]
            watcher: None,
        };
        accent.apply(cx);
        accent
    }

    fn apply(&mut self, _cx: &mut Context<DesktopView>) {
        #[cfg(windows)]
        {
            self.watcher = None;
            if self.mode == AccentPreference::System {
                (self.system, self.watcher) = windows_accent::watch(_cx);
            }
        }
        palette::install(match self.mode {
            AccentPreference::System => self.system,
            AccentPreference::GitHalo => None,
            AccentPreference::Custom => Some(self.custom),
        });
    }

    pub fn reset_input(&self, cx: &mut Context<DesktopView>) {
        self.input.update(cx, |field, cx| {
            field.restore_text(format!("#{:06X}", self.custom), cx)
        });
    }
}

impl DesktopView {
    pub(super) fn set_accent(&mut self, mode: AccentPreference, cx: &mut Context<Self>) {
        if self.accent.mode == mode {
            return;
        }
        self.accent.mode = mode;
        if mode == AccentPreference::Custom {
            self.accent.reset_input(cx);
        }
        self.accent.apply(cx);
        self.save_preferences();
        cx.refresh_windows();
        cx.notify();
    }
}

#[cfg(windows)]
mod windows_accent {
    use super::{AccentPreference, DesktopView, palette};
    use gpui::{Context, Task};
    use windows::{
        Foundation::TypedEventHandler,
        UI::ViewManagement::{UIColorType, UISettings},
        core::IInspectable,
    };

    struct Subscription(UISettings, i64);

    impl Drop for Subscription {
        fn drop(&mut self) {
            let _ = self.0.RemoveColorValuesChanged(self.1);
        }
    }

    fn read(settings: &UISettings) -> Option<u32> {
        let c = settings.GetColorValue(UIColorType::Accent).ok()?;
        Some(u32::from_be_bytes([0, c.R, c.G, c.B]))
    }

    pub(super) fn watch(cx: &mut Context<DesktopView>) -> (Option<u32>, Option<Task<()>>) {
        let Ok(settings) = UISettings::new() else {
            return (None, None);
        };
        let (tx, rx) = async_channel::bounded(1);
        // WinRT may notify on another thread. Coalesce events and read on the UI thread.
        let callback = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
            let _ = tx.try_send(());
            Ok(())
        });
        let Ok(token) = settings.ColorValuesChanged(&callback) else {
            return (read(&settings), None);
        };
        let initial = read(&settings);
        let subscription = Subscription(settings, token);
        let task = cx.spawn(async move |view, cx| {
            while rx.recv().await.is_ok() {
                let current = read(&subscription.0);
                if view
                    .update(cx, |view, cx| {
                        if view.accent.mode == AccentPreference::System
                            && view.accent.system != current
                        {
                            view.accent.system = current;
                            palette::install(current);
                            cx.refresh_windows();
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        (initial, Some(task))
    }
}
