//! Where a CLI screenshot goes besides a file: inline in the terminal (kitty
//! graphics or the iTerm2 protocol), the clipboard, or the default viewer.

use std::io::Write;
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// An inline image protocol a terminal speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Kitty,
    Iterm2,
}

/// The protocol of the terminal described by `env` (a lookup of environment
/// variables), if it speaks one. `ADBHUB_IMAGE_PROTOCOL` (`kitty`, `iterm2`,
/// `none`) overrides the guess, which is also how to opt in inside tmux (it
/// needs `allow-passthrough`, so it is off by default there).
pub fn detect(env: &dyn Fn(&str) -> Option<String>) -> Option<Protocol> {
    if let Some(forced) = env("ADBHUB_IMAGE_PROTOCOL") {
        return match forced.as_str() {
            "kitty" => Some(Protocol::Kitty),
            "iterm2" | "iterm" => Some(Protocol::Iterm2),
            _ => None,
        };
    }
    if env("TMUX").is_some() || env("STY").is_some() {
        return None;
    }
    let term = env("TERM").unwrap_or_default();
    let program = env("TERM_PROGRAM").unwrap_or_default();
    if env("KITTY_WINDOW_ID").is_some()
        || term == "xterm-kitty"
        || term == "xterm-ghostty"
        || program == "ghostty"
    {
        return Some(Protocol::Kitty);
    }
    if program == "WezTerm" || program == "iTerm.app" || env("ITERM_SESSION_ID").is_some() {
        return Some(Protocol::Iterm2);
    }
    None
}

/// The escape sequences that draw `png`, at most `rows` cells tall.
pub fn inline_image(protocol: Protocol, png: &[u8], rows: u16) -> Vec<u8> {
    let b64 = STANDARD.encode(png);
    let mut out = Vec::new();
    match protocol {
        Protocol::Kitty => {
            // PNG payload (f=100), transmitted and shown (a=T), in 4 KiB chunks.
            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
            for (i, chunk) in chunks.iter().enumerate() {
                let more = u8::from(i + 1 < chunks.len());
                if i == 0 {
                    out.extend_from_slice(
                        format!("\x1b_Ga=T,f=100,r={rows},q=2,m={more};").as_bytes(),
                    );
                } else {
                    out.extend_from_slice(format!("\x1b_Gm={more};").as_bytes());
                }
                out.extend_from_slice(chunk);
                out.extend_from_slice(b"\x1b\\");
            }
        }
        Protocol::Iterm2 => {
            out.extend_from_slice(
                format!(
                    "\x1b]1337;File=inline=1;size={};height={rows};preserveAspectRatio=1:",
                    png.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(b64.as_bytes());
            out.push(0x07);
        }
    }
    out.push(b'\n');
    out
}

/// Draw `png` on stdout when the terminal can show it; false when it cannot
/// (nothing is written then).
pub fn show_inline(png: &[u8]) -> Result<bool> {
    if !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        return Ok(false);
    }
    let Some(protocol) = detect(&|k| std::env::var(k).ok()) else {
        return Ok(false);
    };
    let rows = crossterm::terminal::size()
        .map(|(_, r)| r.saturating_sub(3).max(8))
        .unwrap_or(30);
    let mut out = std::io::stdout().lock();
    out.write_all(&inline_image(protocol, png, rows))?;
    out.flush()?;
    Ok(true)
}

/// The command that puts a PNG on the clipboard: `wl-copy` under Wayland,
/// else `xclip` under X11.
pub fn clipboard_command(
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<(&'static str, Vec<&'static str>)> {
    if env("WAYLAND_DISPLAY").is_some() {
        return Some(("wl-copy", vec!["--type", "image/png"]));
    }
    if env("DISPLAY").is_some() {
        return Some(("xclip", vec!["-selection", "clipboard", "-t", "image/png"]));
    }
    None
}

/// Put `png` on the clipboard.
pub async fn copy_to_clipboard(png: &[u8]) -> Result<&'static str> {
    use tokio::io::AsyncWriteExt;
    let Some((program, args)) = clipboard_command(&|k| std::env::var(k).ok()) else {
        bail!("no clipboard: neither WAYLAND_DISPLAY nor DISPLAY is set");
    };
    let mut child = tokio::process::Command::new(program)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("running {program} (is it installed?)"))?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    stdin.write_all(png).await?;
    drop(stdin);
    // xclip stays around to serve the selection: do not wait for it.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    if let Ok(Some(status)) = child.try_wait() {
        anyhow::ensure!(status.success(), "{program} failed ({status})");
    }
    Ok(program)
}

/// Open `path` in the default viewer (`xdg-open`, `open` on macOS).
pub fn open_file(path: &std::path::Path) -> Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("running {opener}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn detects_terminals() {
        assert_eq!(
            detect(&env(&[("KITTY_WINDOW_ID", "1")])),
            Some(Protocol::Kitty)
        );
        assert_eq!(
            detect(&env(&[("TERM", "xterm-ghostty")])),
            Some(Protocol::Kitty)
        );
        assert_eq!(
            detect(&env(&[("TERM_PROGRAM", "WezTerm")])),
            Some(Protocol::Iterm2)
        );
        assert_eq!(detect(&env(&[("TERM", "xterm-256color")])), None);
    }

    #[test]
    fn tmux_needs_an_opt_in() {
        let kitty_in_tmux = [("KITTY_WINDOW_ID", "1"), ("TMUX", "/tmp/x")];
        assert_eq!(detect(&env(&kitty_in_tmux)), None);
        let forced = [("TMUX", "/tmp/x"), ("ADBHUB_IMAGE_PROTOCOL", "kitty")];
        assert_eq!(detect(&env(&forced)), Some(Protocol::Kitty));
        let off = [("KITTY_WINDOW_ID", "1"), ("ADBHUB_IMAGE_PROTOCOL", "none")];
        assert_eq!(detect(&env(&off)), None);
    }

    #[test]
    fn kitty_chunks_big_images() {
        let png = vec![7u8; 10_000];
        let out = String::from_utf8(inline_image(Protocol::Kitty, &png, 20)).unwrap();
        assert!(out.starts_with("\x1b_Ga=T,f=100,r=20,q=2,m=1;"));
        assert!(out.contains("\x1b_Gm=1;"));
        assert!(out.contains("\x1b_Gm=0;"));
        assert_eq!(out.matches("\x1b_G").count(), out.matches("\x1b\\").count());
        let small = String::from_utf8(inline_image(Protocol::Kitty, b"abc", 5)).unwrap();
        assert!(small.contains("m=0;YWJj\x1b\\"));
    }

    #[test]
    fn iterm2_carries_the_size() {
        let out = String::from_utf8(inline_image(Protocol::Iterm2, b"abc", 9)).unwrap();
        assert!(out.starts_with("\x1b]1337;File=inline=1;size=3;height=9;"));
        assert!(out.contains(":YWJj\x07"));
    }

    #[test]
    fn picks_a_clipboard_tool() {
        assert_eq!(
            clipboard_command(&env(&[("WAYLAND_DISPLAY", "wayland-1"), ("DISPLAY", ":0")]))
                .map(|c| c.0),
            Some("wl-copy")
        );
        assert_eq!(
            clipboard_command(&env(&[("DISPLAY", ":0")])).map(|c| c.0),
            Some("xclip")
        );
        assert_eq!(clipboard_command(&env(&[])), None);
    }
}
