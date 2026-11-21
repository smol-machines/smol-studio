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
use sysinfo::{DiskRefreshKind, Disks};

pub const INTERVAL: Duration = Duration::from_secs(5);
pub const WINDOW: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    #[default]
    All,
    Linux,
    Containers,
    Studio,
}

impl Scope {
    pub fn includes(self, row: &Attribution) -> bool {
        self == Self::All || self == row.scope
    }
}

#[derive(Clone, Copy, Default)]
pub struct Usage {
    pub cpu: Option<f64>,
    pub memory: Option<u64>,
    pub io: Option<f64>,
}

impl Usage {
    pub fn by_scope(rows: &[Attribution], inventory_complete: bool) -> [Self; 4] {
        [Scope::All, Scope::Linux, Scope::Containers, Scope::Studio].map(|scope| {
            if !inventory_complete && scope != Scope::Studio {
                return Self::default();
            }
            let rows = rows.iter().filter(|r| scope.includes(r));
            Self {
                cpu: rows.clone().map(|r| r.cpu).sum(),
                memory: rows.clone().map(|r| r.memory).sum(),
                io: rows.map(|r| Some(r.read? + r.write?)).sum(),
            }
        })
    }
}
#[derive(Clone, Debug)]
pub struct Attribution {
    pub scope: Scope,
    pub name: String,
    pub kind: String,
    pub pid: u32,
    pub vcpus: Option<u16>,
    pub memory_limit_mib: Option<u64>,
    pub cpu: Option<f64>,
    pub memory: Option<u64>,
    pub read: Option<f64>,
    pub write: Option<f64>,
}
pub struct Sample {
    pub at: Instant,
    pub usage: [Usage; 4],
    pub disk: Option<(u64, u64)>,
    pub disk_name: String,
    pub rows: Vec<Attribution>,
    pub inventory_error: Option<String>,
}
impl Sample {
    pub fn usage(&self, scope: Scope) -> Usage {
        self.usage[scope as usize]
    }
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
        let (name, kind, scope) = if let Some(id) = label("smolvm.engine/container")
            .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            (
                format!("Container {}", &id[..12]),
                "Container VM",
                Scope::Containers,
            )
        } else if let Some(name) = label("smol.kubernetes.name") {
            (name.clone(), "Kubernetes VM", Scope::Linux)
        } else if label("smolvm.engine.builder")
            .or_else(|| label("smolvm.engine/builder"))
            .is_some_and(|v| !v.is_empty())
        {
            (m.name.clone(), "Build VM", Scope::Containers)
        } else if label("smolvm.engine/base").is_some()
            && label("smolvm.engine/base-engine").is_some()
        {
            (m.name.clone(), "Shared base VM", Scope::Containers)
        } else {
            (m.name.clone(), "Machine", Scope::Linux)
        };
        rows.push(Attribution {
            scope,
            name,
            kind: kind.into(),
            pid,
            vcpus: Some(m.cpus),
            memory_limit_mib: Some(m.memory_mib),
            cpu: None,
            memory: None,
            read: None,
            write: None,
        });
    }
    rows.push(Attribution {
        scope: Scope::Studio,
        name: "Smol Studio".into(),
        kind: "Desktop app".into(),
        pid: std::process::id(),
        vcpus: None,
        memory_limit_mib: None,
        cpu: None,
        memory: None,
        read: None,
        write: None,
    });
    rows
}

struct Collector {
    disks: Disks,
    processes: processes::Reader,
    previous: BTreeMap<u32, processes::Counters>,
    last: Option<Instant>,
    names: BTreeMap<String, String>,
    names_at: Option<Instant>,
}
impl Collector {
    fn new() -> Self {
        Self {
            disks: Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing()),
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
        let path = runtime
            .state_dir
            .clone()
            .or_else(|| directories::BaseDirs::new().map(|d| d.data_local_dir().to_path_buf()))
            .unwrap_or_else(|| std::path::PathBuf::from("/"));
        let disk = self
            .disks
            .list_mut()
            .iter_mut()
            .filter(|d| path.starts_with(d.mount_point()))
            .max_by_key(|d| d.mount_point().components().count());
        let disk = disk.and_then(|d| {
            d.refresh_specifics(DiskRefreshKind::nothing().with_storage())
                .then_some(d)
        });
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
        let at = Instant::now();
        let elapsed = self.last.map(|last| at.duration_since(last).as_secs_f64());
        for row in &mut rows {
            if let Some(c) = current.get(&row.pid) {
                row.memory = Some(c.memory);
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
            at,
            usage: Usage::by_scope(&rows, inventory.is_ok()),
            disk: disk.as_ref().map(|d| {
                (
                    d.total_space().saturating_sub(d.available_space()),
                    d.total_space(),
                )
            }),
            disk_name: disk
                .map(|d| d.mount_point().display().to_string())
                .unwrap_or_default(),
            rows,
            inventory_error: inventory.err(),
        };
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

pub struct Monitor {
    wake: Arc<dyn Fn() + Send + Sync>,
    worker: Option<Worker>,
    runtime: Option<Runtime>,
    next: Option<Instant>,
    pending: bool,
    pub active: bool,
    pub history: VecDeque<Sample>,
    pub error: Option<String>,
}
impl Monitor {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wake: Arc::new(wake),
            worker: None,
            runtime: None,
            next: None,
            pending: false,
            active: false,
            history: VecDeque::new(),
            error: None,
        }
    }
    pub fn update(&mut self, runtime: &Runtime, active: bool, now: Instant) {
        if self.runtime.as_ref() != Some(runtime) {
            self.worker = None;
            self.pending = false;
            self.next = None;
            self.history.clear();
            self.error = None;
            self.runtime = Some(runtime.clone());
        }
        self.active = active;
        while self
            .history
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.at) > WINDOW)
        {
            self.history.pop_front();
        }
        if !active {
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
                    self.next = Some(now + INTERVAL);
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
                self.next = Some(now + INTERVAL);
                self.history.push_back(sample);
                while self.history.len() > 60 {
                    self.history.pop_front();
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("Resource collection stopped; retrying.".into());
                self.worker = None;
                self.pending = false;
                self.next = Some(now + INTERVAL);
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
                self.next = Some(now + INTERVAL);
            }
        }
    }
    pub fn repaint_after(&self, now: Instant) -> Option<Duration> {
        (self.active && !self.pending).then(|| {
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
        std::fs::write(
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
        assert!(first.usage(Scope::All).cpu.is_none());
        assert!(first.rows[0].cpu.is_none() && first.rows[0].read.is_none());
        assert!(first.usage(Scope::All).memory.is_some_and(|v| v > 0));
        assert!(first.disk.is_some());
        thread::sleep(Duration::from_millis(300));
        let second = collector.sample(&runtime, &cancel);
        assert_eq!(second.usage(Scope::All).cpu, second.rows[0].cpu);
        assert!(second.rows[0].cpu.is_some_and(|v| v >= 0.0));
        assert!(second.rows[0].memory.is_some_and(|v| v > 0));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("args")).unwrap(),
            "[machine]\n[ls]\n[--json]\n"
        );
        std::fs::write(dir.path().join("machines"), "invalid").unwrap();
        let failed = collector.sample(&runtime, &cancel);
        assert!(failed.inventory_error.is_some() && failed.usage(Scope::All).io.is_none());
        assert!(
            failed.usage(Scope::All).memory.is_none(),
            "an incomplete inventory cannot report a process total"
        );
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
        assert_eq!(
            (rows[0].vcpus, rows[0].memory_limit_mib),
            (Some(8), Some(8192))
        );
        assert!(rows.last().unwrap().memory_limit_mib.is_none());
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
        let totals = Usage::by_scope(&rows, true);
        assert_eq!(totals[Scope::All as usize].cpu, Some(165.0));
        assert_eq!(totals[Scope::Linux as usize].cpu, Some(125.0));
        assert_eq!(totals[Scope::Containers as usize].cpu, Some(37.0));
        assert_eq!(totals[Scope::Containers as usize].io, Some(6.0));
        assert_eq!(totals[Scope::Studio as usize].memory, Some(256));
        rows[0].cpu = None;
        let partial = Usage::by_scope(&rows, true);
        assert!(partial[Scope::All as usize].cpu.is_none());
        assert_eq!(partial[Scope::Containers as usize].cpu, Some(37.0));
        assert_eq!(
            Usage::by_scope(&[], true)[Scope::Linux as usize].cpu,
            Some(0.0)
        );
    }
    #[test]
    fn hiding_cancels_reader_and_stops_scheduling_without_touching_workloads() {
        let (dir, runtime) = fixture();
        let mut monitor = Monitor::new(|| {});
        let now = Instant::now();
        monitor.update(&runtime, false, now);
        assert!(monitor.worker.is_none() && monitor.repaint_after(now).is_none());
        monitor.update(&runtime, true, now);
        until(|| {
            monitor.update(&runtime, true, now);
            !monitor.history.is_empty()
        });
        assert_eq!(monitor.repaint_after(now), Some(INTERVAL));
        monitor.update(&runtime, true, now + Duration::from_secs(1));
        assert!(!monitor.pending);
        std::fs::write(dir.path().join("hold"), "").unwrap();
        monitor.update(&runtime, true, now + INTERVAL);
        until(|| dir.path().join("started").exists());
        let pid: i32 = std::fs::read_to_string(dir.path().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        monitor.update(&runtime, false, now + INTERVAL);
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
        monitor.update(&other, false, now + INTERVAL);
        assert!(monitor.history.is_empty());
    }
}
