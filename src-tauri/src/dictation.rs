//! The microphone button: the system's own dictation, typed into the focused message box.
//!
//! The embedded browsers have no speech recognition that can be relied on (WebKit wants
//! two permissions, WebView2 has no service behind it). The system's writes into any text
//! field, shows the words as they are said and keeps listening; the same key ends it.

/// Start dictation, or end it. On the main thread.
#[cfg(target_os = "macos")]
pub fn toggle() {
    use objc2::{MainThreadMarker, sel};
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(main);
    // SAFETY: the action of the Edit menu's "Start Dictation…", which takes any sender.
    let taken = unsafe { app.sendAction_to_from(sel!(startDictation:), None, None) };
    if !taken {
        tracing::warn!("nothing took the dictation action");
    }
}

/// Windows has no call for voice typing, only its keys: Win+H.
#[cfg(windows)]
pub fn toggle() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VK_H, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    };
    let key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // Those of the shortcut may still be down, and Ctrl+Shift+Win+H is something else.
    let held = [
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LMENU,
        VK_RMENU,
    ];
    // SAFETY: reads the state of one key.
    let held = held
        .into_iter()
        .filter(|vk| unsafe { GetAsyncKeyState(i32::from(*vk)) } < 0);
    let mut keys: Vec<INPUT> = held.map(|vk| key(vk, KEYEVENTF_KEYUP)).collect();
    keys.extend([
        key(VK_LWIN, 0),
        key(VK_H, 0),
        key(VK_H, KEYEVENTF_KEYUP),
        key(VK_LWIN, KEYEVENTF_KEYUP),
    ]);
    // SAFETY: `keys` holds that many initialised events.
    let sent = unsafe { SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32) };
    if sent as usize != keys.len() {
        tracing::warn!(sent, "Windows did not take the voice typing keys");
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn toggle() {}
