//! The Screen pane's live picture: console's scrcpy viewer, embedded.
//!
//! It streams the device's H.264 video over adb (its own scrcpy session, with
//! its own random id, so the web UI's stream is not affected) and draws it with
//! terminal graphics. When that cannot work (a terminal without graphics, no
//! scrcpy-server jar, an old device) the pane falls back to `screencap` and
//! says why.

use std::io::Write;

use base64::Engine;
use console_core::scrcpy::Options;
use console_core::viewer::Viewer;
use console_core::{VncEndpoint, VncSource};

use crate::connect::Session;
use crate::screenshot;

/// The longer side of the video: terminal graphics are cheaper to send small.
const MAX_SIZE: u16 = 1280;
const MAX_FPS: u16 = 30;

/// The scrcpy options for the device `serial` of this host's adb server. The
/// scrcpy-server jar and its version are the ones of the `scrcpy` in use (as for
/// screenshots); without them console-core looks in its own places.
pub async fn options(session: &Session, serial: &str) -> Options {
    let mut opts = Options::new(Some(serial.to_owned()));
    opts.adb_server = session.adb().addr().to_owned();
    if let Ok(server) = screenshot::local_server(&session.tools.scrcpy).await {
        opts.server_jar = Some(server.jar);
        opts.server_version = Some(server.version);
    }
    opts.max_size = Some(MAX_SIZE);
    opts.max_fps = Some(MAX_FPS);
    opts.clipboard = true;
    opts
}

/// A viewer for `opts`, without the console border (the pane has its own).
pub fn viewer(opts: Options) -> Viewer {
    let mut viewer = Viewer::new(VncEndpoint {
        source: VncSource::Scrcpy(opts),
        password: None,
        username: None,
        view_only: false,
        read_only: false,
        quality: None,
        compression: None,
        resize_remote: false,
        keymap: None,
    });
    viewer.set_chrome(false);
    viewer
}

/// Put `text` in the clipboard of terminals that allow OSC 52.
pub fn copy_to_terminal(text: &str) {
    let osc = format!(
        "\x1b]52;c;{}\x07",
        base64::engine::general_purpose::STANDARD.encode(text)
    );
    let mut out = std::io::stdout();
    let _ = out.write_all(osc.as_bytes());
    let _ = out.flush();
}
