//! `adbhub declaroid diff` / `apply`: the CLI side of the declaroid panel.
//! The plan always includes the apps `apply --enforce` would remove, and
//! `apply --enforce` shows them and asks before removing exactly those.

use std::io::IsTerminal;

use anyhow::Result;

use super::{DeclaroidEvent, Plan};
use crate::cli::HubClient;
use crate::connect::parse_yes;

/// Text of one plan: the changes apply makes, then the enforce set.
fn render_plan(plan: &Plan) -> String {
    let mut out = String::new();
    let mut section = |title: &str, rows: Vec<(String, String)>| {
        if rows.is_empty() {
            return;
        }
        out.push_str(&format!("{title} ({})\n", rows.len()));
        for (pkg, label) in rows {
            out.push_str(&format!("  {label}  {pkg}\n"));
        }
    };
    let by_action = |want: &str| -> Vec<(String, String)> {
        plan.apps
            .iter()
            .filter_map(|ev| match ev {
                DeclaroidEvent::App {
                    package,
                    label,
                    action: Some(a),
                    ..
                } if a == want => Some((
                    package.clone(),
                    label.clone().unwrap_or_else(|| package.clone()),
                )),
                _ => None,
            })
            .collect()
    };
    section("Install", by_action("install"));
    section("Update", by_action("update"));
    section(
        "Remove (marked for removal in the config)",
        by_action("remove"),
    );
    let enforce = plan.enforce_candidates();
    section(
        "Enforce would remove (not in the config; only `apply --enforce` removes them)",
        enforce,
    );
    if out.is_empty() {
        out.push_str("Nothing to change.\n");
    }
    let unchanged = by_action("keep").len();
    out.push_str(&format!("Unchanged: {unchanged}\n"));
    out
}

const NO_CONFIG_TEXT: &str = "No declaroid config targets this device. Add a devices/<name>.yaml leaf whose `device:` matches it and list it under `configs:` of the meta config.";

pub async fn diff_command(client: &HubClient, device: &str) -> Result<()> {
    let plan = client.declaroid_plan(device).await?;
    if plan.no_config {
        println!("{}", NO_CONFIG_TEXT);
        return Ok(());
    }
    if !plan.supported {
        // declaroid without --json: its own table, extras included.
        return client.declaroid_diff_text(device).await;
    }
    print!("{}", render_plan(&plan));
    anyhow::ensure!(plan.ok, "declaroid reported errors");
    Ok(())
}

async fn confirm(question: &str) -> Result<bool> {
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        anyhow::bail!("removing apps needs your confirmation: run it in a terminal or pass --yes");
    }
    eprint!("{question} [y/N] ");
    let line = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        line
    })
    .await?;
    Ok(parse_yes(&line))
}

pub async fn apply_command(
    client: &HubClient,
    device: &str,
    enforce: bool,
    yes: bool,
) -> Result<()> {
    if !enforce {
        return client.declaroid_apply(device, &[]).await;
    }
    let plan = client.declaroid_plan(device).await?;
    anyhow::ensure!(!plan.no_config, "{NO_CONFIG_TEXT}");
    anyhow::ensure!(
        plan.supported && plan.ok,
        "cannot preview what --enforce would remove (declaroid without --json, or the plan failed)"
    );
    let candidates = plan.enforce_candidates();
    if candidates.is_empty() {
        println!("Nothing to enforce: every app on the device is in the config.");
        return client.declaroid_apply(device, &[]).await;
    }
    println!(
        "Apply with enforce removes {} app(s) not in the config:",
        candidates.len()
    );
    for (pkg, label) in &candidates {
        println!("  {label}  {pkg}");
    }
    if !yes && !confirm(&format!("Uninstall these {} app(s)?", candidates.len())).await? {
        anyhow::bail!("not confirmed, nothing was changed");
    }
    let only: Vec<String> = candidates.into_iter().map(|(pkg, _)| pkg).collect();
    client.declaroid_apply(device, &only).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declaroid::parse_event_line;

    #[test]
    fn plan_text_lists_changes_and_the_enforce_set() {
        let mut plan = Plan::default();
        for line in [
            r#"{"event":"app","package":"com.new","label":"New","status":"missing","action":"install"}"#,
            r#"{"event":"app","package":"com.x","label":"X","status":"extra","action":"extra"}"#,
            r#"{"event":"app","package":"dev.pschmitt.adbhub.helper","status":"extra","action":"extra"}"#,
            r#"{"event":"app","package":"com.k","label":"K","status":"installed","action":"keep"}"#,
        ] {
            plan.absorb(parse_event_line(line).unwrap(), false);
        }
        let text = render_plan(&plan);
        assert!(text.contains("Install (1)\n  New  com.new"), "{text}");
        assert!(text.contains("Enforce would remove"), "{text}");
        assert!(text.contains("  X  com.x"), "{text}");
        assert!(!text.contains("adbhub.helper"), "{text}");
        assert!(text.contains("Unchanged: 1"), "{text}");
    }

    #[test]
    fn empty_plan_says_so() {
        assert!(render_plan(&Plan::default()).starts_with("Nothing to change."));
    }
}
