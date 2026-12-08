//! Host measurements with bounded, visible-only collection; never boots a guest.
mod processes;
use crate::{
    model::Machine,
    runtime::{Runtime, capture},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub const INTERVAL: Duration = Duration::from_secs(5);
pub const REFRESH_SECONDS: [u64; 4] = [1, 2, 5, 10];
pub const BACKGROUND_INTERVAL: Duration = Duration::from_secs(30);
pub const WINDOW: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProcessGroup {
    VirtualMachines,
    Containers,
    Studio,
}

impl ProcessGroup {
    pub fn label(self) -> &'static str {
        match self {
            Self::VirtualMachines => "Virtual Machines",
            Self::Containers => "Containers",
            Self::Studio => "Studio",
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Usage {
    pub cpu: Option<f64>,
    pub memory: Option<u64>,
    pub io: Option<f64>,
    pub network: Option<f64>,
}

impl Usage {
    fn total(rows: &[Attribution], complete: bool) -> Self {
        if !complete {
            return Self::default();
        }
        Self {
            cpu: rows.iter().map(|r| r.cpu).sum(),
            memory: rows.iter().map(|r| r.memory).sum(),
            io: rows.iter().map(|r| Some(r.read? + r.write?)).sum(),
            network: rows
                .iter()
                .filter_map(|row| row.network)
                .reduce(|a, b| a + b),
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct ProcessTotals {
    pub identity: u64,
    pub cpu_time: Duration,
    pub uptime: Option<Duration>,
    pub bytes_read: Option<u64>,
    pub bytes_written: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Attribution {
    pub totals: Option<ProcessTotals>,
    pub battery_percent: Option<f64>,
    pub group: ProcessGroup,
    pub name: String,
    pub kind: String,
    pub pid: u32,
    pub network: Option<f64>,
    pub cpu: Option<f64>,
    pub memory: Option<u64>,
    pub read: Option<f64>,
    pub write: Option<f64>,
}
pub struct Sample {
    pub sampled_at: time::OffsetDateTime,
    pub at: Instant,
    pub usage: Usage,
    pub rows: Vec<Attribution>,
    pub inventory_error: Option<String>,
}
fn inventory(runtime: &Runtime, cancel: &AtomicBool) -> Result<Vec<Machine>, String> {
    // The engine list includes container and cluster backing machines that the
    // normal Machines navigation intentionally filters out.
    let mut command = runtime.engine_command(&["machine", "ls", "--json"])?;
    let bytes = capture(
        &mut command,
        Duration::from_secs(4),
        4 * 1024 * 1024,
        cancel,
    )?;
    let rows: Vec<Machine> =
        serde_json::from_slice(&bytes).map_err(|e| format!("Cannot read workload usage: {e}"))?;
    if rows.len() > 4096 {
        return Err("Workload inventory exceeds the monitor limit.".into());
    }
    Ok(rows)
}

fn targets(machines: &[Machine]) -> Vec<Attribution> {
    let mut seen = BTreeSet::from([std::process::id()]);
    let mut rows = vec![];
    for m in machines {
        let Some(pid) = m.pid.filter(|pid| *pid > 0) else {
            continue;
        };
        if !matches!(
            m.state.as_str(),
            "running" | "paused" | "unreachable" | "frozen"
        ) || !seen.insert(pid)
        {
            continue;
        }
        let labels = m.labels.as_ref();
        let label = |key| labels.and_then(|l| l.get(key));
        let (name, kind, group) = if let Some(id) = label("smolvm.engine/container")
            .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            (
                format!("Container {}", &id[..12]),
                "Container VM",
                ProcessGroup::Containers,
            )
        } else if let Some(name) = label("smol.kubernetes.name") {
            (name.clone(), "Kubernetes VM", ProcessGroup::VirtualMachines)
        } else if label("smolvm.engine.builder")
            .or_else(|| label("smolvm.engine/builder"))
            .is_some_and(|v| !v.is_empty())
        {
            (m.name.clone(), "Build VM", ProcessGroup::Containers)
        } else if label("smolvm.engine/base").is_some()
            && label("smolvm.engine/base-engine").is_some()
        {
            (m.name.clone(), "Shared base VM", ProcessGroup::Containers)
        } else {
            (m.name.clone(), "Machine", ProcessGroup::VirtualMachines)
        };
        rows.push(Attribution {
            totals: None,
            battery_percent: None,
            group,
            name,
            kind: kind.into(),
            pid,
            network: None,
            cpu: None,
            memory: None,
            read: None,
            write: None,
        });
    }
    rows.push(Attribution {
        totals: None,
        battery_percent: None,
        group: ProcessGroup::Studio,
        name: "Smol Studio".into(),
        kind: "Desktop app".into(),
        pid: std::process::id(),
        network: None,
        cpu: None,
        memory: None,
        read: None,
        write: None,
    });
    rows
}

fn battery_capacity_wh() -> Option<f64> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        unsafe extern "C" {
            fn studio_battery_capacity_wh() -> f64;
        }
        // Reads battery properties without transferring pointers across the FFI.
        let wh = unsafe { studio_battery_capacity_wh() };
        (wh.is_finite() && wh > 0.0).then_some(wh)
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    None
}

fn battery_percent_used(
    previous_nj: Option<u64>,
    current_nj: Option<u64>,
    previous_wh: Option<f64>,
    current_wh: Option<f64>,
) -> Option<f64> {
    let delta_nj = current_nj?.checked_sub(previous_nj?)?;
    let full_wh = (previous_wh? + current_wh?) / 2.0;
    Some(delta_nj as f64 / 3.6e12 / full_wh * 100.0)
}

struct Collector {
    previous_capacity_wh: Option<f64>,
    battery_used: BTreeMap<(u32, u64), f64>,
    processes: processes::Reader,
    previous: BTreeMap<u32, processes::Counters>,
    last: Option<Instant>,
    names: BTreeMap<String, String>,
    names_at: Option<Instant>,
}
impl Collector {
    fn new() -> Self {
        Self {
            previous_capacity_wh: None,
            battery_used: BTreeMap::new(),
            processes: processes::Reader::default(),
            previous: BTreeMap::new(),
            last: None,
            names: BTreeMap::new(),
            names_at: None,
        }
    }
    fn sample(&mut self, runtime: &Runtime, cancel: &AtomicBool) -> Sample {
        let inventory = inventory(runtime, cancel);
        if inventory.as_ref().is_ok_and(|rows| {
            rows.iter().any(|m| {
                m.labels
                    .as_ref()
                    .is_some_and(|l| l.contains_key("smolvm.engine/container"))
            })
        }) && self
            .names_at
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(30))
        {
            self.names_at = Some(Instant::now());
            // Names are decoration only: join by full container ID, never use
            // a Docker PID as a host PID or change the user's current context.
            let mut command = crate::docker_cli::command();
            command.args([
                "--context",
                "smol",
                "ps",
                "--all",
                "--no-trunc",
                "--format",
                "{{json .}}",
            ]);
            if let Ok(bytes) = capture(
                &mut command,
                Duration::from_secs(2),
                4 * 1024 * 1024,
                cancel,
            ) {
                self.names = bytes
                    .split(|b| *b == b'\n')
                    .filter_map(|line| {
                        let value: serde_json::Value = serde_json::from_slice(line).ok()?;
                        Some((
                            value["ID"].as_str()?.to_owned(),
                            value["Names"].as_str()?.to_owned(),
                        ))
                    })
                    .collect();
            }
        }
        let mut rows = targets(inventory.as_deref().unwrap_or(&[]));
        for m in inventory.as_deref().unwrap_or(&[]) {
            if let Some(id) = m
                .labels
                .as_ref()
                .and_then(|l| l.get("smolvm.engine/container"))
                && let Some(name) = self.names.get(id)
                && let Some(row) = rows.iter_mut().find(|r| Some(r.pid) == m.pid)
            {
                row.name = name.clone();
            }
        }
        let ids: Vec<_> = rows.iter().map(|r| r.pid).collect();
        let current = self.processes.read(&ids);
        #[cfg(target_os = "macos")]
        let current = processes::with_network(current, cancel);
        let at = Instant::now();
        let since_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok();
        let capacity_wh = battery_capacity_wh();
        self.battery_used
            .retain(|(pid, start), _| current.get(pid).is_some_and(|c| c.identity == *start));
        let elapsed = self.last.map(|last| at.duration_since(last).as_secs_f64());
        for row in &mut rows {
            if let Some(c) = current.get(&row.pid) {
                row.memory = Some(c.memory);
                row.totals = Some(ProcessTotals {
                    identity: c.identity,
                    uptime: since_epoch
                        .filter(|_| c.identity != 0)
                        .and_then(|now| now.checked_sub(Duration::from_micros(c.identity))),
                    cpu_time: Duration::from_nanos(c.cpu),
                    bytes_read: c.read,
                    bytes_written: c.write,
                });
                if let Some(old) = self
                    .previous
                    .get(&row.pid)
                    .filter(|old| old.identity == c.identity)
                    && let Some(seconds) = elapsed.filter(|s| *s > 0.0)
                {
                    row.cpu = c
                        .cpu
                        .checked_sub(old.cpu)
                        .map(|v| v as f64 / 1e9 / seconds * 100.0);
                    let key = (row.pid, c.identity);
                    if let Some(percent) = battery_percent_used(
                        old.energy_nj,
                        c.energy_nj,
                        self.previous_capacity_wh,
                        capacity_wh,
                    ) {
                        *self.battery_used.entry(key).or_default() += percent;
                    }
                    row.battery_percent = self.battery_used.get(&key).copied();
                    row.network = c
                        .network
                        .zip(old.network)
                        .and_then(|(n, o)| n.checked_sub(o))
                        .map(|v| v as f64 / seconds);
                    row.read = c
                        .read
                        .zip(old.read)
                        .and_then(|(n, o)| n.checked_sub(o))
                        .map(|v| v as f64 / seconds);
                    row.write = c
                        .write
                        .zip(old.write)
                        .and_then(|(n, o)| n.checked_sub(o))
                        .map(|v| v as f64 / seconds);
                }
            }
        }
        let sample = Sample {
            sampled_at: time::OffsetDateTime::now_local()
                .unwrap_or_else(|_| time::OffsetDateTime::now_utc()),
            at,
            usage: Usage::total(&rows, inventory.is_ok()),
            rows,
            inventory_error: inventory.err(),
        };
        self.previous_capacity_wh = capacity_wh;
        self.previous = current;
        self.last = Some(at);
        sample
    }
}

struct Worker {
    requests: Option<mpsc::SyncSender<Runtime>>,
    results: mpsc::Receiver<Sample>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Worker {
    fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        let (requests, jobs) = mpsc::sync_channel(1);
        let (sender, results) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let thread = thread::Builder::new()
            .name("studio-resources".into())
            .spawn(move || {
                let mut collector = Collector::new();
                while let Ok(runtime) = jobs.recv() {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let sample = collector.sample(&runtime, &cancel);
                    if cancel.load(Ordering::Relaxed) || sender.send(sample).is_err() {
                        break;
                    }
                    wake();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            requests: Some(requests),
            results,
            stop,
            thread: Some(thread),
        })
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sampling {
    Paused,
    Visible,
    Background,
}

pub struct Monitor {
    pub update_unfocused: bool,
    interval: Duration,
    wake: Arc<dyn Fn() + Send + Sync>,
    worker: Option<Worker>,
    runtime: Option<Runtime>,
    next: Option<Instant>,
    pending: bool,
    pub sampling: Sampling,
    opened: bool,
    pub history: VecDeque<Sample>,
    pub error: Option<String>,
}
impl Monitor {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            update_unfocused: false,
            interval: INTERVAL,
            wake: Arc::new(wake),
            worker: None,
            runtime: None,
            next: None,
            pending: false,
            sampling: Sampling::Paused,
            opened: false,
            history: VecDeque::new(),
            error: None,
        }
    }
    pub fn refresh_seconds(&self) -> u64 {
        self.interval.as_secs()
    }
    pub fn set_refresh_seconds(&mut self, seconds: u64) {
        if REFRESH_SECONDS.contains(&seconds) {
            let interval = Duration::from_secs(seconds);
            if self.sampling == Sampling::Visible {
                self.next = self.next.map(|next| next - self.interval + interval);
            }
            self.interval = interval;
        }
    }
    pub fn update(&mut self, runtime: &Runtime, sampling: Sampling, now: Instant) {
        if self.runtime.as_ref() != Some(runtime) {
            self.worker = None;
            self.pending = false;
            self.next = None;
            self.history.clear();
            self.error = None;
            self.runtime = Some(runtime.clone());
            self.sampling = Sampling::Paused;
            self.opened = false;
        }
        self.opened |= sampling == Sampling::Visible;
        let sampling = if self.opened {
            sampling
        } else {
            Sampling::Paused
        };
        let interval = if sampling == Sampling::Background {
            BACKGROUND_INTERVAL
        } else {
            self.interval
        };
        if self.sampling != sampling {
            self.next = (sampling == Sampling::Background).then_some(now + interval);
            self.sampling = sampling;
        }
        while self
            .history
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.at) > WINDOW)
        {
            self.history.pop_front();
        }
        if sampling == Sampling::Paused {
            self.worker = None;
            self.pending = false;
            self.next = None;
            return;
        }
        if self.worker.is_none() && self.next.is_none_or(|next| now >= next) {
            match Worker::new(self.wake.clone()) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    self.error = Some(error);
                    self.next = Some(now + interval);
                    return;
                }
            }
        }
        let Some(worker) = &self.worker else {
            return;
        };
        match worker.results.try_recv() {
            Ok(sample) => {
                self.error = None;
                self.pending = false;
                self.next = Some(now + interval);
                // Only the latest sample needs a process table. Chart history uses totals.
                if let Some(previous) = self.history.back_mut() {
                    previous.rows = Vec::new();
                }
                self.history.push_back(sample);
                while self.history.len() > WINDOW.as_secs() as usize + 1 {
                    self.history.pop_front();
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("Resource collection stopped; retrying.".into());
                self.worker = None;
                self.pending = false;
                self.next = Some(now + interval);
                return;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if !self.pending && self.next.is_none_or(|next| now >= next) {
            if worker
                .requests
                .as_ref()
                .unwrap()
                .try_send(runtime.clone())
                .is_ok()
            {
                self.pending = true;
            } else {
                self.next = Some(now + interval);
            }
        }
    }
    pub fn repaint_after(&self, now: Instant) -> Option<Duration> {
        (self.sampling != Sampling::Paused && !self.pending).then(|| {
            self.next
                .map(|n| n.saturating_duration_since(now))
                .unwrap_or_default()
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn fixture() -> (tempfile::TempDir, Runtime) {
        let dir = tempfile::tempdir().unwrap();
        let engine = dir.path().join("smolvm");
        crate::test_support::write_executable(
            &engine,
            r#"#!/bin/sh
printf '[%s]\n' "$@" > "$SMOLVM_DATA_DIR/args"
echo $$ > "$SMOLVM_DATA_DIR/pid"
if [ -f "$SMOLVM_DATA_DIR/hold" ]; then
 touch "$SMOLVM_DATA_DIR/started"
 while [ -f "$SMOLVM_DATA_DIR/hold" ]; do sleep .01; done
fi
cat "$SMOLVM_DATA_DIR/machines"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.path().join("machines"), "[]").unwrap();
        let runtime = Runtime {
            executable: dir.path().join("smol"),
            state_dir: Some(dir.path().to_path_buf()),
        };
        (dir, runtime)
    }
    fn until(mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !predicate() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
    }
    #[test]
    fn first_sample_has_unknown_rates_then_reports_attributed_process_usage() {
        let (dir, runtime) = fixture();
        let mut collector = Collector::new();
        let cancel = AtomicBool::new(false);
        let first = collector.sample(&runtime, &cancel);
        assert!(first.usage.cpu.is_none());
        assert!(first.rows[0].cpu.is_none() && first.rows[0].read.is_none());
        assert!(first.usage.memory.is_some_and(|v| v > 0));
        thread::sleep(Duration::from_millis(300));
        let second = collector.sample(&runtime, &cancel);
        assert_eq!(second.usage.cpu, second.rows[0].cpu);
        assert!(second.rows[0].cpu.is_some_and(|v| v >= 0.0));
        assert!(second.rows[0].memory.is_some_and(|v| v > 0));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("args")).unwrap(),
            "[machine]\n[ls]\n[--json]\n"
        );
        std::fs::write(dir.path().join("machines"), "invalid").unwrap();
        let failed = collector.sample(&runtime, &cancel);
        assert!(failed.inventory_error.is_some() && failed.usage.io.is_none());
        assert!(
            failed.usage.memory.is_none(),
            "an incomplete inventory cannot report a process total"
        );
    }
    #[test]
    fn battery_equivalent_uses_full_charge_capacity_and_skips_missing_counters() {
        let estimate =
            |old, new, before, after| battery_percent_used(Some(old), Some(new), before, after);
        assert_eq!(
            estimate(10, 3_600_000_000_010, Some(80.0), Some(80.0)),
            Some(1.25)
        );
        assert_eq!(estimate(10, 10, Some(80.0), Some(80.0)), Some(0.0));
        assert_eq!(estimate(10, 20, None, Some(80.0)), None);
        assert_eq!(estimate(10, 20, Some(80.0), None), None);
        assert_eq!(estimate(10, 9, Some(80.0), Some(80.0)), None);
    }
    #[test]
    fn attribution_uses_ownership_labels_and_counts_each_host_pid_once() {
        let machines: Vec<Machine> = serde_json::from_value(serde_json::json!([
            {"name":"mine","state":"running","pid":42,"cpus":8,"memory_mib":8192},
            {"name":"same-pid","state":"running","pid":42,"cpus":8,"memory_mib":8192},
            {"name":"stopped","state":"stopped","pid":43,"cpus":8,"memory_mib":8192},
            {"name":"backing","state":"paused","pid":44,"cpus":8,"memory_mib":8192,"labels":{"smolvm.engine/container":"a".repeat(64)}},
            {"name":"cluster","state":"running","pid":45,"cpus":8,"memory_mib":8192,"labels":{"smol.kubernetes.name":"dev"}}
        ])).unwrap();
        let rows = targets(&machines);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].name, "mine");
        assert_eq!(rows[1].kind, "Container VM");
        assert_eq!(rows[2].name, "dev");
        assert!(rows.iter().all(|r| r.cpu.is_none() && r.memory.is_none()));
    }
    #[test]
    fn scoped_totals_match_the_process_rows_and_preserve_unknown_counters() {
        let machines = serde_json::from_value::<Vec<Machine>>(serde_json::json!([
            {"name":"dev","state":"running","pid":42,"cpus":4,"memory_mib":1024},
            {"name":"db","state":"running","pid":43,"cpus":2,"memory_mib":512,"labels":{"smolvm.engine/container":"b".repeat(64)}},
            {"name":"builder","state":"running","pid":44,"cpus":2,"memory_mib":512,"labels":{"smolvm.engine.builder":"1"}}
        ])).unwrap();
        let mut rows = targets(&machines);
        for (r, cpu) in rows.iter_mut().zip([125.0, 25.0, 12.0, 3.0]) {
            r.cpu = Some(cpu);
            r.memory = Some(256);
            r.read = Some(2.0);
            r.write = Some(1.0);
        }
        assert_eq!(
            rows.iter().map(|r| r.group).collect::<Vec<_>>(),
            [
                ProcessGroup::VirtualMachines,
                ProcessGroup::Containers,
                ProcessGroup::Containers,
                ProcessGroup::Studio
            ]
        );
        assert_eq!(Usage::total(&rows, true).cpu, Some(165.0));
        assert_eq!(Usage::total(&rows, true).memory, Some(1024));
        assert_eq!(Usage::total(&rows, true).io, Some(12.0));
        assert!(Usage::total(&rows, true).network.is_none());
        rows[0].cpu = None;
        assert!(Usage::total(&rows, true).cpu.is_none());
    }
    #[test]
    fn changing_refresh_reschedules_the_pending_deadline_without_waking_a_paused_monitor() {
        let mut monitor = Monitor::new(|| {});
        let now = Instant::now();
        assert_eq!(monitor.refresh_seconds(), 5);
        monitor.set_refresh_seconds(1);
        assert!(monitor.repaint_after(now).is_none());
        monitor.sampling = Sampling::Visible;
        monitor.next = Some(now + Duration::from_secs(1));
        monitor.set_refresh_seconds(10);
        assert_eq!(monitor.repaint_after(now), Some(Duration::from_secs(10)));
        monitor.set_refresh_seconds(2);
        monitor.set_refresh_seconds(0);
        assert_eq!(monitor.repaint_after(now), Some(Duration::from_secs(2)));
    }
    #[test]
    fn background_sampling_waits_thirty_seconds_and_returning_refreshes_immediately() {
        let (_dir, runtime) = fixture();
        let mut monitor = Monitor::new(|| {});
        let now = Instant::now();
        monitor.update(&runtime, Sampling::Background, now);
        assert!(monitor.repaint_after(now).is_none());
        monitor.update(&runtime, Sampling::Visible, now);
        until(|| {
            monitor.update(&runtime, Sampling::Visible, now);
            !monitor.history.is_empty()
        });
        monitor.update(&runtime, Sampling::Background, now);
        monitor.set_refresh_seconds(1);
        assert_eq!(monitor.repaint_after(now), Some(BACKGROUND_INTERVAL));
        let due = now + BACKGROUND_INTERVAL;
        monitor.update(&runtime, Sampling::Background, due);
        until(|| {
            monitor.update(&runtime, Sampling::Background, due);
            monitor.history.len() == 2
        });
        assert_eq!(monitor.repaint_after(due), Some(BACKGROUND_INTERVAL));
        monitor.update(&runtime, Sampling::Visible, due);
        assert!(monitor.pending);
        until(|| {
            monitor.update(&runtime, Sampling::Visible, due);
            monitor.history.len() == 3
        });
        assert_eq!(monitor.repaint_after(due), Some(Duration::from_secs(1)));
        assert!(
            monitor
                .history
                .back()
                .unwrap()
                .rows
                .last()
                .unwrap()
                .totals
                .unwrap()
                .uptime
                .is_some()
        );
    }
    #[test]
    fn pausing_cancels_reader_and_stops_scheduling_without_touching_workloads() {
        let (dir, runtime) = fixture();
        let mut monitor = Monitor::new(|| {});
        let now = Instant::now();
        monitor.update(&runtime, Sampling::Paused, now);
        assert!(monitor.worker.is_none() && monitor.repaint_after(now).is_none());
        monitor.update(&runtime, Sampling::Visible, now);
        until(|| {
            monitor.update(&runtime, Sampling::Visible, now);
            !monitor.history.is_empty()
        });
        assert_eq!(monitor.repaint_after(now), Some(INTERVAL));
        monitor.update(&runtime, Sampling::Visible, now + Duration::from_secs(1));
        assert!(!monitor.pending);
        std::fs::write(dir.path().join("hold"), "").unwrap();
        monitor.update(&runtime, Sampling::Visible, now + INTERVAL);
        until(|| dir.path().join("started").exists());
        let pid: i32 = std::fs::read_to_string(dir.path().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        monitor.update(&runtime, Sampling::Paused, now + INTERVAL);
        assert!(monitor.worker.is_none() && monitor.repaint_after(now).is_none());
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "owned reader must be reaped"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert_eq!(monitor.history.len(), 1);
        let (_, other) = fixture();
        monitor.update(&other, Sampling::Paused, now + INTERVAL);
        assert!(monitor.history.is_empty());
    }
}
