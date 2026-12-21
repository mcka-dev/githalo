use super::*;

fn add(value: &str) -> Change {
    Change::Add(SearchFilter {
        value: value.into(),
        flags: Flags::default(),
    })
}

#[test]
fn disk_add_inline_edit_toggle_reorder_and_delete() {
    let (a, selected) = changed(&[], add("warm")).unwrap();
    assert_eq!(selected, Some(0));
    assert!(changed(&a, add("warm")).is_err());
    let (mut rules, _) = changed(&a, add("fault")).unwrap();
    assert_ne!(rules[0].colors.background, rules[1].colors.background);
    let colors = Colors {
        foreground: parse_color("#132038").unwrap(),
        background: parse_color("007fAB").unwrap(),
    };
    assert_eq!(colors.background, 0x007fab);
    assert!(parse_color("#XYZxyz").is_err());
    for flag in [Mode::Case, Mode::Word, Mode::Regex] {
        rules = changed(&rules, Change::Flag(1, flag)).unwrap().0;
    }
    assert!(changed(&rules, Change::Edit(1, "[".into(), colors)).is_err());
    let (rules, _) = changed(&rules, Change::Edit(1, "err|warn".into(), colors)).unwrap();
    let (rules, selected) = changed(&rules, Change::Move(1, 0)).unwrap();
    assert_eq!(selected, Some(0));
    assert_eq!(
        rules[0].search.flags,
        Flags {
            case: true,
            word: true,
            regex: true
        }
    );
    assert_eq!(rules[0].colors, colors);
    let (rules, _) = changed(&rules, Change::All(false)).unwrap();
    assert!(rules.iter().all(|r| !r.enabled));
    let (rules, _) = changed(&rules, Change::Toggle(0)).unwrap();
    assert!(rules[0].enabled && !rules[1].enabled);
    let (rules, _) = changed(&rules, Change::Remove(1)).unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].search.value, "err|warn");
    assert!(changed(&rules, Change::Remove(0)).unwrap().0.is_empty());
}
