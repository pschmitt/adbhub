//! `adbhub declaroid diff` / `apply`: the CLI side of the declaroid panel.
//! The plan always includes the apps `apply --enforce` would remove, and
//! `apply --enforce` shows them and asks before removing exactly those.

use std::io::IsTerminal;

use anyhow::Result;

use super::{DeclaroidEvent, Plan};
use crate::cli::{ApplyRequest, HubClient};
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

/// `adbhub declaroid show DEVICE PKG`: what the config and the lock file say
/// about one package (`json`: the hub's document as it is).
pub async fn show_command(client: &HubClient, device: &str, pkg: &str, json: bool) -> Result<()> {
    let detail = client.declaroid_app_detail(device, pkg).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&detail)?);
        return Ok(());
    }
    if detail.no_config {
        println!("{NO_CONFIG_TEXT}");
        return Ok(());
    }
    anyhow::ensure!(
        detail.supported,
        "the installed declaroid has no `show` command; update declaroid"
    );
    print!("{}", super::detail::render(pkg, &detail));
    anyhow::ensure!(detail.ok, "declaroid reported errors");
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

/// What `adbhub declaroid apply` was asked to do.
#[derive(Debug, Clone, Default)]
pub struct ApplyArgs {
    /// Also remove the apps that are not in the config (listed first, confirmed).
    pub enforce: bool,
    /// Run just these parts (`install`, `update`, `remove`, `enforce`).
    pub only: Vec<String>,
    /// Restrict to these packages.
    pub packages: Vec<String>,
    pub yes: bool,
}

pub async fn apply_command(client: &HubClient, device: &str, args: ApplyArgs) -> Result<()> {
    let wants_enforce = args.enforce || args.only.iter().any(|k| k == "enforce");
    let mut req = ApplyRequest {
        enforce_only: Vec::new(),
        only: args.only.clone(),
        packages: args.packages.clone(),
    };
    if !wants_enforce {
        return client.declaroid_apply(device, &req).await;
    }
    let plan = client.declaroid_plan(device).await?;
    anyhow::ensure!(!plan.no_config, "{NO_CONFIG_TEXT}");
    anyhow::ensure!(
        plan.supported && plan.ok,
        "cannot preview what --enforce would remove (declaroid without --json, or the plan failed)"
    );
    let candidates = pick_candidates(plan.enforce_candidates(), &args.packages);
    if candidates.is_empty() {
        println!("Nothing to enforce: no app outside the config matches.");
        if args.only.iter().any(|k| k == "enforce") {
            req.only.retain(|k| k != "enforce");
            if req.only.is_empty() {
                return Ok(());
            }
        }
        return client.declaroid_apply(device, &req).await;
    }
    println!(
        "Apply with enforce removes {} app(s) not in the config:",
        candidates.len()
    );
    for (pkg, label) in &candidates {
        println!("  {label}  {pkg}");
    }
    if !args.yes && !confirm(&format!("Uninstall these {} app(s)?", candidates.len())).await? {
        anyhow::bail!("not confirmed, nothing was changed");
    }
    req.enforce_only = candidates.into_iter().map(|(pkg, _)| pkg).collect();
    client.declaroid_apply(device, &req).await
}

/// The enforce candidates, narrowed to `packages` when given.
fn pick_candidates(all: Vec<(String, String)>, packages: &[String]) -> Vec<(String, String)> {
    if packages.is_empty() {
        return all;
    }
    all.into_iter()
        .filter(|(pkg, _)| packages.contains(pkg))
        .collect()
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
    fn candidates_are_narrowed_to_the_packages() {
        let all = vec![
            ("com.a".to_owned(), "A".to_owned()),
            ("com.b".to_owned(), "B".to_owned()),
        ];
        assert_eq!(pick_candidates(all.clone(), &[]).len(), 2);
        assert_eq!(
            pick_candidates(all, &["com.b".to_owned(), "com.zz".to_owned()]),
            vec![("com.b".to_owned(), "B".to_owned())]
        );
    }

    #[test]
    fn empty_plan_says_so() {
        assert!(render_plan(&Plan::default()).starts_with("Nothing to change."));
    }
}
