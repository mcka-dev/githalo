// Let the test harness and its Git subprocesses share the runner's console.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod ui;

use githalo::i18n::{self, AppPreferences};
use githalo::theme::{self, ThemePreference};
use githalo::tr;
use githalo::window_placement::WindowKind;
use gpui::{
    AppContext as _, QuitMode, TitlebarOptions, WindowAppearance, WindowOptions, point, px, size,
};

use ui::DesktopView;

fn main() {
    let prefs = AppPreferences::load(&AppPreferences::default_path());
    i18n::apply_preference(prefs.language);
    theme::apply_preference(prefs.theme);
    githalo::git_env::apply_settings(&githalo::git_env::GitBinarySettings::from_preferences(
        &prefs,
    ));
    githalo::code_style::apply_code_style(&prefs.code_style_snapshot());
    let startup_proxy = if prefs.repo_proxies.is_empty() {
        githalo::proxy::apply_settings(&githalo::proxy::ProxySettings::from_preferences(&prefs));
        None
    } else {
        Some(githalo::proxy::begin_settings_update())
    };

    let initial_appearance = match prefs.theme {
        ThemePreference::System => std::env::var("GITHALO_THEME")
            .ok()
            .and_then(|raw| theme::parse_theme_hint(&raw))
            .map(|mode| match mode {
                theme::ThemeMode::Dark => WindowAppearance::Dark,
                theme::ThemeMode::Light => WindowAppearance::Light,
            }),
        ThemePreference::Dark => Some(WindowAppearance::Dark),
        ThemePreference::Light => Some(WindowAppearance::Light),
    };

    let platform = gpui_platform::current_platform(false);
    let platform_fonts = platform.text_system();
    gpui::Application::with_platform(platform)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            cx.set_global(ui::SvgFonts {
                platform: platform_fonts,
                text: cx.text_system().clone(),
            });
            cx.set_window_appearance(initial_appearance);
            ui::bind_keys(cx);
            let (bounds, display_id) = ui::window_placement::restore(
                prefs.window_placements.get(&WindowKind::Main),
                size(px(1320.), px(810.)),
                cx,
            );
            let options = WindowOptions {
                window_bounds: Some(bounds),
                display_id,
                window_min_size: Some(size(px(740.), px(460.))),
                #[cfg(target_os = "linux")]
                app_id: Some(if cfg!(all(windows, feature = "windows-package")) {
                    "dev.mcka.githalo".into()
                } else {
                    "dev.githalo.app".into()
                }),
                titlebar: Some(TitlebarOptions {
                    title: Some("GitHalo".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: cfg!(target_os = "macos")
                        .then(|| point(px(12.), px(13.))),
                }),
                app_owns_titlebar_drag: cfg!(target_os = "macos"),
                ..Default::default()
            };

            let opened = cx.open_window(options, move |window, cx| {
                cx.new(|cx| DesktopView::new(window, prefs, startup_proxy, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(error) = opened.await {
                    let message = format!("{}: {error:#}", tr!(MAIN_FAILED_OPEN_GITHALO_WINDOW));
                    #[cfg(windows)]
                    githalo::platform::show_startup_error(&message);
                    eprintln!("{message}");
                    std::process::exit(1);
                }
                cx.update(|cx| cx.activate(true));
            })
            .detach();
        });
}
