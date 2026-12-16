//! Key handling that does not depend on what is on screen: the global quit chord and
//! the double Esc that leaves a pane which otherwise forwards every key.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// How long a bare Esc waits for a second one.
pub const DOUBLE_ESCAPE_WINDOW: Duration = Duration::from_millis(350);

/// Alt+Shift+Q. Terminals report it as `Q` with Alt (and usually Shift), or as `q`
/// with both.
pub fn is_force_quit(key: KeyEvent) -> bool {
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Char('Q') => alt,
        KeyCode::Char('q') => alt && shift,
        _ => false,
    }
}

pub fn is_bare_escape(key: KeyEvent) -> bool {
    key.code == KeyCode::Esc && key.modifiers.is_empty()
}

/// What to do with the key just given to [`EscapeGate::key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Pass the key on to the pane.
    Forward,
    /// A bare Esc: kept back until the window ends.
    Hold,
    /// The second Esc: leave the pane, send nothing.
    Detach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// Send the held Esc to the pane first.
    pub flush: bool,
    pub step: Step,
}

/// Holds a single Esc back so a second one can mean "leave". Time is passed in, so
/// the logic is testable.
#[derive(Debug, Default)]
pub struct EscapeGate {
    deadline: Option<Instant>,
}

impl EscapeGate {
    pub fn key(&mut self, now: Instant, bare_escape: bool) -> Outcome {
        let pending = self.deadline.take();
        if bare_escape {
            if pending.is_some_and(|d| now < d) {
                return Outcome {
                    flush: false,
                    step: Step::Detach,
                };
            }
            self.deadline = Some(now + DOUBLE_ESCAPE_WINDOW);
            return Outcome {
                flush: pending.is_some(),
                step: Step::Hold,
            };
        }
        Outcome {
            flush: pending.is_some(),
            step: Step::Forward,
        }
    }

    /// True once when the window has ended: send the held Esc.
    pub fn expired(&mut self, now: Instant) -> bool {
        if self.deadline.is_some_and(|d| now >= d) {
            self.deadline = None;
            return true;
        }
        false
    }

    /// How long the event loop may sleep before the held Esc is due.
    pub fn timeout(&self, now: Instant) -> Option<Duration> {
        self.deadline.map(|d| d.saturating_duration_since(now))
    }

    /// Forget the held Esc (focus left).
    pub fn clear(&mut self) {
        self.deadline = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn alt_shift_q_quits_in_both_encodings() {
        let alt = KeyModifiers::ALT;
        assert!(is_force_quit(key(KeyCode::Char('Q'), alt)));
        assert!(is_force_quit(key(
            KeyCode::Char('Q'),
            alt | KeyModifiers::SHIFT
        )));
        assert!(is_force_quit(key(
            KeyCode::Char('q'),
            alt | KeyModifiers::SHIFT
        )));
        assert!(!is_force_quit(key(KeyCode::Char('q'), alt)));
        assert!(!is_force_quit(key(KeyCode::Char('Q'), KeyModifiers::NONE)));
        assert!(!is_force_quit(key(KeyCode::Char('q'), KeyModifiers::NONE)));
    }

    #[test]
    fn a_lone_escape_is_held_then_flushed() {
        let t0 = Instant::now();
        let mut g = EscapeGate::default();
        let o = g.key(t0, true);
        assert_eq!(
            o,
            Outcome {
                flush: false,
                step: Step::Hold
            }
        );
        assert_eq!(g.timeout(t0), Some(DOUBLE_ESCAPE_WINDOW));
        assert!(!g.expired(t0 + Duration::from_millis(100)));
        assert!(g.expired(t0 + DOUBLE_ESCAPE_WINDOW));
        // Flushed once only.
        assert!(!g.expired(t0 + DOUBLE_ESCAPE_WINDOW * 2));
        assert_eq!(g.timeout(t0), None);
    }

    #[test]
    fn two_escapes_in_the_window_detach_and_send_nothing() {
        let t0 = Instant::now();
        let mut g = EscapeGate::default();
        g.key(t0, true);
        let o = g.key(t0 + Duration::from_millis(200), true);
        assert_eq!(
            o,
            Outcome {
                flush: false,
                step: Step::Detach
            }
        );
        assert_eq!(g.timeout(t0), None);
    }

    #[test]
    fn a_late_second_escape_starts_a_new_window() {
        let t0 = Instant::now();
        let mut g = EscapeGate::default();
        g.key(t0, true);
        let o = g.key(t0 + Duration::from_millis(500), true);
        assert_eq!(
            o,
            Outcome {
                flush: true,
                step: Step::Hold
            }
        );
        assert!(g.timeout(t0 + Duration::from_millis(500)).is_some());
    }

    #[test]
    fn another_key_flushes_the_held_escape_first() {
        let t0 = Instant::now();
        let mut g = EscapeGate::default();
        assert_eq!(
            g.key(t0, false),
            Outcome {
                flush: false,
                step: Step::Forward
            }
        );
        g.key(t0, true);
        let o = g.key(t0 + Duration::from_millis(10), false);
        assert_eq!(
            o,
            Outcome {
                flush: true,
                step: Step::Forward
            }
        );
        assert_eq!(g.timeout(t0), None);
        // A modified Esc is not "bare".
        assert!(!is_bare_escape(key(KeyCode::Esc, KeyModifiers::ALT)));
        assert!(is_bare_escape(key(KeyCode::Esc, KeyModifiers::NONE)));
    }

    #[test]
    fn clear_drops_the_held_escape() {
        let t0 = Instant::now();
        let mut g = EscapeGate::default();
        g.key(t0, true);
        g.clear();
        assert!(!g.expired(t0 + DOUBLE_ESCAPE_WINDOW));
    }
}
