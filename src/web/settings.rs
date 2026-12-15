//! Android settings administration: a curated list of "quick settings" and a
//! raw `settings` browser/editor, all through `adb shell` as the shell user.
//!
//! Nothing from the client is ever run as a command: quick settings map to a
//! fixed whitelist, and raw keys and namespaces are validated strictly. Values
//! are single-quote escaped before they reach the device shell.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::AppState;
use crate::adb::AdbDevice;

const NAMESPACES: [&str; 3] = ["system", "secure", "global"];
const MAX_VALUE_LEN: usize = 8192;
const RC_MARKER: &str = "__adbhub_rc=";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/devices/{id}/settings/quick",
            get(quick_get).post(quick_set),
        )
        .route("/api/devices/{id}/settings/{ns}", get(raw_list))
        .route(
            "/api/devices/{id}/settings/{ns}/{key}",
            axum::routing::put(raw_put).delete(raw_delete),
        )
}

// --- Validation and quoting ---------------------------------------------------

fn valid_ns(ns: &str) -> bool {
    NAMESPACES.contains(&ns)
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-')
}

/// `^[A-Za-z0-9_.:-]+$`, and not starting with `-` (it would parse as an option).
fn valid_key(key: &str) -> bool {
    !key.is_empty() && !key.starts_with('-') && key.len() <= 256 && key.chars().all(is_key_char)
}

fn valid_value(value: &str) -> bool {
    value.len() <= MAX_VALUE_LEN && !value.contains('\0')
}

/// Quotes `s` for a POSIX shell using single quotes.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

// --- Raw settings --------------------------------------------------------------

#[derive(Debug, PartialEq, Eq, Serialize)]
struct RawEntry {
    key: String,
    value: String,
}

/// Parses `settings list <ns>` output (`key=value` per line). Values may span
/// several lines: a line that does not start with `key=` continues the
/// previous value.
fn parse_settings_list(out: &str) -> Vec<RawEntry> {
    let mut entries: Vec<RawEntry> = Vec::new();
    for line in out.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match line.split_once('=') {
            Some((key, value)) if valid_key(key) => entries.push(RawEntry {
                key: key.to_owned(),
                value: value.to_owned(),
            }),
            _ => {
                if let Some(last) = entries.last_mut() {
                    last.value.push('\n');
                    last.value.push_str(line);
                }
            }
        }
    }
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    entries
}

/// Splits the output of a command run with a trailing `echo __adbhub_rc=$?`.
fn split_rc(out: &str) -> (Option<i32>, String) {
    match out.rfind(RC_MARKER) {
        Some(pos) => {
            let rc = out[pos + RC_MARKER.len()..].trim().parse().ok();
            (rc, out[..pos].trim().to_owned())
        }
        None => (None, out.trim().to_owned()),
    }
}

/// Runs `cmd` (stderr merged) and reports failure as the command's own output.
async fn run_checked(state: &AppState, dev: &AdbDevice, cmd: &str) -> Result<String, ApiError> {
    let out = state
        .registry
        .adb_for(dev)
        .shell(&dev.serial, &format!("{cmd} 2>&1; echo {RC_MARKER}$?"))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let (rc, text) = split_rc(&out);
    if rc.is_some_and(|rc| rc != 0) || text.contains("Exception") {
        let msg = if text.is_empty() {
            format!("command failed (exit {})", rc.unwrap_or(-1))
        } else {
            text
        };
        return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, msg));
    }
    Ok(text)
}

// --- Quick settings ------------------------------------------------------------

#[derive(Clone, Copy)]
enum Kind {
    Toggle,
    Range {
        min: i64,
        max: i64,
    },
    Select(&'static [(&'static str, &'static str)]),
    /// Shown but not changeable (none at the moment).
    #[allow(dead_code)]
    ReadOnly,
}

#[derive(Clone, Copy)]
enum Write {
    /// `settings put <ns> <key> <value>`
    Put(&'static str, &'static str),
    /// A fixed command per toggle state.
    Toggle { on: &'static str, off: &'static str },
    /// A fixed command prefix; the validated value is appended.
    Arg(&'static str),
    /// For read-only items (none at the moment).
    #[allow(dead_code)]
    None,
}

/// How the raw output of the read command becomes the item's value.
#[derive(Clone, Copy)]
enum Norm {
    /// Trimmed output; `null` means unset.
    Plain,
    /// `0` or unset is `0`, anything else `1`.
    NonZero,
    /// Last word of the output (`Night mode: yes`).
    LastWord,
    /// `volume is 7 in range [0..15]`
    Volume,
}

struct Quick {
    key: &'static str,
    label: &'static str,
    group: &'static str,
    hint: &'static str,
    kind: Kind,
    read: &'static str,
    norm: Norm,
    write: Write,
}

const ANIM_SCALES: &[(&str, &str)] = &[
    ("0", "Off"),
    ("0.5", "0.5x"),
    ("1", "1x"),
    ("1.5", "1.5x"),
    ("2", "2x"),
    ("5", "5x"),
    ("10", "10x"),
];

const QUICK: &[Quick] = &[
    // Display
    Quick {
        key: "brightness_auto",
        label: "Adaptive brightness",
        group: "Display",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get system screen_brightness_mode",
        norm: Norm::NonZero,
        write: Write::Put("system", "screen_brightness_mode"),
    },
    Quick {
        key: "brightness",
        label: "Brightness",
        group: "Display",
        hint: "0 to 255; ignored while adaptive brightness is on",
        kind: Kind::Range { min: 0, max: 255 },
        read: "settings get system screen_brightness",
        norm: Norm::Plain,
        write: Write::Put("system", "screen_brightness"),
    },
    Quick {
        key: "screen_timeout",
        label: "Screen timeout",
        group: "Display",
        hint: "",
        kind: Kind::Select(&[
            ("15000", "15 seconds"),
            ("30000", "30 seconds"),
            ("60000", "1 minute"),
            ("120000", "2 minutes"),
            ("300000", "5 minutes"),
            ("600000", "10 minutes"),
            ("1800000", "30 minutes"),
        ]),
        read: "settings get system screen_off_timeout",
        norm: Norm::Plain,
        write: Write::Put("system", "screen_off_timeout"),
    },
    Quick {
        key: "stay_on",
        label: "Stay awake while charging",
        group: "Display",
        hint: "",
        kind: Kind::Select(&[
            ("0", "Never"),
            ("1", "AC"),
            ("2", "USB"),
            ("3", "AC and USB"),
            ("4", "Wireless"),
            ("7", "Any charger"),
        ]),
        read: "settings get global stay_on_while_plugged_in",
        norm: Norm::Plain,
        write: Write::Put("global", "stay_on_while_plugged_in"),
    },
    Quick {
        key: "dark_mode",
        label: "Dark mode",
        group: "Display",
        hint: "",
        kind: Kind::Select(&[("yes", "On"), ("no", "Off"), ("auto", "Auto")]),
        read: "cmd uimode night",
        norm: Norm::LastWord,
        write: Write::Arg("cmd uimode night"),
    },
    Quick {
        key: "font_scale",
        label: "Font size",
        group: "Display",
        hint: "",
        kind: Kind::Select(&[
            ("0.85", "Small"),
            ("1.0", "Default"),
            ("1.15", "Large"),
            ("1.3", "Larger"),
            ("1.5", "Largest"),
            ("2.0", "Huge"),
        ]),
        read: "settings get system font_scale",
        norm: Norm::Plain,
        write: Write::Put("system", "font_scale"),
    },
    Quick {
        key: "auto_rotate",
        label: "Auto-rotate",
        group: "Display",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get system accelerometer_rotation",
        norm: Norm::NonZero,
        write: Write::Put("system", "accelerometer_rotation"),
    },
    // Sound
    Quick {
        key: "media_volume",
        label: "Media volume",
        group: "Sound",
        hint: "",
        kind: Kind::Range { min: 0, max: 100 },
        read: "cmd media_session volume --stream 3 --get",
        norm: Norm::Volume,
        write: Write::Arg("cmd media_session volume --stream 3 --set"),
    },
    Quick {
        key: "dnd",
        label: "Do not disturb",
        group: "Sound",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get global zen_mode",
        norm: Norm::NonZero,
        write: Write::Toggle {
            on: "cmd notification set_dnd on",
            off: "cmd notification set_dnd off",
        },
    },
    // Connectivity
    Quick {
        key: "wifi",
        label: "Wi-Fi",
        group: "Connectivity",
        hint: "Turning this off over Wi-Fi ADB disconnects the device",
        kind: Kind::Toggle,
        read: "settings get global wifi_on",
        norm: Norm::NonZero,
        write: Write::Toggle {
            on: "svc wifi enable",
            off: "svc wifi disable",
        },
    },
    Quick {
        key: "bluetooth",
        label: "Bluetooth",
        group: "Connectivity",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get global bluetooth_on",
        norm: Norm::NonZero,
        write: Write::Toggle {
            on: "cmd bluetooth_manager enable",
            off: "cmd bluetooth_manager disable",
        },
    },
    Quick {
        key: "mobile_data",
        label: "Mobile data",
        group: "Connectivity",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get global mobile_data",
        norm: Norm::NonZero,
        write: Write::Toggle {
            on: "svc data enable",
            off: "svc data disable",
        },
    },
    Quick {
        key: "airplane",
        label: "Airplane mode",
        group: "Connectivity",
        hint: "Turning this on over Wi-Fi ADB disconnects the device",
        kind: Kind::Toggle,
        read: "settings get global airplane_mode_on",
        norm: Norm::NonZero,
        write: Write::Toggle {
            on: "cmd connectivity airplane-mode enable",
            off: "cmd connectivity airplane-mode disable",
        },
    },
    Quick {
        key: "location",
        label: "Location",
        group: "Connectivity",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get secure location_mode",
        norm: Norm::NonZero,
        write: Write::Toggle {
            on: "cmd location set-location-enabled true",
            off: "cmd location set-location-enabled false",
        },
    },
    Quick {
        key: "adb_wifi",
        label: "ADB over Wi-Fi",
        group: "Connectivity",
        hint: "Wireless debugging (Android 11+)",
        kind: Kind::Toggle,
        read: "settings get global adb_wifi_enabled",
        norm: Norm::NonZero,
        write: Write::Put("global", "adb_wifi_enabled"),
    },
    // Developer
    Quick {
        key: "show_touches",
        label: "Show touches",
        group: "Developer",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get system show_touches",
        norm: Norm::NonZero,
        write: Write::Put("system", "show_touches"),
    },
    Quick {
        key: "pointer_location",
        label: "Pointer location",
        group: "Developer",
        hint: "",
        kind: Kind::Toggle,
        read: "settings get system pointer_location",
        norm: Norm::NonZero,
        write: Write::Put("system", "pointer_location"),
    },
    Quick {
        key: "window_animation_scale",
        label: "Window animation scale",
        group: "Developer",
        hint: "",
        kind: Kind::Select(ANIM_SCALES),
        read: "settings get global window_animation_scale",
        norm: Norm::Plain,
        write: Write::Put("global", "window_animation_scale"),
    },
    Quick {
        key: "transition_animation_scale",
        label: "Transition animation scale",
        group: "Developer",
        hint: "",
        kind: Kind::Select(ANIM_SCALES),
        read: "settings get global transition_animation_scale",
        norm: Norm::Plain,
        write: Write::Put("global", "transition_animation_scale"),
    },
    Quick {
        key: "animator_duration_scale",
        label: "Animator duration scale",
        group: "Developer",
        hint: "",
        kind: Kind::Select(ANIM_SCALES),
        read: "settings get global animator_duration_scale",
        norm: Norm::Plain,
        write: Write::Put("global", "animator_duration_scale"),
    },
];

/// One shell script that reads every quick setting: `key<TAB>output` lines.
fn quick_read_script() -> String {
    QUICK
        .iter()
        .map(|q| {
            format!(
                "printf '%s\\t%s\\n' {} \"$({} 2>&1 | tr '\\n' ' ')\"",
                shell_quote(q.key),
                q.read
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn parse_quick_output(out: &str) -> HashMap<&str, &str> {
    out.lines().filter_map(|l| l.split_once('\t')).collect()
}

#[derive(Debug, PartialEq, Eq)]
struct Parsed {
    value: Option<String>,
    max: Option<i64>,
}

fn parse_volume(raw: &str) -> Option<Parsed> {
    let rest = raw.split("volume is ").nth(1)?;
    let value = rest.split_whitespace().next()?.parse::<i64>().ok()?;
    let max = rest
        .split_once("..")
        .and_then(|(_, r)| r.trim_end().trim_end_matches(']').split(']').next())
        .and_then(|m| m.trim().parse::<i64>().ok());
    Some(Parsed {
        value: Some(value.to_string()),
        max,
    })
}

/// Turns raw read output into a value, or an error text when the output is not
/// a value.
fn parse_read(norm: Norm, raw: &str) -> Result<Parsed, String> {
    let raw = raw.trim();
    if raw.contains("Exception") || raw.contains("Error") || raw.contains("not found") {
        return Err(raw.to_owned());
    }
    let unset = raw.is_empty() || raw == "null";
    let plain = |v: String| Parsed {
        value: Some(v),
        max: None,
    };
    match norm {
        Norm::Plain if unset => Ok(Parsed {
            value: None,
            max: None,
        }),
        Norm::Plain => Ok(plain(raw.to_owned())),
        Norm::NonZero => Ok(plain(
            if unset || raw == "0" { "0" } else { "1" }.to_owned(),
        )),
        Norm::LastWord => raw
            .split_whitespace()
            .last()
            .map(|w| plain(w.to_owned()))
            .ok_or_else(|| "no output".to_owned()),
        Norm::Volume => parse_volume(raw).ok_or_else(|| raw.to_owned()),
    }
}

#[derive(Serialize)]
struct QuickItem {
    key: &'static str,
    label: &'static str,
    group: &'static str,
    hint: &'static str,
    kind: &'static str,
    value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<Vec<serde_json::Value>>,
}

fn build_item(q: &Quick, raw: Option<&str>) -> QuickItem {
    let parsed = match raw {
        Some(raw) => parse_read(q.norm, raw),
        None => Err("no output".to_owned()),
    };
    let (value, error, dyn_max) = match parsed {
        Ok(p) => (p.value, None, p.max),
        Err(e) => (None, Some(e), None),
    };
    let (kind, min, max, options) = match q.kind {
        Kind::Toggle => ("toggle", None, None, None),
        Kind::ReadOnly => ("readonly", None, None, None),
        Kind::Range { min, max } => ("range", Some(min), Some(dyn_max.unwrap_or(max)), None),
        Kind::Select(opts) => (
            "select",
            None,
            None,
            Some(
                opts.iter()
                    .map(|(v, l)| json!({ "value": v, "label": l }))
                    .collect(),
            ),
        ),
    };
    QuickItem {
        key: q.key,
        label: q.label,
        group: q.group,
        hint: q.hint,
        kind,
        value,
        error,
        min,
        max,
        options,
    }
}

fn find_quick(key: &str) -> Option<&'static Quick> {
    QUICK.iter().find(|q| q.key == key)
}

/// Validates `value` for `q` and builds the fixed command that applies it.
fn build_write_cmd(q: &Quick, value: &str) -> Result<String, String> {
    let checked = match q.kind {
        Kind::ReadOnly => return Err(format!("{} is read-only", q.label)),
        Kind::Toggle => match value {
            "0" | "1" => value.to_owned(),
            _ => return Err("toggle value must be 0 or 1".to_owned()),
        },
        Kind::Range { min, max } => match value.parse::<i64>() {
            Ok(n) if (min..=max).contains(&n) => n.to_string(),
            _ => return Err(format!("value must be an integer from {min} to {max}")),
        },
        Kind::Select(opts) => match opts.iter().find(|(v, _)| *v == value) {
            Some((v, _)) => (*v).to_owned(),
            None => return Err("value is not one of the allowed options".to_owned()),
        },
    };
    match q.write {
        Write::None => Err(format!("{} cannot be changed", q.label)),
        Write::Put(ns, key) => Ok(format!("settings put {ns} {key} {}", shell_quote(&checked))),
        Write::Toggle { on, off } => Ok(if checked == "1" { on } else { off }.to_owned()),
        Write::Arg(prefix) => Ok(format!("{prefix} {}", shell_quote(&checked))),
    }
}

// --- Handlers --------------------------------------------------------------------

struct ApiError(StatusCode, String);

impl ApiError {
    fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self(status, msg.into())
    }

    fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

async fn device_of(state: &AppState, id: &str) -> Result<AdbDevice, ApiError> {
    state
        .registry
        .resolve(id)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e.to_string()))
}

fn check_ns(ns: &str) -> Result<(), ApiError> {
    if valid_ns(ns) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "namespace must be system, secure or global",
        ))
    }
}

fn check_key(key: &str) -> Result<(), ApiError> {
    if valid_key(key) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "invalid key (allowed: letters, digits and _ . : -)",
        ))
    }
}

fn check_value(value: &str) -> Result<(), ApiError> {
    if valid_value(value) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "invalid value (too long or contains NUL)",
        ))
    }
}

async fn read_quick(state: &AppState, dev: &AdbDevice) -> Result<String, ApiError> {
    state
        .registry
        .adb_for(dev)
        .shell(&dev.serial, &quick_read_script())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

async fn quick_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let dev = device_of(&state, &id).await?;
    let out = read_quick(&state, &dev).await?;
    let raw = parse_quick_output(&out);
    let items: Vec<QuickItem> = QUICK
        .iter()
        .map(|q| build_item(q, raw.get(q.key).copied()))
        .collect();
    Ok(Json(items).into_response())
}

/// A JSON string, number or bool, as the text that goes to the device.
fn value_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(if *b { "1" } else { "0" }.to_owned()),
        _ => None,
    }
}

#[derive(Deserialize)]
struct QuickSet {
    key: String,
    value: serde_json::Value,
}

async fn quick_set(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<QuickSet>,
) -> Result<Response, ApiError> {
    let q = find_quick(&body.key)
        .ok_or_else(|| ApiError::bad_request(format!("unknown setting {}", body.key)))?;
    let value = value_text(&body.value).ok_or_else(|| ApiError::bad_request("invalid value"))?;
    let cmd = build_write_cmd(q, &value).map_err(ApiError::bad_request)?;
    let dev = device_of(&state, &id).await?;
    let output = run_checked(&state, &dev, &cmd).await?;
    let out = read_quick(&state, &dev).await?;
    let item = build_item(q, parse_quick_output(&out).get(q.key).copied());
    Ok(Json(json!({ "ok": true, "output": output, "item": item })).into_response())
}

async fn raw_list(
    State(state): State<Arc<AppState>>,
    Path((id, ns)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    check_ns(&ns)?;
    let dev = device_of(&state, &id).await?;
    let out = run_checked(&state, &dev, &format!("settings list {ns}")).await?;
    Ok(Json(parse_settings_list(&out)).into_response())
}

#[derive(Deserialize)]
struct RawPut {
    value: String,
}

async fn raw_put(
    State(state): State<Arc<AppState>>,
    Path((id, ns, key)): Path<(String, String, String)>,
    Json(body): Json<RawPut>,
) -> Result<Response, ApiError> {
    check_ns(&ns)?;
    check_key(&key)?;
    check_value(&body.value)?;
    let dev = device_of(&state, &id).await?;
    let cmd = format!("settings put {ns} {key} {}", shell_quote(&body.value));
    let output = run_checked(&state, &dev, &cmd).await?;
    Ok(Json(json!({ "ok": true, "output": output })).into_response())
}

async fn raw_delete(
    State(state): State<Arc<AppState>>,
    Path((id, ns, key)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    check_ns(&ns)?;
    check_key(&key)?;
    let dev = device_of(&state, &id).await?;
    let output = run_checked(&state, &dev, &format!("settings delete {ns} {key}")).await?;
    Ok(Json(json!({ "ok": true, "output": output })).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces() {
        assert!(valid_ns("system") && valid_ns("secure") && valid_ns("global"));
        assert!(!valid_ns("") && !valid_ns("System") && !valid_ns("system; id"));
    }

    #[test]
    fn keys() {
        assert!(valid_key("screen_brightness"));
        assert!(valid_key("a.b:c-d_9"));
        assert!(!valid_key(""));
        assert!(!valid_key("-x"));
        assert!(!valid_key("a b"));
        assert!(!valid_key("a;b"));
        assert!(!valid_key("a$(id)"));
        assert!(!valid_key("a\nb"));
        assert!(!valid_key(&"a".repeat(300)));
    }

    #[test]
    fn values() {
        assert!(valid_value("anything 'goes' $HOME"));
        assert!(!valid_value("nul\0byte"));
        assert!(!valid_value(&"x".repeat(MAX_VALUE_LEN + 1)));
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("abc"), "'abc'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("$(id); `x`"), "'$(id); `x`'");
        assert_eq!(shell_quote("'"), r"''\'''");
    }

    #[test]
    fn list_parsing() {
        let out = "b_key=2\na_key=hello=world\nempty=\nmulti=line1\nline2\n\nlast=x\n";
        let e = parse_settings_list(out);
        let kv: Vec<(&str, &str)> = e
            .iter()
            .map(|e| (e.key.as_str(), e.value.as_str()))
            .collect();
        assert_eq!(
            kv,
            vec![
                ("a_key", "hello=world"),
                ("b_key", "2"),
                ("empty", ""),
                ("last", "x"),
                ("multi", "line1\nline2\n"),
            ]
        );
        assert!(parse_settings_list("").is_empty());
    }

    #[test]
    fn rc_split() {
        assert_eq!(split_rc("ok\n__adbhub_rc=0\n"), (Some(0), "ok".to_owned()));
        assert_eq!(
            split_rc("boom\n__adbhub_rc=255\n"),
            (Some(255), "boom".to_owned())
        );
        assert_eq!(split_rc("plain"), (None, "plain".to_owned()));
    }

    #[test]
    fn read_parsing() {
        let p = |n, r| parse_read(n, r).map(|p| p.value);
        assert_eq!(p(Norm::Plain, "123 "), Ok(Some("123".into())));
        assert_eq!(p(Norm::Plain, "null"), Ok(None));
        assert_eq!(p(Norm::NonZero, "null"), Ok(Some("0".into())));
        assert_eq!(p(Norm::NonZero, "2"), Ok(Some("1".into())));
        assert_eq!(
            p(Norm::LastWord, "Night mode: auto "),
            Ok(Some("auto".into()))
        );
        assert!(parse_read(Norm::Plain, "Exception occurred").is_err());
        assert_eq!(
            parse_read(Norm::Volume, "volume is 7 in range [0..15] "),
            Ok(Parsed {
                value: Some("7".into()),
                max: Some(15)
            })
        );
        assert!(parse_read(Norm::Volume, "garbage").is_err());
    }

    #[test]
    fn quick_output() {
        let m = parse_quick_output("wifi\t1 \nbrightness\t null\nnoise\n");
        assert_eq!(m.get("wifi"), Some(&"1 "));
        assert_eq!(m.get("brightness"), Some(&" null"));
        assert!(!m.contains_key("noise"));
    }

    #[test]
    fn quick_table_is_consistent() {
        let mut seen = std::collections::HashSet::new();
        for q in QUICK {
            assert!(seen.insert(q.key), "duplicate {}", q.key);
            assert!(!q.read.contains('\''), "read of {} has a quote", q.key);
            // Every default option must itself pass validation.
            if let Kind::Select(opts) = q.kind {
                for (v, _) in opts {
                    assert!(build_write_cmd(q, v).is_ok(), "{} option {v}", q.key);
                }
            }
        }
        assert!(quick_read_script().contains("settings get system screen_brightness"));
    }

    #[test]
    fn write_commands() {
        let wifi = find_quick("wifi").unwrap();
        assert_eq!(build_write_cmd(wifi, "1").unwrap(), "svc wifi enable");
        assert_eq!(build_write_cmd(wifi, "0").unwrap(), "svc wifi disable");
        assert!(build_write_cmd(wifi, "2").is_err());
        assert!(build_write_cmd(wifi, "1; reboot").is_err());

        let b = find_quick("brightness").unwrap();
        assert_eq!(
            build_write_cmd(b, "128").unwrap(),
            "settings put system screen_brightness '128'"
        );
        assert!(build_write_cmd(b, "256").is_err());
        assert!(build_write_cmd(b, "-1").is_err());
        assert!(build_write_cmd(b, "1;id").is_err());

        let dark = find_quick("dark_mode").unwrap();
        assert_eq!(
            build_write_cmd(dark, "auto").unwrap(),
            "cmd uimode night 'auto'"
        );
        assert!(build_write_cmd(dark, "maybe").is_err());

        assert_eq!(
            build_write_cmd(find_quick("adb_wifi").unwrap(), "1").unwrap(),
            "settings put global adb_wifi_enabled '1'"
        );
        assert!(find_quick("rm -rf /").is_none());
    }

    #[test]
    fn json_values() {
        assert_eq!(value_text(&json!("a")), Some("a".into()));
        assert_eq!(value_text(&json!(5)), Some("5".into()));
        assert_eq!(value_text(&json!(true)), Some("1".into()));
        assert_eq!(value_text(&json!(null)), None);
        assert_eq!(value_text(&json!([1])), None);
    }
}
