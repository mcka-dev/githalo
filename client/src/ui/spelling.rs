use super::*;
use std::ops::Range;
use windows::{
    Win32::{
        Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
    },
    core::{HSTRING, PWSTR, Result as WinResult},
};

const LANGS: [&str; 2] = ["en-US", "ru-RU"];

fn words(text: &str) -> impl Iterator<Item = (Range<usize>, usize)> + '_ {
    let mut code = false;
    text.split_whitespace().filter_map(move |token| {
        if code || token.contains('\u{60}') {
            if token.matches('\u{60}').count() % 2 == 1 {
                code = !code;
            }
            return None;
        }
        let word = token.trim_matches(|c: char| ".,:;!?()[]{}\"'«»…".contains(c));
        if word.len() > 128
            || word.chars().count() < 2
            || word.chars().all(char::is_uppercase)
            || (word.len() >= 7 && word.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return None;
        }
        let lang = if word.bytes().all(|b| b.is_ascii_alphabetic()) {
            0
        } else if word
            .chars()
            .all(|c| matches!(c, 'А'..='я' | '\u{401}' | '\u{451}'))
        {
            1
        } else {
            return None;
        };
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        Some((start..start + word.len(), lang))
    })
}

struct Issue {
    bytes: Range<usize>,
    replacements: Vec<String>,
}
#[derive(Default)]
struct ResultSet {
    issues: Vec<Issue>,
    missing: BTreeSet<&'static str>,
    more: bool,
}
pub(super) struct Report {
    draft: Entity<TextField>,
    text: String,
    result: ResultSet,
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // Paired with a successful CoInitializeEx on this thread.
        unsafe {
            CoUninitialize();
        }
    }
}

fn suggestions(checker: &ISpellChecker, word: &str) -> WinResult<Option<Vec<String>>> {
    let query = HSTRING::from(word);
    // COM owns the enumerators. Each returned string belongs to the caller.
    unsafe {
        let errors = checker.Check(&query)?;
        let mut error = None;
        errors.Next(&mut error).ok()?;
        if error.is_none() {
            return Ok(None);
        }
        let mut list = Vec::new();
        if let Ok(choices) = checker.Suggest(&query) {
            for _ in 0..3 {
                let mut value = [PWSTR::null()];
                let mut count = 0;
                choices.Next(&mut value, Some(&mut count)).ok()?;
                if count == 0 || value[0].is_null() {
                    break;
                }
                let choice = value[0].to_string();
                CoTaskMemFree(Some(value[0].as_ptr().cast()));
                if let Ok(choice) = choice
                    && !choice.is_empty()
                {
                    list.push(choice);
                }
            }
        }
        Ok(Some(list))
    }
}

fn check(text: &str) -> WinResult<ResultSet> {
    // All COM objects are scoped to this synchronous worker call.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let _apartment = Apartment;
    let factory: ISpellCheckerFactory =
        unsafe { CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER)? };
    let engines = LANGS.map(|tag| unsafe { factory.CreateSpellChecker(&HSTRING::from(tag)).ok() });
    let mut result = ResultSet::default();
    for (bytes, language) in words(text) {
        if result.issues.len() == 5 {
            result.more = true;
            break;
        }
        match engines[language]
            .as_ref()
            .and_then(|checker| suggestions(checker, &text[bytes.clone()]).ok())
        {
            Some(Some(replacements)) => result.issues.push(Issue {
                bytes,
                replacements,
            }),
            None => {
                result.missing.insert(LANGS[language]);
            }
            Some(None) => {}
        }
    }
    Ok(result)
}

impl DesktopView {
    pub(super) fn spelling_button(&self, cx: &mut Context<Self>) -> AnyElement {
        icon_button("commit-spelling", Icon::RepoBook, tr!(WORKFLOW_SPELL))
            .size(px(22.))
            .on_click(cx.listener(|view, event: &gpui::ClickEvent, w, cx| {
                let Some(draft) = view.draft().cloned() else {
                    return;
                };
                let input = draft.read(cx);
                if input.is_composing() || input.text().trim().is_empty() {
                    return;
                }
                let text = input.text().to_owned();
                let pos = event.position();
                let task = cx.background_spawn(async move {
                    let report = check(&text).map_err(|e| e.to_string());
                    (text, report)
                });
                cx.spawn_in(w, async move |weak, cx| {
                    let (text, result) = task.await;
                    let _ = cx.update(|window, cx| {
                        let _ = weak.update(cx, |v, cx| {
                            let in_commit_form = v.accepts_commit_spelling();
                            if (v.overlay.is_some() && !in_commit_form)
                                || !v.working_patch_open()
                                || v.draft() != Some(&draft)
                                || draft.read(cx).text() != text
                                || draft.read(cx).is_composing()
                            {
                                return;
                            }
                            if in_commit_form {
                                let report = match result {
                                    Ok(result)
                                        if !result.issues.is_empty()
                                            || !result.missing.is_empty() =>
                                    {
                                        Ok(Rc::new(Report {
                                            draft,
                                            text,
                                            result,
                                        }))
                                    }
                                    Ok(_) => Err(tr!(WORKFLOW_SPELL_CLEAN).into()),
                                    Err(error) => {
                                        Err(format!("{} · {error}", tr!(WORKFLOW_DICTIONARY)))
                                    }
                                };
                                v.show_commit_spelling(report, window, cx);
                                return;
                            }
                            match result {
                                Ok(result)
                                    if !result.issues.is_empty() || !result.missing.is_empty() =>
                                {
                                    v.open_menu(
                                        MenuKind::Spelling(Rc::new(Report {
                                            draft,
                                            text,
                                            result,
                                        })),
                                        pos,
                                        window,
                                        cx,
                                    )
                                }
                                Ok(_) => v.notice = Some(tr!(WORKFLOW_SPELL_CLEAN).into()),
                                Err(e) => {
                                    v.notice = Some(format!("{} · {e}", tr!(WORKFLOW_DICTIONARY)))
                                }
                            }
                            cx.notify();
                        });
                    });
                })
                .detach();
            }))
            .into_any_element()
    }
}

pub(super) fn items(report: &Rc<Report>, cx: &mut Context<DesktopView>) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    for lang in &report.result.missing {
        rows.push(overlay::menu_item(
            ("dictionary", rows.len()),
            format!("{} · {lang}", tr!(WORKFLOW_DICTIONARY)),
            None,
            cx,
            |v, _, w, cx| v.close_overlay(w, cx),
        ));
    }
    for (i, issue) in report.result.issues.iter().enumerate() {
        let word = &report.text[issue.bytes.clone()];
        if issue.replacements.is_empty() {
            rows.push(overlay::menu_item(
                ("word", i),
                word.to_owned(),
                Some(tr!(WORKFLOW_SPELL_MISSING).into()),
                cx,
                |v, _, w, cx| v.close_overlay(w, cx),
            ));
        }
        for (j, correction) in issue.replacements.iter().enumerate() {
            let report = Rc::clone(report);
            rows.push(overlay::menu_item(
                ("correction", rows.len()),
                format!("{word} → {correction}"),
                None,
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if v.draft() == Some(&report.draft) {
                        let issue = &report.result.issues[i];
                        report.draft.update(cx, |field, cx| {
                            field.correct_word(
                                &report.text,
                                issue.bytes.clone(),
                                &issue.replacements[j],
                                w,
                                cx,
                            )
                        });
                    }
                },
            ));
        }
    }
    if report.result.more {
        rows.push(overlay::menu_item(
            "more-spelling",
            tr!(WORKFLOW_SPELL_MORE),
            None,
            cx,
            |v, _, w, cx| v.close_overlay(w, cx),
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_message_skips_paths_issues_urls_and_code_and_keeps_offsets() {
        let text = "🔧 Fix: «ошибка» #42 https://git.dev src/lib.rs abcdefa API \u{60}skip this\u{60} проверка.";
        let actual: Vec<_> = words(text).map(|(r, l)| (&text[r], l)).collect();
        assert_eq!(actual, [("Fix", 0), ("ошибка", 1), ("проверка", 1)]);
    }
    #[test]
    fn windows_provider_reports_absent_languages_or_detects_typos() {
        let result = check("tehhhhh ашипппка").unwrap();
        eprintln!(
            "Windows spelling: {} findings, missing providers {:?}",
            result.issues.len(),
            result.missing
        );
        for (tag, pos) in [("en-US", 0), ("ru-RU", 8)] {
            assert!(
                result.missing.contains(tag)
                    || result.issues.iter().any(|issue| issue.bytes.start == pos),
                "{tag}"
            );
        }
    }
}
