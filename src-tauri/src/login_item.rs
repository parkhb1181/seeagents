//! Launch at login: the entry the OS has on record, and when this app writes it.
//!
//! The autostart plugin writes and removes the entry, but only tells whether there is one.
//! An app that was moved since has to notice by itself that the entry names its old place.

use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Keep,
    Enable,
    Disable,
}

/// What the OS has on record.
pub struct Entry {
    /// There is an entry and it is not turned off (Windows: in Task Manager).
    pub enabled: bool,
    /// The commands on record. Empty without an entry, or when it cannot be read.
    pub commands: Vec<String>,
}

/// What to do so the login item follows the setting `wanted`. `chosen`: the switch was
/// changed while this app runs, so it is newer than a choice made in Task Manager.
/// `installed`: see [`installed`].
pub fn step(wanted: bool, chosen: bool, installed: bool, entry: &Entry, exe: &Path) -> Step {
    let recorded = !entry.commands.is_empty();
    let moved = recorded && !entry.commands.iter().any(|c| starts(c, exe));
    match (wanted, entry.enabled) {
        (false, true) => Step::Disable,
        // On record but turned off: that was done in Task Manager.
        (true, false) if chosen || !recorded => Step::Enable,
        (true, true) if moved && installed => Step::Enable,
        _ => Step::Keep,
    }
}

/// Whether `command` (a path, or a command line that begins with one) starts `exe`.
fn starts(command: &str, exe: &Path) -> bool {
    let exe = exe.display().to_string();
    let command = command.trim_start_matches('"');
    command
        .get(..exe.len())
        .is_some_and(|path| path.eq_ignore_ascii_case(&exe))
        && matches!(
            command[exe.len()..].chars().next(),
            None | Some(' ') | Some('"')
        )
}

/// Whether `exe` is where an app stays: on macOS an app in an Applications folder (not one
/// in Downloads, on a disk image or in a translocated folder), elsewhere anything but a
/// Cargo build folder. Only such an app takes over an entry that names another path.
pub fn installed(exe: &Path, home: &Path) -> bool {
    if cfg!(target_os = "macos") {
        (exe.starts_with("/Applications") || exe.starts_with(home.join("Applications")))
            && exe.ancestors().any(|dir| dir.ends_with("Contents/MacOS"))
    } else {
        !exe.ancestors().any(|dir| dir.ends_with("target"))
    }
}

/// This executable, spelled as the autostart plugin records it.
pub fn running_exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if cfg!(target_os = "macos") {
        exe.canonicalize()
    } else {
        Ok(exe)
    }
}

/// The commands on record for the app `name`.
#[cfg(not(windows))]
pub fn recorded(home: &Path, name: &str) -> Vec<String> {
    launch_agent_program(&home.join("Library/LaunchAgents"), name)
        .into_iter()
        .collect()
}

/// The program the launch agent `name` in the folder `agents` starts.
#[cfg(not(windows))]
fn launch_agent_program(agents: &Path, name: &str) -> Option<String> {
    let plist = std::fs::read_to_string(agents.join(format!("{name}.plist"))).ok()?;
    let (_, arguments) = plist.split_once("<key>ProgramArguments</key>")?;
    let (_, program) = arguments.split_once("<string>")?;
    let (program, _) = program.split_once("</string>")?;
    // The plugin writes the path as it is; an entry corrected by hand is escaped.
    Some(
        program
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}

/// The commands on record for the app `name`: the plugin writes the machine's `Run` key
/// when it may, else the user's.
#[cfg(windows)]
pub fn recorded(_home: &Path, name: &str) -> Vec<String> {
    use std::ffi::c_void;
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: *mut c_void,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> u32;
    }
    const HKEY_CURRENT_USER: i32 = 0x8000_0001_u32 as i32;
    const HKEY_LOCAL_MACHINE: i32 = 0x8000_0002_u32 as i32;
    // RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND
    const TEXT: u32 = 0x2 | 0x4 | 0x1000_0000;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let subkey = wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run");
    let value = wide(name);
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
        .into_iter()
        .filter_map(|root| {
            let mut data = vec![0u16; 32 * 1024];
            let mut size = (data.len() * 2) as u32;
            // SAFETY: the names end in NUL, `size` is the buffer's size in bytes, and the
            // predefined keys are sign-extended handles that need no closing.
            let status = unsafe {
                RegGetValueW(
                    root as isize as *mut c_void,
                    subkey.as_ptr(),
                    value.as_ptr(),
                    TEXT,
                    std::ptr::null_mut(),
                    data.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            let end = data.iter().position(|&c| c == 0)?;
            (status == 0).then(|| String::from_utf16_lossy(&data[..end]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: &str = "/Applications/SeeAgents.app/Contents/MacOS/seeagents-desktop";
    const BEFORE: &str = "/Users/me/Downloads/SeeAgents.app/Contents/MacOS/seeagents-desktop";

    fn entry(enabled: bool, commands: &[&str]) -> Entry {
        Entry {
            enabled,
            commands: commands.iter().map(|c| (*c).to_owned()).collect(),
        }
    }

    #[test]
    fn an_installed_app_that_was_moved_writes_its_entry_again() {
        let at_start =
            |installed, entry: Entry| step(true, false, installed, &entry, Path::new(HERE));
        assert_eq!(at_start(true, entry(true, &[BEFORE])), Step::Enable);
        assert_eq!(at_start(false, entry(true, &[BEFORE])), Step::Keep);
        assert_eq!(at_start(true, entry(true, &[HERE])), Step::Keep);
        // Windows: a command line, in any case, in either of two places.
        let quoted = format!("\"{}\" --background", HERE.to_uppercase());
        let plain = format!("{HERE} --background");
        for current in [&quoted, &plain] {
            assert_eq!(at_start(true, entry(true, &[current])), Step::Keep);
            assert_eq!(at_start(true, entry(true, &[BEFORE, current])), Step::Keep);
        }
        assert_eq!(
            at_start(true, entry(true, &[&format!("{HERE}-old --background")])),
            Step::Enable
        );
        // An entry that cannot be read is left alone.
        assert_eq!(at_start(true, entry(true, &[])), Step::Keep);
    }

    #[test]
    fn only_the_switch_turns_the_entry_on_or_off() {
        let here = Path::new(HERE);
        for installed in [false, true] {
            let step = |wanted, chosen, entry: Entry| step(wanted, chosen, installed, &entry, here);
            assert_eq!(step(false, false, entry(false, &[])), Step::Keep);
            assert_eq!(step(false, false, entry(true, &[BEFORE])), Step::Disable);
            assert_eq!(step(true, false, entry(false, &[])), Step::Enable);
            // Turned off in Task Manager: only the switch, used after that, turns it on.
            for command in [HERE, BEFORE] {
                assert_eq!(step(true, false, entry(false, &[command])), Step::Keep);
                assert_eq!(step(true, true, entry(false, &[command])), Step::Enable);
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_an_app_in_an_applications_folder_counts_as_installed() {
        let home = Path::new("/Users/me");
        for (exe, expected) in [
            (HERE, true),
            (
                "/Users/me/Applications/SeeAgents.app/Contents/MacOS/seeagents-desktop",
                true,
            ),
            (BEFORE, false),
            (
                "/Volumes/SeeAgents/SeeAgents.app/Contents/MacOS/seeagents-desktop",
                false,
            ),
            (
                "/private/var/folders/x/T/AppTranslocation/1/d/SeeAgents.app/Contents/MacOS/seeagents-desktop",
                false,
            ),
            (
                "/Users/me/seeagents/src-tauri/target/release/bundle/macos/SeeAgents.app/Contents/MacOS/seeagents-desktop",
                false,
            ),
            (
                "/Users/me/seeagents/src-tauri/target/release/seeagents-desktop",
                false,
            ),
        ] {
            assert_eq!(installed(Path::new(exe), home), expected, "{exe}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn the_program_is_read_from_the_launch_agent() {
        let agents = std::env::temp_dir().join(format!("seeagents-agents-{}", std::process::id()));
        std::fs::create_dir_all(&agents).unwrap();
        let read = |plist: &[u8]| {
            std::fs::write(agents.join("SeeAgents.plist"), plist).unwrap();
            launch_agent_program(&agents, "SeeAgents")
        };
        assert_eq!(launch_agent_program(&agents, "SeeAgents"), None);
        // As auto-launch writes it.
        let plist = |path: &str| {
            format!(
                "<plist version=\"1.0\">\n  <dict>\n  <key>Label</key>\n  <string>SeeAgents</string>\n  \
                 <key>AssociatedBundleIdentifiers</key>\n  <array></array>\n  \
                 <key>ProgramArguments</key>\n  \
                 <array><string>{path}</string><string>--background</string></array>\n  \
                 <key>RunAtLoad</key>\n  <true/>\n  </dict>\n</plist>"
            )
        };
        assert_eq!(read(plist(BEFORE).as_bytes()).as_deref(), Some(BEFORE));
        assert_eq!(
            read(plist("/A &amp; B/x").as_bytes()).as_deref(),
            Some("/A & B/x")
        );
        assert_eq!(read(b"bplist00\xff\xfe"), None);
        std::fs::remove_dir_all(&agents).unwrap();
    }
}
