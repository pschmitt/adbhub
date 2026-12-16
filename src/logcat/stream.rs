//! Running `logcat` on a device and turning its output into filtered batches.

use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use super::model::Entry;
use super::parse::Parser;
use super::procs::{self, Procs};
use super::query::Plan;
use super::timespec::{CLOCK_COMMAND, DeviceClock};
use crate::adb::AdbClient;

/// What a stream delivers.
#[derive(Debug)]
pub enum Item {
    Entries(Vec<Entry>),
    /// This many entries were dropped: the consumer was too slow.
    Dropped(u64),
    Error(String),
    End,
}

/// Batches are sent at least this often.
const BATCH_EVERY: Duration = Duration::from_millis(60);
const BATCH_MAX: usize = 200;
/// Unknown pids trigger a process list refresh, at most this often.
const PS_MIN_GAP: Duration = Duration::from_secs(3);
const PS_EVERY: Duration = Duration::from_secs(30);

/// The device's clock; the host's when the device does not answer.
pub async fn device_clock(adb: &AdbClient, serial: &str) -> DeviceClock {
    match adb.shell(serial, CLOCK_COMMAND).await {
        Ok(out) => DeviceClock::parse(&out).unwrap_or_else(|_| DeviceClock::host()),
        Err(_) => DeviceClock::host(),
    }
}

struct Pipeline<'a> {
    adb: &'a AdbClient,
    serial: &'a str,
    plan: &'a Plan,
    procs: Procs,
    parser: Parser,
    last_ps: Instant,
    emitted: usize,
}

impl Pipeline<'_> {
    async fn refresh(&mut self) {
        if let Ok(p) = procs::fetch_pids(self.adb, self.serial).await {
            self.procs.set_pids(p);
        }
        self.last_ps = Instant::now();
    }

    /// Resolve the app of `e`; `None` when the filter drops it.
    async fn process(&mut self, mut e: Entry) -> Option<Entry> {
        if e.pid != 0 {
            let stale = self.last_ps.elapsed() >= PS_MIN_GAP && !self.procs.knows_pid(e.pid);
            if stale || self.last_ps.elapsed() >= PS_EVERY {
                self.refresh().await;
            }
            e.pkg = self.procs.resolve(e.pid, e.uid);
        }
        if !self.plan.filter.matches(&e) {
            return None;
        }
        self.emitted += 1;
        Some(e)
    }

    fn done(&self) -> bool {
        self.plan.max.is_some_and(|m| self.emitted >= m)
    }
}

/// Hands batches to the consumer; in `lossy` mode a full channel drops them
/// and reports the count later.
struct Out {
    tx: mpsc::Sender<Item>,
    lossy: bool,
    dropped: u64,
}

impl Out {
    /// False when the consumer is gone.
    async fn send(&mut self, batch: &mut Vec<Entry>) -> bool {
        if batch.is_empty() {
            return !self.tx.is_closed();
        }
        if self.lossy {
            if self.dropped > 0 && self.tx.try_send(Item::Dropped(self.dropped)).is_ok() {
                self.dropped = 0;
            }
            let n = batch.len() as u64;
            return match self.tx.try_send(Item::Entries(std::mem::take(batch))) {
                Ok(()) => true,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.dropped += n;
                    true
                }
                Err(_) => false,
            };
        }
        self.tx
            .send(Item::Entries(std::mem::take(batch)))
            .await
            .is_ok()
    }
}

/// Stream logcat of `serial` through `plan`. Ends with [`Item::End`] (or
/// [`Item::Error`]); stops when the receiver is dropped.
pub async fn run(
    adb: AdbClient,
    serial: String,
    plan: Plan,
    clock: DeviceClock,
    tx: mpsc::Sender<Item>,
    lossy: bool,
) {
    let mut out = Out {
        tx,
        lossy,
        dropped: 0,
    };
    let command = plan.command();
    let stream = match adb
        .open_device_service(&serial, &format!("exec:{command}"))
        .await
    {
        Ok(s) => s,
        Err(_) => match adb
            .open_device_service(&serial, &format!("shell:{command}"))
            .await
        {
            Ok(s) => s,
            Err(err) => {
                let _ = out.tx.send(Item::Error(format!("{err:#}"))).await;
                return;
            }
        },
    };
    let mut pl = Pipeline {
        adb: &adb,
        serial: &serial,
        plan: &plan,
        procs: Procs::default(),
        parser: Parser::new(clock.now.year),
        last_ps: Instant::now(),
        emitted: 0,
    };
    let (pids, uids) = tokio::join!(
        procs::fetch_pids(&adb, &serial),
        procs::fetch_uids(&adb, &serial)
    );
    if let Ok(p) = pids {
        pl.procs.set_pids(p);
    }
    if let Ok(u) = uids {
        pl.procs.set_uids(u);
    }
    pl.last_ps = Instant::now();

    let mut stream = stream;
    let mut buf = vec![0u8; 16 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    let mut batch: Vec<Entry> = Vec::new();
    let mut last_send = Instant::now();
    let mut finished = false;
    while !finished {
        let read = tokio::select! {
            () = out.tx.closed() => return,
            r = tokio::time::timeout(BATCH_EVERY, stream.read(&mut buf)) => r,
        };
        let mut idle = false;
        match read {
            Ok(Ok(n)) if n > 0 => {
                carry.extend_from_slice(&buf[..n]);
                while let Some(pos) = carry.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = carry.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line);
                    if let Some(e) = pl.parser.push(&line)
                        && let Some(e) = pl.process(e).await
                    {
                        batch.push(e);
                    }
                    if pl.done() {
                        finished = true;
                        break;
                    }
                }
            }
            Ok(_) => {
                // The stream ended (a dump finished, or the device went away).
                if !carry.is_empty() {
                    let line = String::from_utf8_lossy(&carry).into_owned();
                    if let Some(e) = pl.parser.push(&line)
                        && let Some(e) = pl.process(e).await
                    {
                        batch.push(e);
                    }
                }
                if let Some(e) = pl.parser.flush()
                    && let Some(e) = pl.process(e).await
                {
                    batch.push(e);
                }
                finished = true;
            }
            Err(_) => {
                idle = true;
                if let Some(e) = pl.parser.flush()
                    && let Some(e) = pl.process(e).await
                {
                    batch.push(e);
                }
            }
        }
        if finished {
            // `max` was reached: a joined entry still pending is complete enough.
            if let Some(e) = pl.parser.flush()
                && !pl.done()
                && let Some(e) = pl.process(e).await
            {
                batch.push(e);
            }
        }
        if !batch.is_empty()
            && (finished || idle || batch.len() >= BATCH_MAX || last_send.elapsed() >= BATCH_EVERY)
        {
            if !out.send(&mut batch).await {
                return;
            }
            last_send = Instant::now();
        }
    }
    if out.dropped > 0 {
        let _ = out.tx.send(Item::Dropped(out.dropped)).await;
    }
    let _ = out.tx.send(Item::End).await;
}
