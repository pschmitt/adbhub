//! The JSON shapes of the scan API, shared by the server and its clients (CLI, TUI).

use serde::{Deserialize, Serialize};

use super::scanner::{Progress, ScanOpts};
use super::store::{Row, Status};

/// The latest results of one host and what it can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostView {
    /// The name results are kept under (this host's own, or a node's).
    pub host: String,
    /// The host the hub runs on.
    pub local: bool,
    /// A node is connected (always true for the hub's own host).
    pub online: bool,
    pub scanned_at: Option<u64>,
    pub scanning: bool,
    pub results: Vec<Row>,
}

/// `GET /api/scan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overview {
    pub enabled: bool,
    pub hosts: Vec<HostView>,
    /// Results across all hosts that are neither known nor dismissed.
    pub new: usize,
}

impl Overview {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            hosts: Vec::new(),
            new: 0,
        }
    }

    pub fn host(&self, name: &str) -> Option<&HostView> {
        self.hosts.iter().find(|h| h.host == name)
    }
}

/// The `result` event of `POST /api/scan` (and the body of the node socket's answer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub host: String,
    pub scanned_at: u64,
    pub results: Vec<Row>,
    #[serde(default)]
    pub problems: Vec<String>,
    /// How many results are new.
    pub new: usize,
}

impl Outcome {
    pub fn new_count(results: &[Row]) -> usize {
        results.iter().filter(|r| r.status == Status::New).count()
    }
}

/// `POST /api/scan`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanRequest {
    /// The host to scan from: a node's name, the hub's hostname or `local`. Default: the hub.
    #[serde(default)]
    pub host: Option<String>,
    #[serde(flatten)]
    pub opts: ScanOpts,
}

/// `POST /api/scan/dismiss` and `/api/scan/connect`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetRequest {
    #[serde(default)]
    pub host: Option<String>,
    pub target: String,
    /// Bring a dismissed result back.
    #[serde(default)]
    pub undo: bool,
}

/// One event of the `POST /api/scan` stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    Progress(Progress),
    Result(Outcome),
    Error(String),
}

impl ScanEvent {
    /// The SSE event name and its JSON data.
    pub fn sse(&self) -> (&'static str, String) {
        let (name, json) = match self {
            Self::Progress(p) => ("progress", serde_json::to_string(p)),
            Self::Result(o) => ("result", serde_json::to_string(o)),
            Self::Error(e) => (
                "error",
                serde_json::to_string(&serde_json::json!({ "error": e })),
            ),
        };
        (name, json.unwrap_or_default())
    }

    /// Read one SSE event (`done` and unknown ones give `None`).
    pub fn from_sse(name: &str, data: &str) -> Option<Self> {
        match name {
            "progress" => serde_json::from_str(data).ok().map(Self::Progress),
            "result" => serde_json::from_str(data).ok().map(Self::Result),
            "error" => Some(Self::Error(
                serde_json::from_str::<serde_json::Value>(data)
                    .ok()
                    .and_then(|v| v["error"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| data.to_owned()),
            )),
            _ => None,
        }
    }
}

/// `ip:port` as the scan results spell it (IPv4 only).
pub fn valid_target(target: &str) -> bool {
    target.parse::<std::net::SocketAddrV4>().is_ok()
}

/// `devices.<id>.connect = [ "ip:port" ];`, to paste into the Nix configuration.
pub fn nix_snippet(device: &str, target: &str) -> String {
    format!("devices.{device}.connect = [ \"{target}\" ];")
}

/// A name usable as a Nix attribute and device id: lowercase letters, digits, `-`, `_`.
pub fn suggest_device_id(title: &str) -> String {
    let id: String = title
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let id = id
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if id.is_empty() {
        "device".to_owned()
    } else {
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_ipv4_socket_addresses() {
        assert!(valid_target("192.168.1.5:5555"));
        assert!(!valid_target("192.168.1.5"));
        assert!(!valid_target("host:5555"));
        assert!(!valid_target("192.168.1.5:5555; rm -rf"));
    }

    #[test]
    fn snippet_and_id_suggestions() {
        assert_eq!(
            nix_snippet("pixel-4a", "10.0.0.2:5555"),
            "devices.pixel-4a.connect = [ \"10.0.0.2:5555\" ];"
        );
        assert_eq!(suggest_device_id("Pixel 4a (XL)"), "pixel-4a-xl");
        assert_eq!(suggest_device_id("  "), "device");
    }

    #[test]
    fn requests_flatten_the_options() {
        let req: ScanRequest =
            serde_json::from_str(r#"{"host":"gk4","subnets":["10.0.0.0/24"],"ports":[5555,5556]}"#)
                .unwrap();
        assert_eq!(req.host.as_deref(), Some("gk4"));
        assert_eq!(req.opts.ports, [5555, 5556]);
        let empty: ScanRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, ScanRequest::default());
    }

    #[test]
    fn events_round_trip_over_sse() {
        let p = ScanEvent::Progress(Progress {
            phase: "probe".into(),
            done: 3,
            total: 10,
            found: 1,
        });
        let (name, data) = p.sse();
        assert_eq!(name, "progress");
        assert_eq!(ScanEvent::from_sse(name, &data), Some(p));
        let (name, data) = ScanEvent::Error("boom".into()).sse();
        assert_eq!(
            ScanEvent::from_sse(name, &data),
            Some(ScanEvent::Error("boom".into()))
        );
        assert_eq!(ScanEvent::from_sse("done", "{}"), None);
    }
}
