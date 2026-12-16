//! Noticing that a remote app left its virtual display.
//!
//! The installed app page shows one app on its own scrcpy virtual display. When
//! the app finishes (the forwarded Back at its root, an in-app "Exit"), the
//! display stays but is empty, and the page should say so (and close the PWA
//! where the browser lets it).
//!
//! The reliable signal is the activity manager's task list for that display:
//! `dumpsys activity activities` prints a `Display #<id>` section per display
//! with one `* Hist` line per activity record (`ActivityRecord{<hash> u0
//! <package>/<class> t<task>}`). The record of a finishing app is removed
//! within about 300 ms of the Back (checked on a Pixel 5, Android 17); in
//! between its task turns invisible. A root activity that merely moves its
//! task to the back (`moveTaskToBack`, what Android does for launcher roots)
//! keeps its record: that is not an exit, the app is still shown.
//!
//! Everything here is pure (parsing and the decision); the polling is in
//! `crate::web::stream`.

use std::collections::BTreeSet;

/// Prints only the display headers and the activity records of the activity
/// manager's dump (it is large; the filter runs on the device).
pub const DUMP_CMD: &str = "dumpsys activity activities | grep -E '^Display #|^ +\\* Hist '";

/// The virtual display's id in a scrcpy-server log line
/// (`New display: 1080x1920/420 (id=245)`).
pub fn parse_display_line(line: &str) -> Option<u32> {
    let rest = line.split_once("New display: ")?.1;
    let id = rest.split_once("(id=")?.1;
    id.split_once(')')?.0.trim().parse().ok()
}

/// The package of an activity record line
/// (`* Hist  #0: ActivityRecord{1b2c u0 com.example/.Main t258}`).
fn record_package(line: &str) -> Option<&str> {
    let l = line.trim_start();
    if !l.starts_with("* Hist") {
        return None;
    }
    let body = l.split_once("ActivityRecord{")?.1;
    let component = body.split_whitespace().find(|t| t.contains('/'))?;
    let pkg = component.split_once('/')?.0;
    (!pkg.is_empty()).then_some(pkg)
}

/// The id in a `Display #245 (activities from top to bottom):` line.
fn section_display(line: &str) -> Option<u32> {
    let rest = line.strip_prefix("Display #")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The packages that have an activity on `display`, from [`DUMP_CMD`] output.
pub fn packages_on_display(dump: &str, display: u32) -> BTreeSet<String> {
    let mut current = None;
    let mut found = BTreeSet::new();
    for line in dump.lines() {
        let line = line.trim_end();
        if let Some(id) = section_display(line) {
            current = Some(id);
        } else if current == Some(display)
            && let Some(pkg) = record_package(line)
        {
            found.insert(pkg.to_owned());
        }
    }
    found
}

/// Whether `package` has an activity on `display`.
pub fn app_on_display(dump: &str, display: u32, package: &str) -> bool {
    packages_on_display(dump, display).contains(package)
}

/// How many checks in a row must miss the app before it counts as gone:
/// the task list is momentarily without it while the app restarts itself.
const MISSES_TO_EXIT: u8 = 2;

/// Decides from successive checks whether the app has exited.
#[derive(Debug, Default)]
pub struct ExitDetector {
    seen: bool,
    misses: u8,
    gone: bool,
}

impl ExitDetector {
    /// Feeds one check; true exactly once, when the app is judged gone. An
    /// app that was never seen (still starting) is never gone.
    pub fn observe(&mut self, present: bool) -> bool {
        if self.gone {
            return false;
        }
        if present {
            self.seen = true;
            self.misses = 0;
            return false;
        }
        if !self.seen {
            return false;
        }
        self.misses += 1;
        if self.misses >= MISSES_TO_EXIT {
            self.gone = true;
            return true;
        }
        false
    }

    /// The app is judged gone and nothing started it again.
    pub fn is_gone(&self) -> bool {
        self.gone
    }

    /// The app was seen and the last check missed it.
    pub fn is_missing(&self) -> bool {
        self.seen && self.misses > 0 && !self.gone
    }

    /// The app is being started again: watch for it from scratch.
    pub fn restart(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `DUMP_CMD` output while Calculator runs on display 245 and the phone's
    /// own display has the launcher and two apps (Pixel 5, Android 17).
    const RUNNING: &str = "\
Display #245 (activities from top to bottom):
    * Hist  #0: ActivityRecord{126130863 u0 com.android.calculator2/.Calculator t258}
Display #0 (activities from top to bottom):
    * Hist  #0: ActivityRecord{28652684 u0 com.android.launcher3/.uioverrides.QuickstepLauncher t75}
      * Hist  #0: ActivityRecord{5d19df u0 dev.example.term/.MainActivity t209}
    * Hist  #0: ActivityRecord{a8682bb u0 com.google.android.youtube/.app.honeycomb.Shell$HomeActivity t211}
";

    /// The same after the app finished: display 245 has no records left.
    const GONE: &str = "\
Display #245 (activities from top to bottom):
Display #0 (activities from top to bottom):
    * Hist  #0: ActivityRecord{28652684 u0 com.android.launcher3/.uioverrides.QuickstepLauncher t75}
";

    /// Display 245 section missing altogether (display released).
    const NO_DISPLAY: &str = "\
Display #0 (activities from top to bottom):
    * Hist  #0: ActivityRecord{28652684 u0 com.android.launcher3/.uioverrides.QuickstepLauncher t75}
";

    #[test]
    fn reads_the_display_id_from_the_server_log() {
        assert_eq!(
            parse_display_line("[server] INFO: New display: 1080x1920/420 (id=245)"),
            Some(245)
        );
        assert_eq!(
            parse_display_line("INFO: New display: 720x1280/320 (id=7)\r"),
            Some(7)
        );
        assert_eq!(parse_display_line("INFO: Device: [Google] Pixel 5"), None);
        assert_eq!(parse_display_line("New display: 1x1/1 (id=x)"), None);
    }

    #[test]
    fn finds_the_app_only_on_its_own_display() {
        assert!(app_on_display(RUNNING, 245, "com.android.calculator2"));
        assert!(!app_on_display(RUNNING, 0, "com.android.calculator2"));
        assert!(app_on_display(RUNNING, 0, "com.android.launcher3"));
        assert!(!app_on_display(RUNNING, 245, "com.android.launcher3"));
    }

    #[test]
    fn an_app_on_the_phones_own_display_does_not_keep_the_virtual_one_alive() {
        let both = "\
Display #245 (activities from top to bottom):
Display #0 (activities from top to bottom):
    * Hist  #0: ActivityRecord{1 u0 com.android.calculator2/.Calculator t5}
";
        assert!(!app_on_display(both, 245, "com.android.calculator2"));
    }

    #[test]
    fn a_finished_app_leaves_no_record() {
        assert!(!app_on_display(GONE, 245, "com.android.calculator2"));
        assert!(!app_on_display(NO_DISPLAY, 245, "com.android.calculator2"));
        assert!(packages_on_display(GONE, 245).is_empty());
    }

    #[test]
    fn another_app_on_the_display_is_not_ours() {
        let other = "\
Display #245 (activities from top to bottom):
    * Hist  #0: ActivityRecord{1 u0 org.mozilla.firefox/org.mozilla.fenix.HomeActivity t260}
    * Hist  #0: ActivityRecord{2 u0 com.android.calculator2/.Calculator t258}
";
        let pkgs = packages_on_display(other, 245);
        assert_eq!(pkgs.len(), 2);
        assert!(pkgs.contains("com.android.calculator2"));
    }

    #[test]
    fn ignores_lines_that_are_not_activity_records() {
        let noise = "\
Display #245 (activities from top to bottom):
    mLastPausedActivity: ActivityRecord{126130863 u0 com.android.calculator2/.Calculator t258}
    Resumed: ActivityRecord{126130863 u0 com.android.calculator2/.Calculator t258}
";
        assert!(packages_on_display(noise, 245).is_empty());
    }

    #[test]
    fn works_without_the_user_id_token_and_with_a_task_tag() {
        let odd = "\
Display #3 (activities from top to bottom):
      * Hist #0: ActivityRecord{abc123 u10 com.example.app/com.example.app.Main t9 f}
";
        assert!(app_on_display(odd, 3, "com.example.app"));
    }

    #[test]
    fn the_app_is_gone_after_two_misses() {
        let mut d = ExitDetector::default();
        assert!(!d.observe(true));
        assert!(!d.observe(false));
        assert!(!d.is_gone());
        assert!(d.observe(false));
        assert!(d.is_gone());
        // Said once.
        assert!(!d.observe(false));
    }

    #[test]
    fn a_blip_in_the_task_list_is_not_an_exit() {
        let mut d = ExitDetector::default();
        assert!(!d.observe(true));
        assert!(!d.observe(false));
        assert!(!d.observe(true));
        assert!(!d.observe(false));
        assert!(!d.is_gone());
    }

    #[test]
    fn an_app_that_never_showed_up_is_not_gone() {
        let mut d = ExitDetector::default();
        for _ in 0..10 {
            assert!(!d.observe(false));
        }
        assert!(!d.is_gone());
    }

    #[test]
    fn restarting_the_app_watches_from_scratch() {
        let mut d = ExitDetector::default();
        d.observe(true);
        d.observe(false);
        assert!(d.observe(false));
        d.restart();
        assert!(!d.is_gone());
        // Still starting: absence is not an exit yet.
        assert!(!d.observe(false));
        assert!(!d.observe(false));
        assert!(!d.observe(true));
        assert!(!d.observe(false));
        assert!(d.observe(false));
    }
}
