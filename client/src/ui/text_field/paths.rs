use super::*;
use crate::ui::{
    components::{ButtonFeedback, Scrollable, elide, tooltip},
    overlay::{cursor_menu, menu_panel},
};
use gpui::{AnyElement, ScrollStrategy, UniformListScrollHandle, deferred, uniform_list};
use std::{collections::BTreeSet, path::Path};

struct Candidates {
    items: Vec<(String, String)>,
    matches: Vec<usize>,
    selected: usize,
}

impl Candidates {
    fn new<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Self {
        let mut names = BTreeSet::new();
        let mut relative = BTreeSet::new();
        for path in paths {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(full) = path.to_str().filter(|s| !s.contains(['\n', '\r'])) else {
                continue;
            };
            names.insert(name);
            if name != full {
                relative.insert(full);
            }
        }
        let items = names
            .into_iter()
            .chain(relative)
            .map(|s| {
                let value = if cfg!(windows) {
                    s.replace('\\', "/")
                } else {
                    s.to_owned()
                };
                let key = value.to_lowercase();
                (value, key)
            })
            .collect();
        Self {
            items,
            matches: Vec::new(),
            selected: 0,
        }
    }

    fn filter(&mut self, prefix: &str) {
        let prefix = prefix.to_lowercase().replace('\\', "/");
        self.matches.clear();
        self.matches
            .extend(self.items.iter().enumerate().filter_map(|(i, (_, key))| {
                (key.starts_with(&prefix)
                    || key
                        .rsplit_once('/')
                        .is_some_and(|(_, name)| name.starts_with(&prefix)))
                .then_some(i)
            }));
        self.selected = 0;
    }

    fn value(&self, index: usize) -> Option<&str> {
        Some(&self.items[*self.matches.get(index)?].0)
    }
}

pub(super) struct Suggestions {
    candidates: Candidates,
    range: Range<usize>,
    position: Point<Pixels>,
    scroll: UniformListScrollHandle,
    _blur: gpui::Subscription,
}

fn completion_range(text: &str, selection: Range<usize>) -> Range<usize> {
    if !selection.is_empty() {
        return selection;
    }
    let prefix = text[..selection.start]
        .rsplit(|c: char| c.is_whitespace() || ":,;()[]{}<>\"'=|".contains(c) || c == '`')
        .next()
        .unwrap_or_default();
    selection.start - prefix.len()..selection.start
}

impl TextField {
    pub(in crate::ui) fn complete_paths(
        &mut self,
        paths: Vec<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(position) = self.edit_menu_anchor() else {
            return;
        };
        let selection = self.selection();
        let range = completion_range(&self.text, selection.clone());
        let mut candidates = Candidates::new(paths);
        candidates.filter(if selection.is_empty() {
            &self.text[range.clone()]
        } else {
            ""
        });
        self.edit_menu = None;
        self.paths = Some(Box::new(Suggestions {
            candidates,
            range,
            position,
            scroll: UniformListScrollHandle::new(),
            _blur: cx.on_blur(&self.focus, window, |field, _, cx| field.dismiss_paths(cx)),
        }));
        cx.notify();
    }

    pub(super) fn dismiss_paths(&mut self, cx: &mut Context<Self>) {
        if self.paths.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn filter_paths(&mut self, target: Range<usize>, insert: &str) {
        let Some(paths) = self.paths.as_mut() else {
            return;
        };
        if target.start < paths.range.start
            || target.end != paths.range.end
            || insert.contains('\n')
        {
            self.paths = None;
            return;
        }
        paths.range.end = self.caret;
        paths.candidates.filter(&self.text[paths.range.clone()]);
        if !paths.candidates.matches.is_empty() {
            paths.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }

    pub(super) fn step_or_move(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.as_mut() else {
            return self.move_vertical(down, false, window, cx);
        };
        let list = &mut paths.candidates;
        let count = list.matches.len();
        if count > 0 {
            list.selected = (list.selected + if down { 1 } else { count - 1 }) % count;
            paths
                .scroll
                .scroll_to_item(list.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    pub(super) fn accept_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.take() else {
            return;
        };
        if let Some(value) = paths.candidates.value(paths.candidates.selected) {
            self.last_edit_at = None;
            self.replace_text_in_range(Some(self.as_utf16(paths.range)), value, window, cx);
            self.last_edit_at = None;
        }
        cx.notify();
    }

    pub(super) fn path_popup(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let paths = self.paths.as_ref()?;
        let count = paths.candidates.matches.len();
        let width = px(420.).min(window.viewport_size().width - px(16.));
        let panel = menu_panel("commit-path-menu", width, px(244.))
            .cursor(CursorStyle::Arrow)
            .on_mouse_down_out(cx.listener(|field, _, _, cx| field.dismiss_paths(cx)))
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation();
            })
            .when(count == 0, |p| {
                p.child(
                    div()
                        .p(px(6.))
                        .text_color(rgb(theme().muted))
                        .child(tr!(WORKFLOW_NO_MATCHING_FILES)),
                )
            })
            .when(count > 0, |p| {
                p.child(
                    uniform_list(
                        "commit-path-items",
                        count,
                        cx.processor(|field, range: Range<usize>, _, cx| {
                            let Some(paths) = &field.paths else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|index| {
                                    let text = paths.candidates.value(index)?.to_owned();
                                    let selected = paths.candidates.selected == index;
                                    Some(
                                        div()
                                            .id(("commit-path", index))
                                            .role(Role::MenuItem)
                                            .aria_label(text.clone())
                                            .h(px(26.))
                                            .px(px(6.))
                                            .flex()
                                            .items_center()
                                            .rounded(px(4.))
                                            .when(selected, |row| row.bg(rgb(theme().active)))
                                            .selectable_button_feedback(selected)
                                            .child(elide(text.clone()).flex_1())
                                            .tooltip(tooltip(text))
                                            .on_click(cx.listener(move |field, _, window, cx| {
                                                cx.stop_propagation();
                                                if let Some(paths) = &mut field.paths {
                                                    paths.candidates.selected = index;
                                                    field.accept_path(window, cx);
                                                }
                                            })),
                                    )
                                })
                                .collect()
                        }),
                    )
                    .track_scrollbar(&paths.scroll)
                    .h(px(26.) * count.min(9) as f32)
                    .w_full(),
                )
            });
        Some(
            deferred(cursor_menu(paths.position).child(panel))
                .with_priority(3)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_keys_are_scoped_to_the_commit_editor_and_its_popup() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(
            bindings()
                .into_iter()
                .chain(crate::ui::main_bindings())
                .collect(),
        );
        let first = |fields: &[&str], key: &'static str| {
            let contexts = fields
                .iter()
                .map(|name| KeyContext::parse(name).unwrap())
                .collect::<Vec<_>>();
            map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &contexts)
                .0
                .first()
                .map(|b| b.action().as_any().type_id())
        };
        use std::any::TypeId;
        let input = [
            "GitClient",
            "CommitMessageInput",
            "TextField multiline EditMenuTarget",
        ];
        assert_eq!(
            first(&input, "ctrl-space"),
            Some(TypeId::of::<crate::ui::CompleteCommitPath>())
        );
        assert_eq!(
            first(&["GitClient", "TextField multiline"], "ctrl-space"),
            None
        );
        let popup = [
            input[0],
            input[1],
            "TextField multiline EditMenuTarget PathCompletion",
        ];
        assert_eq!(first(&popup, "tab"), Some(TypeId::of::<AcceptPath>()));
        assert_eq!(first(&popup, "escape"), Some(TypeId::of::<DismissPaths>()));
        assert_eq!(
            first(&input, "escape"),
            Some(TypeId::of::<crate::ui::Dismiss>())
        );
        assert_eq!(first(&popup, "enter"), Some(TypeId::of::<Newline>()));
        assert_eq!(first(&popup, "down"), Some(TypeId::of::<Down>()));
    }

    #[test]
    fn names_before_relative_paths_without_duplicate_insertions() {
        let mut list = Candidates::new(
            [
                "src/code.rs",
                "client/code.rs",
                "client/map.rs",
                "config",
                "config",
            ]
            .map(Path::new),
        );
        list.filter("C");
        let results = (0..list.matches.len())
            .map(|i| list.value(i).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            results,
            [
                "code.rs",
                "config",
                "client/code.rs",
                "client/map.rs",
                "src/code.rs"
            ]
        );
        list.filter("cod");
        assert_eq!(list.value(0), Some("code.rs"));
        assert_eq!(list.value(1), Some("client/code.rs"));
        assert_eq!(list.value(2), Some("src/code.rs"));
        list.filter("CLIENT\\m");
        assert_eq!(list.value(0), Some("client/map.rs"));
        list.filter("unknown");
        assert_eq!(list.value(0), None);
        list.filter("");
        assert_eq!(list.matches.len(), 6);
    }

    #[test]
    fn replaces_only_prefix_or_selected_text_in_multiline_message() {
        let mut list = Candidates::new([Path::new("путь/Мой файл.rs")]);
        list.filter("мой ф");
        let mut text = "fix 🦀\n(мо) дальше".to_owned();
        let pos = text.find(')').unwrap();
        text.replace_range(completion_range(&text, pos..pos), list.value(0).unwrap());
        assert_eq!(text, "fix 🦀\n(Мой файл.rs) дальше");
        let start = text.find('М').unwrap();
        let end = text.find(')').unwrap();
        assert_eq!(completion_range(&text, start..end), start..end);
        assert_eq!(completion_range("fix: ", 5..5), 5..5);
    }
}
