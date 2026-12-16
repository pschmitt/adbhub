//! The device keys adbhub can press by name (`adbhub key`, the web UI's device
//! menu and the TUI's action menu): one table, so every front end offers the
//! same keys under the same names.

/// One Android key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// The name used on the command line and in the web API.
    pub name: &'static str,
    /// The Android `KEYCODE_*` value.
    pub code: u16,
    /// Short description, shown in menus and completions.
    pub help: &'static str,
    /// Turns the screen on when it is off: devices that ask for a confirmation
    /// (`confirm.connect`, on by default for TVs) want a yes first.
    pub wakes: bool,
}

const fn key(name: &'static str, code: u16, help: &'static str, wakes: bool) -> Key {
    Key {
        name,
        code,
        help,
        wakes,
    }
}

pub const KEYS: &[Key] = &[
    key("home", 3, "Home button", false),
    key("back", 4, "Back button", false),
    key("recents", 187, "Recent apps (app switch)", false),
    key("power", 26, "Power button (wakes or locks)", true),
    key("wake", 224, "Turn the screen on", true),
    key("sleep", 223, "Turn the screen off", false),
    key("volume-up", 24, "Volume up", false),
    key("volume-down", 25, "Volume down", false),
    // KEYCODE_VOLUME_MUTE: toggles the mute of the stream the volume keys
    // adjust (media while something plays), as the hardware key does. Not
    // KEYCODE_MUTE (91), which is the microphone.
    key("mute", 164, "Mute or unmute the sound", false),
    key("notifications", 83, "Open the notification shade", false),
    key("menu", 82, "Menu button", false),
    key("up", 19, "D-pad up", false),
    key("down", 20, "D-pad down", false),
    key("left", 21, "D-pad left", false),
    key("right", 22, "D-pad right", false),
    key("select", 23, "D-pad centre (select)", false),
    key("enter", 66, "Enter", false),
    key("play-pause", 85, "Play or pause the media", false),
    key("next", 87, "Next track", false),
    key("previous", 88, "Previous track", false),
];

/// The key called `name`: case-insensitive, `_` and `-` alike, with the usual
/// aliases (`app-switch`, `vol-up`, `KEYCODE_HOME`).
pub fn find(name: &str) -> Option<Key> {
    let n = name.trim().to_ascii_lowercase().replace('_', "-");
    let n = n.strip_prefix("keycode-").unwrap_or(&n);
    let n = match n {
        "app-switch" | "recent" | "apps" | "overview" => "recents",
        "wakeup" | "screen-on" => "wake",
        "screen-off" => "sleep",
        "vol-up" | "volume-up" | "volup" => "volume-up",
        "vol-down" | "volume-down" | "voldown" => "volume-down",
        "volume-mute" | "unmute" => "mute",
        "dpad-center" | "center" | "ok" => "select",
        "dpad-up" => "up",
        "dpad-down" => "down",
        "dpad-left" => "left",
        "dpad-right" => "right",
        "media-play-pause" => "play-pause",
        "media-next" => "next",
        "media-previous" | "prev" => "previous",
        "notification" | "notifs" => "notifications",
        other => other,
    };
    KEYS.iter().find(|k| k.name == n).copied()
}

/// The shell command that presses `keys` in order.
pub fn command(keys: &[Key]) -> String {
    let codes: Vec<String> = keys.iter().map(|k| k.code.to_string()).collect();
    format!("input keyevent {}", codes.join(" "))
}

/// Whether pressing `keys` can turn the screen on.
pub fn wakes(keys: &[Key]) -> bool {
    keys.iter().any(|k| k.wakes)
}

/// Resolve every name, or name the first unknown one.
pub fn resolve<S: AsRef<str>>(names: &[S]) -> Result<Vec<Key>, String> {
    names
        .iter()
        .map(|n| {
            find(n.as_ref()).ok_or_else(|| {
                format!(
                    "unknown key {:?} (one of: {})",
                    n.as_ref(),
                    KEYS.iter().map(|k| k.name).collect::<Vec<_>>().join(", ")
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_codes_are_android_keycodes() {
        for (i, k) in KEYS.iter().enumerate() {
            assert!(KEYS[i + 1..].iter().all(|o| o.name != k.name), "{}", k.name);
            assert!(KEYS[i + 1..].iter().all(|o| o.code != k.code), "{}", k.name);
        }
        let code = |n: &str| find(n).unwrap().code;
        assert_eq!(code("home"), 3);
        assert_eq!(code("back"), 4);
        assert_eq!(code("recents"), 187);
        assert_eq!(code("power"), 26);
        assert_eq!(code("wake"), 224);
        assert_eq!(code("sleep"), 223);
        assert_eq!(code("volume-up"), 24);
        assert_eq!(code("volume-down"), 25);
        // KEYCODE_VOLUME_MUTE, not the microphone's KEYCODE_MUTE (91).
        assert_eq!(code("mute"), 164);
    }

    #[test]
    fn aliases_and_spellings_find_the_key() {
        for (alias, name) in [
            ("HOME", "home"),
            ("KEYCODE_HOME", "home"),
            ("app_switch", "recents"),
            ("vol-up", "volume-up"),
            ("Volume_Down", "volume-down"),
            ("KEYCODE_VOLUME_MUTE", "mute"),
            ("dpad-center", "select"),
        ] {
            assert_eq!(find(alias).map(|k| k.name), Some(name), "{alias}");
        }
        assert_eq!(find("nope"), None);
    }

    #[test]
    fn only_the_keys_that_turn_the_screen_on_want_a_confirmation() {
        let wakes: Vec<_> = KEYS.iter().filter(|k| k.wakes).map(|k| k.name).collect();
        assert_eq!(wakes, ["power", "wake"]);
    }

    #[test]
    fn wakes_looks_at_every_key() {
        assert!(wakes(&resolve(&["home", "power"]).unwrap()));
        assert!(!wakes(&resolve(&["home", "sleep"]).unwrap()));
    }

    #[test]
    fn the_command_presses_the_keys_in_order() {
        let keys = resolve(&["home", "back"]).unwrap();
        assert_eq!(command(&keys), "input keyevent 3 4");
        let err = resolve(&["home", "bogus"]).unwrap_err();
        assert!(err.contains("bogus") && err.contains("volume-up"), "{err}");
    }
}
