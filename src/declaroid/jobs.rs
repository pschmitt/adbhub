//! Background jobs for declaroid applies.
//!
//! An apply (the whole one, or one part such as "install these") runs on the
//! hub whether or not anyone watches: closing the panel or the browser does
//! not stop it. The raw output lines of the run are kept, so a client that
//! opens the panel later replays them and follows the rest; the per-package
//! progress is read from declaroid's `step` events.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::DeclaroidEvent;
use super::split::PROGRESS_PREFIX;

/// How long a finished job stays listed.
pub const KEEP: Duration = Duration::from_secs(10 * 60);
/// Output lines kept per job; the oldest go first.
const MAX_LINES: usize = 4000;
/// Marks the end of a job's output (declaroid's exit status follows).
pub const EXIT_PREFIX: &str = "__EXIT__:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Waiting,
    Running,
    Ok,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobItem {
    pub package: String,
    pub label: String,
    /// `install`, `uninstall` or `enforce`, from declaroid's step event.
    pub phase: String,
    pub state: ItemState,
    /// Why it failed.
    pub error: String,
}

/// What a job does: the request body of the apply, normalised.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSpec {
    pub only: Vec<String>,
    pub packages: Vec<String>,
    pub enforce_only: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobView {
    pub id: String,
    pub device: String,
    pub spec: JobSpec,
    pub items: Vec<JobItem>,
    pub done: bool,
    /// Meaningful once `done`: declaroid exited with status 0.
    pub ok: bool,
    /// Seconds since the epoch.
    pub started: u64,
}

impl JobView {
    pub fn finished_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| matches!(i.state, ItemState::Ok | ItemState::Error))
            .count()
    }

    pub fn failed(&self) -> Vec<&JobItem> {
        self.items
            .iter()
            .filter(|i| i.state == ItemState::Error)
            .collect()
    }
}

/// What `submit` made of a request.
pub enum Submitted {
    /// A new job: the caller runs it.
    Fresh(JobView),
    /// The same run is going already: the caller joins it.
    Joined(JobView),
    /// Another run is going on this device; two at once would fight.
    Busy(JobView),
}

struct Entry {
    view: JobView,
    lines: Vec<String>,
    lines_tx: broadcast::Sender<String>,
    ended: Option<Instant>,
    /// The latest error log line: the reason of the next failed step.
    last_error: String,
}

pub struct DeclaroidJobs {
    jobs: Mutex<Vec<Entry>>,
    tx: broadcast::Sender<JobView>,
}

impl Default for DeclaroidJobs {
    fn default() -> Self {
        Self::new()
    }
}

fn normalised(list: &[String]) -> Vec<String> {
    let mut v = list.to_vec();
    v.sort();
    v.dedup();
    v
}

impl DeclaroidJobs {
    pub fn new() -> Self {
        Self {
            jobs: Mutex::new(Vec::new()),
            tx: broadcast::channel(256).0,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JobView> {
        self.tx.subscribe()
    }

    /// Start a job. `expected` are the packages the client expects to see
    /// touched (they show as waiting until declaroid reaches them).
    pub fn submit(&self, device: &str, spec: JobSpec, expected: &[String]) -> Submitted {
        let spec = JobSpec {
            only: normalised(&spec.only),
            packages: normalised(&spec.packages),
            enforce_only: normalised(&spec.enforce_only),
        };
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|e| e.ended.is_none_or(|t| t.elapsed() < KEEP));
        if let Some(e) = jobs
            .iter()
            .find(|e| !e.view.done && e.view.device == device)
        {
            return if e.view.spec == spec {
                Submitted::Joined(e.view.clone())
            } else {
                Submitted::Busy(e.view.clone())
            };
        }
        let items = normalised(expected)
            .into_iter()
            .map(|p| JobItem {
                label: p.clone(),
                package: p,
                phase: String::new(),
                state: ItemState::Waiting,
                error: String::new(),
            })
            .collect();
        let view = JobView {
            id: format!("{:016x}", rand::random::<u64>()),
            device: device.to_owned(),
            spec,
            items,
            done: false,
            ok: false,
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        };
        jobs.push(Entry {
            view: view.clone(),
            lines: Vec::new(),
            lines_tx: broadcast::channel(512).0,
            ended: None,
            last_error: String::new(),
        });
        let _ = self.tx.send(view.clone());
        Submitted::Fresh(view)
    }

    pub fn get(&self, id: &str) -> Option<JobView> {
        let jobs = self.jobs.lock().unwrap();
        jobs.iter()
            .find(|e| e.view.id == id)
            .map(|e| e.view.clone())
    }

    /// Recent and running jobs, oldest first; of one device when given.
    pub fn list(&self, device: Option<&str>) -> Vec<JobView> {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|e| e.ended.is_none_or(|t| t.elapsed() < KEEP));
        jobs.iter()
            .filter(|e| device.is_none_or(|d| e.view.device == d))
            .map(|e| e.view.clone())
            .collect()
    }

    /// The output so far, and a receiver for the rest (taken at the same
    /// moment, so no line is lost or doubled). `None` for an unknown job.
    pub fn follow(&self, id: &str) -> Option<(Vec<String>, broadcast::Receiver<String>, bool)> {
        let jobs = self.jobs.lock().unwrap();
        let e = jobs.iter().find(|e| e.view.id == id)?;
        Some((e.lines.clone(), e.lines_tx.subscribe(), e.view.done))
    }

    /// Takes one output line of the run: stores it, follows its step events
    /// and tells the followers.
    pub fn push_line(&self, id: &str, line: &str) {
        let mut changed = None;
        {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(e) = jobs.iter_mut().find(|e| e.view.id == id) else {
                return;
            };
            // A progress line replaces the previous one.
            if e.lines
                .last()
                .is_some_and(|l| l.starts_with(PROGRESS_PREFIX))
                && line.starts_with(PROGRESS_PREFIX)
            {
                e.lines.pop();
            }
            e.lines.push(line.to_owned());
            if e.lines.len() > MAX_LINES {
                e.lines.drain(..e.lines.len() - MAX_LINES);
            }
            let _ = e.lines_tx.send(line.to_owned());
            if let Some(why) = line.strip_prefix("__ERROR__:") {
                e.last_error = why.to_owned();
            }
            if let Some(code) = line.strip_prefix(EXIT_PREFIX) {
                e.view.done = true;
                e.view.ok = code.trim() == "0";
                e.ended = Some(Instant::now());
                // A step that never finished has no pending state any more. A
                // failed run did not reach the items still waiting either: they
                // failed, with the last error the run printed.
                let reason = if e.last_error.is_empty() {
                    "run failed before this step".to_owned()
                } else {
                    e.last_error.clone()
                };
                let ok = e.view.ok;
                for i in e.view.items.iter_mut() {
                    match i.state {
                        ItemState::Running => {
                            i.state = ItemState::Error;
                            i.error = if ok || e.last_error.is_empty() {
                                "declaroid ended before this finished".into()
                            } else {
                                reason.clone()
                            };
                        }
                        ItemState::Waiting if !ok => {
                            i.state = ItemState::Error;
                            i.error = reason.clone();
                        }
                        _ => {}
                    }
                }
                changed = Some(e.view.clone());
            } else if let Some(ev) = super::parse_event_line(line) {
                changed = apply_event(e, ev);
            }
        }
        if let Some(view) = changed {
            let _ = self.tx.send(view);
        }
    }

    /// Ends a job that could not even start.
    pub fn fail(&self, id: &str, why: &str) {
        self.push_line(id, &format!("__ERROR__:{why}"));
        self.push_line(id, &format!("{EXIT_PREFIX}-1"));
    }
}

fn apply_event(e: &mut Entry, ev: DeclaroidEvent) -> Option<JobView> {
    match ev {
        DeclaroidEvent::Log { level, message } if level.as_deref() == Some("error") => {
            e.last_error = message;
            None
        }
        DeclaroidEvent::Error { message, code } => {
            e.last_error = if message.is_empty() { code } else { message };
            None
        }
        DeclaroidEvent::Step {
            phase,
            package: Some(pkg),
            label,
            status: Some(status),
            message,
        } => {
            let state = match status.as_str() {
                "running" => ItemState::Running,
                "ok" => ItemState::Ok,
                "error" => ItemState::Error,
                _ => return None,
            };
            let idx = match e.view.items.iter().position(|i| i.package == pkg) {
                Some(i) => i,
                None => {
                    e.view.items.push(JobItem {
                        package: pkg.clone(),
                        label: pkg.clone(),
                        phase: String::new(),
                        state: ItemState::Waiting,
                        error: String::new(),
                    });
                    e.view.items.len() - 1
                }
            };
            let reason = if state == ItemState::Error {
                if e.last_error.is_empty() {
                    message.unwrap_or_default()
                } else {
                    std::mem::take(&mut e.last_error)
                }
            } else {
                String::new()
            };
            let item = &mut e.view.items[idx];
            if let Some(l) = label.filter(|l| !l.is_empty()) {
                item.label = l;
            }
            if let Some(p) = phase {
                item.phase = p;
            }
            item.state = state;
            item.error = reason;
            Some(e.view.clone())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(only: &[&str]) -> JobSpec {
        JobSpec {
            only: only.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        }
    }

    fn fresh(s: Submitted) -> JobView {
        match s {
            Submitted::Fresh(v) => v,
            _ => panic!("expected a new job"),
        }
    }

    fn step(pkg: &str, status: &str) -> String {
        format!(
            r#"{{"event":"step","phase":"install","status":"{status}","label":"L {pkg}","package":"{pkg}","message":""}}"#
        )
    }

    #[test]
    fn items_go_waiting_running_ok_and_the_exit_ends_the_job() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&["install"]), &["com.a".into(), "com.b".into()]));
        assert!(v.items.iter().all(|i| i.state == ItemState::Waiting));
        jobs.push_line(&v.id, &step("com.a", "running"));
        let mid = jobs.get(&v.id).unwrap();
        assert_eq!(mid.items[0].state, ItemState::Running);
        assert_eq!(mid.items[0].label, "L com.a");
        jobs.push_line(&v.id, &step("com.a", "ok"));
        jobs.push_line(
            &v.id,
            r#"{"event":"log","level":"error","message":"no space left"}"#,
        );
        jobs.push_line(&v.id, &step("com.b", "running"));
        jobs.push_line(&v.id, &step("com.b", "error"));
        jobs.push_line(&v.id, "__EXIT__:1");
        let end = jobs.get(&v.id).unwrap();
        assert!(end.done && !end.ok);
        assert_eq!(end.items[0].state, ItemState::Ok);
        assert_eq!(end.items[1].state, ItemState::Error);
        assert_eq!(end.items[1].error, "no space left");
        assert_eq!(end.finished_count(), 2);
    }

    #[test]
    fn unexpected_packages_are_added_by_their_steps() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&[]), &[]));
        jobs.push_line(&v.id, &step("com.z", "running"));
        assert_eq!(jobs.get(&v.id).unwrap().items.len(), 1);
    }

    #[test]
    fn the_same_run_is_joined_and_another_one_is_refused() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&["install"]), &[]));
        match jobs.submit("d", spec(&["install"]), &[]) {
            Submitted::Joined(j) => assert_eq!(j.id, v.id),
            _ => panic!("expected to join"),
        }
        assert!(matches!(
            jobs.submit("d", spec(&["remove"]), &[]),
            Submitted::Busy(_)
        ));
        // Another device is free.
        assert!(matches!(
            jobs.submit("e", spec(&["install"]), &[]),
            Submitted::Fresh(_)
        ));
        jobs.push_line(&v.id, "__EXIT__:0");
        assert!(matches!(
            jobs.submit("d", spec(&["remove"]), &[]),
            Submitted::Fresh(_)
        ));
    }

    #[test]
    fn the_package_order_does_not_make_a_run_different() {
        let jobs = DeclaroidJobs::new();
        let a = JobSpec {
            packages: vec!["com.b".into(), "com.a".into()],
            ..Default::default()
        };
        let b = JobSpec {
            packages: vec!["com.a".into(), "com.b".into(), "com.a".into()],
            ..Default::default()
        };
        fresh(jobs.submit("d", a, &[]));
        assert!(matches!(jobs.submit("d", b, &[]), Submitted::Joined(_)));
    }

    #[test]
    fn follow_replays_the_output_and_progress_lines_replace_each_other() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&[]), &[]));
        jobs.push_line(&v.id, "hello");
        jobs.push_line(&v.id, "__PROGRESS__:10%");
        jobs.push_line(&v.id, "__PROGRESS__:20%");
        let (lines, mut rx, done) = jobs.follow(&v.id).unwrap();
        assert_eq!(lines, ["hello", "__PROGRESS__:20%"]);
        assert!(!done);
        jobs.push_line(&v.id, "later");
        assert_eq!(rx.try_recv().unwrap(), "later");
        assert!(jobs.follow("nope").is_none());
    }

    #[test]
    fn a_failed_run_fails_the_items_it_never_reached_with_the_last_error() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&["enforce"]), &["com.a".into(), "com.b".into()]));
        jobs.push_line(
            &v.id,
            r#"{"event":"log","level":"error","message":"index update failed: connection refused"}"#,
        );
        jobs.push_line(&v.id, "__EXIT__:1");
        let end = jobs.get(&v.id).unwrap();
        assert!(end.done && !end.ok);
        for i in &end.items {
            assert_eq!(i.state, ItemState::Error);
            assert_eq!(i.error, "index update failed: connection refused");
        }
        assert_eq!(end.failed().len(), 2);
    }

    #[test]
    fn without_any_error_line_the_reason_says_the_run_failed_first() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&[]), &["com.a".into()]));
        jobs.push_line(&v.id, "__EXIT__:1");
        assert_eq!(
            jobs.get(&v.id).unwrap().items[0].error,
            "run failed before this step"
        );
    }

    #[test]
    fn a_successful_run_leaves_unreached_items_alone() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&[]), &["com.a".into()]));
        jobs.push_line(&v.id, "__EXIT__:0");
        let end = jobs.get(&v.id).unwrap();
        assert!(end.ok);
        assert_eq!(end.items[0].state, ItemState::Waiting);
    }

    #[test]
    fn a_run_that_dies_mid_step_marks_that_step_failed() {
        let jobs = DeclaroidJobs::new();
        let v = fresh(jobs.submit("d", spec(&[]), &["com.a".into()]));
        jobs.push_line(&v.id, &step("com.a", "running"));
        jobs.push_line(&v.id, "__EXIT__:137");
        assert_eq!(jobs.get(&v.id).unwrap().items[0].state, ItemState::Error);
    }
}
