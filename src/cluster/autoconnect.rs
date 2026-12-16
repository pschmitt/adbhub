//! Node side: keep the hub's devices `adb connect`-ed on the local adb server.
//!
//! With `cluster.hub.auto_connect`, every configured hub device the node may reach
//! that is online and not attached to this node's own adb server gets its loopback
//! relay (the one `adbhub connect` uses, so one transport is shared) and is
//! connected as `127.0.0.1:<port>`; plain `adb -s 127.0.0.1:55558 shell` then works.
//! A device that goes away or gets plugged into this host is disconnected again.
//! The loop only looks at the hub now and then: an unreachable hub changes nothing.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tracing::{debug, info, warn};

use super::node::Shared;
use crate::adb::{AdbClient, AdbDevice, DeviceView};
use crate::connect::local_serial;

/// How often the hub's device list and the local adb server are compared.
pub const INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Connect { id: String, target: String },
    Disconnect { id: String, target: String },
}

/// The hub devices to reach over a relay: configured, online, and not attached to
/// the local adb server (a device plugged into this host is used where it is).
/// Devices with `confirm.connect` are never connected behind the user's back.
pub fn remote_candidates<'a>(devices: &'a [DeviceView], locals: &[AdbDevice]) -> Vec<&'a str> {
    devices
        .iter()
        .filter(|d| {
            d.configured
                && d.online
                && !d.confirm.connect
                && local_serial(d, devices, locals).is_none()
        })
        .map(|d| d.id.as_str())
        .collect()
}

/// What to do so that exactly the `desired` devices (ID to `host:port` target) are
/// connected: `managed` is what this loop connected before, `online` the serials the
/// local adb server lists as usable. Disconnects come first.
pub fn reconcile(
    desired: &BTreeMap<String, String>,
    managed: &BTreeMap<String, String>,
    online: &HashSet<String>,
) -> Vec<Action> {
    let mut actions = Vec::new();
    for (id, target) in managed {
        if desired.get(id) != Some(target) {
            actions.push(Action::Disconnect {
                id: id.clone(),
                target: target.clone(),
            });
        }
    }
    for (id, target) in desired {
        if !online.contains(target) {
            actions.push(Action::Connect {
                id: id.clone(),
                target: target.clone(),
            });
        }
    }
    actions
}

async fn tick(
    node: &Arc<Shared>,
    adb: &AdbClient,
    managed: &mut BTreeMap<String, String>,
) -> Result<()> {
    let views: Vec<DeviceView> = serde_json::from_str(&node.devices_json().await?)
        .context("decoding the hub's device list")?;
    let locals = adb.list_devices().await?;
    let mut desired = BTreeMap::new();
    for id in remote_candidates(&views, &locals) {
        match node.relay_port(id).await {
            Ok(port) => {
                desired.insert(id.to_owned(), format!("127.0.0.1:{port}"));
            }
            Err(err) => warn!(device = %id, "relay for auto-connect failed: {err:#}"),
        }
    }
    let online: HashSet<String> = locals
        .iter()
        .filter(|d| d.is_online())
        .map(|d| d.serial.clone())
        .collect();
    let present: HashSet<&str> = locals.iter().map(|d| d.serial.as_str()).collect();
    // Adopt connections that survived a restart of the daemon.
    for (id, target) in &desired {
        if online.contains(target) {
            managed.insert(id.clone(), target.clone());
        }
    }
    for action in reconcile(&desired, managed, &online) {
        match action {
            Action::Disconnect { id, target } => {
                let _ = adb.disconnect(&target).await;
                managed.remove(&id);
                info!(device = %id, %target, "auto-connect: disconnected");
            }
            Action::Connect { id, target } => {
                if present.contains(target.as_str()) {
                    // Listed but not usable (offline, unauthorized): start over.
                    let _ = adb.disconnect(&target).await;
                }
                match adb.connect(&target).await {
                    Ok(reply) if reply.contains("connected to") => {
                        managed.insert(id.clone(), target.clone());
                        info!(device = %id, %target, "auto-connect: connected");
                    }
                    Ok(reply) => {
                        warn!(device = %id, %target, "auto-connect failed: {}", reply.trim())
                    }
                    Err(err) => warn!(device = %id, %target, "auto-connect failed: {err}"),
                }
            }
        }
    }
    Ok(())
}

/// Run the loop until the process ends.
pub async fn run(node: Arc<Shared>) {
    let adb = AdbClient::new(node.adb_addr());
    let mut managed = BTreeMap::new();
    loop {
        if let Err(err) = tick(&node, &adb, &mut managed).await {
            debug!("auto-connect pass skipped: {err:#}");
        }
        tokio::time::sleep(INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: &str, serial: &str, online: bool, configured: bool) -> DeviceView {
        serde_json::from_value(serde_json::json!({
            "id": id, "label": id, "configured": configured, "online": online,
            "serial": serial, "state": if online { "device" } else { "offline" },
            "transports": [], "form_factor": "phone", "connect_targets": [],
            "commands": [], "can_unlock": false, "usb_stuck": false,
        }))
        .unwrap()
    }

    fn local(serial: &str, state: &str) -> AdbDevice {
        AdbDevice {
            serial: serial.to_owned(),
            state: state.to_owned(),
            usb: None,
            product: None,
            model: None,
            device: None,
            transport_id: None,
            server: None,
        }
    }

    fn map(items: &[(&str, &str)]) -> BTreeMap<String, String> {
        items
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn candidates_are_online_configured_and_not_local() {
        let devices = vec![
            view("zf10", "ZF", true, true),
            view("px5", "PX", true, true),  // plugged into this host
            view("p11", "P1", false, true), // offline
            view("gk4-ABC", "ABC", true, false), // not configured
        ];
        let locals = vec![local("PX", "device"), local("127.0.0.1:55558", "device")];
        assert_eq!(remote_candidates(&devices, &locals), vec!["zf10"]);
        // The relay connection of a device does not make it "local".
        let devices = vec![view("zf10", "127.0.0.1:55558", true, true)];
        assert_eq!(remote_candidates(&devices, &locals), vec!["zf10"]);
    }

    #[test]
    fn confirm_devices_are_not_connected_automatically() {
        let mut p11 = view("p11", "P1", true, true);
        p11.confirm.connect = true;
        assert!(remote_candidates(&[p11], &[]).is_empty());
    }

    #[test]
    fn tvs_are_not_connected_automatically() {
        let mut tv = view("tv", "TV1", true, true);
        tv.form_factor = "tv".into();
        tv.confirm = crate::config::ConfirmSetting::default().resolve("tv");
        assert!(remote_candidates(&[tv.clone()], &[]).is_empty());
        // An explicit `confirm.connect = false` opts out.
        tv.confirm = crate::config::ConfirmSetting {
            connect: Some(false),
            unlock: None,
        }
        .resolve("tv");
        assert_eq!(remote_candidates(&[tv], &[]), vec!["tv"]);
    }

    #[test]
    fn reconcile_connects_missing_and_disconnects_gone() {
        let desired = map(&[("zf10", "127.0.0.1:55558"), ("px5", "127.0.0.1:55557")]);
        let managed = map(&[("px5", "127.0.0.1:55557"), ("p11", "127.0.0.1:55556")]);
        let online: HashSet<String> = ["127.0.0.1:55557".to_owned()].into();
        assert_eq!(
            reconcile(&desired, &managed, &online),
            vec![
                Action::Disconnect {
                    id: "p11".into(),
                    target: "127.0.0.1:55556".into()
                },
                Action::Connect {
                    id: "zf10".into(),
                    target: "127.0.0.1:55558".into()
                },
            ]
        );
    }

    #[test]
    fn reconcile_is_quiet_when_everything_matches() {
        let desired = map(&[("zf10", "127.0.0.1:55558")]);
        let online: HashSet<String> = ["127.0.0.1:55558".to_owned()].into();
        assert!(reconcile(&desired, &desired, &online).is_empty());
        assert!(reconcile(&BTreeMap::new(), &BTreeMap::new(), &online).is_empty());
    }

    #[test]
    fn reconcile_reconnects_a_dead_transport() {
        // Managed and desired, but the adb server lost it (hub link was down).
        let desired = map(&[("zf10", "127.0.0.1:55558")]);
        assert_eq!(
            reconcile(&desired, &desired, &HashSet::new()),
            vec![Action::Connect {
                id: "zf10".into(),
                target: "127.0.0.1:55558".into()
            }]
        );
    }

    #[test]
    fn device_plugged_in_locally_is_disconnected() {
        // zf10 was relayed; now it is attached here, so it is no longer desired.
        let devices = vec![view("zf10", "ZF", true, true)];
        let locals = vec![local("ZF", "device"), local("127.0.0.1:55558", "device")];
        let desired: BTreeMap<String, String> = remote_candidates(&devices, &locals)
            .into_iter()
            .map(|id| (id.to_owned(), "127.0.0.1:55558".to_owned()))
            .collect();
        let managed = map(&[("zf10", "127.0.0.1:55558")]);
        let online: HashSet<String> = locals.iter().map(|d| d.serial.clone()).collect();
        assert_eq!(
            reconcile(&desired, &managed, &online),
            vec![Action::Disconnect {
                id: "zf10".into(),
                target: "127.0.0.1:55558".into()
            }]
        );
    }
}
