//! An embedded interactive shell: `adb -s <serial> shell` in a PTY, rendered through
//! a VT100 emulator.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Lines of scrollback kept.
const SCROLLBACK: usize = 2000;

pub struct Shell {
    pub parser: Arc<Mutex<vt100::Parser>>,
    /// New output arrived since the last draw.
    pub dirty: Arc<AtomicBool>,
    /// The shell ended.
    pub exited: Arc<AtomicBool>,
    /// Lines scrolled back (0: live).
    pub scroll: usize,
    size: (u16, u16),
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl Shell {
    /// Run `adb` with `args` (e.g. `-s SERIAL shell`) in a PTY of `rows` x `cols`.
    pub fn spawn(
        adb: &str,
        env: &[(&str, String)],
        args: &[&str],
        rows: u16,
        cols: u16,
    ) -> Result<Self> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("opening a pty")?;
        let mut cmd = CommandBuilder::new(adb);
        cmd.args(args);
        cmd.env("TERM", "xterm-256color");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("running {adb}"))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().context("reading the pty")?;
        let writer = pair.master.take_writer().context("writing the pty")?;
        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, SCROLLBACK)));
        let dirty = Arc::new(AtomicBool::new(true));
        let exited = Arc::new(AtomicBool::new(false));
        {
            let (parser, dirty, exited) = (parser.clone(), dirty.clone(), exited.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut p) = parser.lock() {
                        p.process(&buf[..n]);
                    }
                    dirty.store(true, Ordering::Relaxed);
                }
                exited.store(true, Ordering::Relaxed);
                dirty.store(true, Ordering::Relaxed);
            });
        }
        Ok(Self {
            parser,
            dirty,
            exited,
            scroll: 0,
            size: (rows, cols),
            writer,
            master: pair.master,
            child,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.writer.write_all(bytes).is_ok() {
            let _ = self.writer.flush();
        }
        // Typing goes back to the live screen.
        self.scroll = 0;
    }

    /// Follow the size of the pane.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows == 0 || cols == 0 {
            return;
        }
        self.size = (rows, cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        if let Ok(mut p) = self.parser.lock() {
            p.screen_mut().set_size(rows, cols);
        }
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Scroll back (`up`) or forward by `lines`.
    pub fn scroll_by(&mut self, up: bool, lines: usize) {
        self.scroll = if up {
            (self.scroll + lines).min(SCROLLBACK)
        } else {
            self.scroll.saturating_sub(lines)
        };
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn size(&self) -> (u16, u16) {
        self.size
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// The bytes a terminal sends for `key`.
pub fn encode_key(key: KeyEvent) -> Vec<u8> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let mut out = Vec::new();
    let csi = |s: &str| format!("\x1b[{s}").into_bytes();
    let body: Vec<u8> = match key.code {
        KeyCode::Char(c) if ctrl && c.is_ascii() => vec![(c.to_ascii_lowercase() as u8) & 0x1f],
        KeyCode::Char(c) => c.to_string().into_bytes(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => csi("Z"),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => csi("A"),
        KeyCode::Down => csi("B"),
        KeyCode::Right => csi("C"),
        KeyCode::Left => csi("D"),
        KeyCode::Home => csi("H"),
        KeyCode::End => csi("F"),
        KeyCode::PageUp => csi("5~"),
        KeyCode::PageDown => csi("6~"),
        KeyCode::Insert => csi("2~"),
        KeyCode::Delete => csi("3~"),
        KeyCode::F(n @ 1..=4) => format!("\x1bO{}", (b'P' + n - 1) as char).into_bytes(),
        KeyCode::F(n @ 5..=12) => {
            let code = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n) - 5];
            csi(&format!("{code}~"))
        }
        _ => return out,
    };
    if alt && !matches!(key.code, KeyCode::Esc) {
        out.push(0x1b);
    }
    out.extend(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventKind, KeyEventState};

    fn enc(code: KeyCode, mods: KeyModifiers) -> Vec<u8> {
        encode_key(KeyEvent {
            code,
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    #[test]
    fn encodes_keys_like_a_terminal() {
        let n = KeyModifiers::NONE;
        assert_eq!(enc(KeyCode::Char('a'), n), b"a");
        assert_eq!(enc(KeyCode::Char('é'), n), "é".as_bytes());
        assert_eq!(enc(KeyCode::Char('c'), KeyModifiers::CONTROL), [3]);
        assert_eq!(enc(KeyCode::Char('d'), KeyModifiers::CONTROL), [4]);
        assert_eq!(enc(KeyCode::Char('x'), KeyModifiers::ALT), b"\x1bx");
        assert_eq!(enc(KeyCode::Enter, n), b"\r");
        assert_eq!(enc(KeyCode::Backspace, n), [0x7f]);
        assert_eq!(enc(KeyCode::Up, n), b"\x1b[A");
        assert_eq!(enc(KeyCode::Delete, n), b"\x1b[3~");
        assert_eq!(enc(KeyCode::F(1), n), b"\x1bOP");
        assert_eq!(enc(KeyCode::F(5), n), b"\x1b[15~");
        assert_eq!(enc(KeyCode::F(12), n), b"\x1b[24~");
        assert!(enc(KeyCode::Null, n).is_empty());
    }
}
