use gpui::{KeyContext, Keymap, Keystroke};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayoutList, HKL, MAPVK_VK_TO_CHAR, MAPVK_VK_TO_VSC, MapVirtualKeyExW, ToUnicodeEx,
};

fn map_key(layout: HKL, vk: u32) -> char {
    // Match GPUI's Windows key identity, which differs from the text produced.
    let raw = unsafe { MapVirtualKeyExW(vk, MAPVK_VK_TO_CHAR, layout) };
    char::from_u32(raw & 0xffff).unwrap().to_ascii_lowercase()
}

fn typed_char(layout: HKL, vk: u32) -> char {
    let mut buffer = [0u16; 8];
    let state = [0u8; 256];
    // Flag 4 keeps the keyboard state unchanged.
    let n = unsafe {
        let scan = MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC, layout);
        ToUnicodeEx(
            vk,
            scan,
            state.as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            4,
            layout,
        )
    };
    assert_eq!(n, 1);
    char::from_u32(buffer[0] as u32).unwrap()
}

#[test]
#[ignore = "requires installed standard US and Russian Windows keyboard layouts"]
fn installed_windows_layouts_match_shortcut_keys() {
    let mut layouts = [std::ptr::null_mut(); 64];
    // Only read installed layouts. Never change the user's active layout.
    let count = unsafe { GetKeyboardLayoutList(layouts.len() as i32, layouts.as_mut_ptr()) };
    assert!(count > 0);
    let mut bindings = super::app_menu::bindings();
    bindings.extend(super::main_bindings());
    bindings.extend(super::workflow::bindings());
    let map = Keymap::new(bindings);
    for id in [0x0409, 0x0419] {
        let layout = *layouts[..count as usize]
            .iter()
            .find(|&&layout| layout as usize & 0xffff == id)
            .expect("required layout missing");
        let text = typed_char(layout, b'K'.into());
        let comma = map_key(layout, 0xbc);
        eprintln!(
            "Windows layout {id:x}, text K={text}, shortcut K={}, comma={comma}",
            map_key(layout, b'K'.into())
        );
        assert_eq!(text, if id == 0x0409 { 'k' } else { 'л' });
        for vk in b'A'..=b'Z' {
            assert_eq!(
                map_key(layout, vk.into()),
                (vk as char).to_ascii_lowercase()
            );
        }
        for (binding, vk, focus) in [
            ("ctrl-k", b'K', "WorkingFiles"),
            ("ctrl-t", b'T', "WorkingFiles"),
            ("ctrl-shift-t", b'T', "WorkingFiles"),
            ("ctrl-alt-t", b'T', "WorkingFiles"),
            ("ctrl-alt-r", b'R', "CommitLog"),
            ("alt-e", b'E', "CommitLog"),
            ("ctrl-,", 0xbc, "CommitLog"),
        ] {
            let contexts = [
                KeyContext::parse("GitClient WorkflowKeys").unwrap(),
                KeyContext::parse(focus).unwrap(),
            ];
            let mut stroke = Keystroke::parse(binding).unwrap();
            let expected = map
                .bindings_for_input(std::slice::from_ref(&stroke), &contexts)
                .0;
            assert!(!expected.is_empty(), "{binding}");
            stroke.key = map_key(layout, vk.into()).to_string();
            let actual = map.bindings_for_input(&[stroke], &contexts).0;
            assert!(!actual.is_empty(), "layout {id:x}, {binding}");
            assert!(
                actual[0].action().partial_eq(expected[0].action()),
                "{binding}"
            );
        }
    }
}
