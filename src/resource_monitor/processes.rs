//! Read counters for known workload PIDs only, without arguments or environment.
use std::collections::BTreeMap;

fn runtime_process(name: &[u8]) -> bool {
    // SDK-created VMs can retain the paired CLI's process name after fork.
    name.starts_with(b"smolvm") || matches!(name, b"smol" | b"smol-bin")
}

pub(super) struct Counters {
    pub identity: u64,
    pub network: Option<u64>,
    pub cpu: u64,
    pub energy_nj: Option<u64>,
    pub memory: u64,
    pub read: Option<u64>,
    pub write: Option<u64>,
}

#[cfg(not(target_os = "macos"))]
#[derive(Default)]
pub(super) struct Reader(sysinfo::System);
#[cfg(not(target_os = "macos"))]
impl Reader {
    pub fn read(&mut self, ids: &[u32]) -> BTreeMap<u32, Counters> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate};
        let pids: Vec<_> = ids.iter().copied().map(Pid::from_u32).collect();
        let selected: std::collections::BTreeSet<_> = pids.iter().copied().collect();
        // A selective refresh only removes dead PIDs in its input. Retire the
        // old cache when workloads disappear so exited VMs don't accumulate
        // process records and open /proc files during a long monitoring session.
        if self.0.processes().keys().any(|pid| !selected.contains(pid)) {
            self.0 = sysinfo::System::new();
        }
        self.0.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_cpu()
                .with_memory()
                .with_disk_usage(),
        );
        ids.iter()
            .filter_map(|&pid| {
                let p = self.0.process(Pid::from_u32(pid))?;
                if pid != std::process::id()
                    && !runtime_process(p.name().to_string_lossy().as_bytes())
                {
                    return None;
                }
                let io = p.disk_usage();
                Some((
                    pid,
                    Counters {
                        network: None,
                        energy_nj: None,
                        identity: p.start_time().saturating_mul(1_000_000),
                        cpu: p.accumulated_cpu_time().saturating_mul(1_000_000),
                        memory: p.memory(),
                        read: Some(io.total_read_bytes),
                        write: Some(io.total_written_bytes),
                    },
                ))
            })
            .collect()
    }
}

// sysinfo's macOS process discovery also reads argv to obtain names. Use
// libproc's fixed-size counter/name records instead; no command-line inspection.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) struct Reader {
    _private: (),
}
#[cfg(target_os = "macos")]
impl Reader {
    pub fn read(&mut self, ids: &[u32]) -> BTreeMap<u32, Counters> {
        ids.iter()
            .filter_map(|&pid| read(pid).map(|c| (pid, c)))
            .collect()
    }
}
#[cfg(target_os = "macos")]
// libc relocates these stable Mach APIs to mach2; the OS API remains supported.
#[allow(deprecated)]
fn read(pid: u32) -> Option<Counters> {
    let pid_i32 = i32::try_from(pid).ok()?;
    // SAFETY: libproc receives correctly sized, zero-initialized POD buffers;
    // failed/partial calls are discarded before reading their contents.
    unsafe {
        let mut bsd: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of_val(&bsd) as i32;
        if libc::proc_pidinfo(
            pid_i32,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut bsd as *mut libc::proc_bsdinfo).cast(),
            size,
        ) != size
        {
            return None;
        }
        let name: Vec<u8> = bsd
            .pbi_comm
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| b as u8)
            .collect();
        if pid != std::process::id() && !runtime_process(&name) {
            return None;
        }
        let mut task: libc::proc_taskinfo = std::mem::zeroed();
        let size = std::mem::size_of_val(&task) as i32;
        if libc::proc_pidinfo(
            pid_i32,
            libc::PROC_PIDTASKINFO,
            0,
            (&mut task as *mut libc::proc_taskinfo).cast(),
            size,
        ) != size
        {
            return None;
        }
        let mut io: libc::rusage_info_v2 = std::mem::zeroed();
        let has_io = libc::proc_pid_rusage(
            pid_i32,
            libc::RUSAGE_INFO_V2,
            (&mut io as *mut libc::rusage_info_v2).cast(),
        ) == 0;
        #[cfg(target_arch = "aarch64")]
        let energy_nj = {
            unsafe extern "C" {
                fn studio_cpu_energy_nj(pid: libc::c_int) -> u64;
            }
            let energy = studio_cpu_energy_nj(pid_i32);
            (energy != u64::MAX).then_some(energy)
        };
        #[cfg(not(target_arch = "aarch64"))]
        let energy_nj = None;
        // Check the identity again so PID reuse between calls cannot combine
        // the old name with another process's measurements.
        let mut after: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of_val(&after) as i32;
        if libc::proc_pidinfo(
            pid_i32,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut after as *mut libc::proc_bsdinfo).cast(),
            size,
        ) != size
            || (after.pbi_start_tvsec, after.pbi_start_tvusec)
                != (bsd.pbi_start_tvsec, bsd.pbi_start_tvusec)
        {
            return None;
        }
        let mut timebase: libc::mach_timebase_info = std::mem::zeroed();
        if libc::mach_timebase_info(&mut timebase) != 0 || timebase.denom == 0 {
            return None;
        }
        // proc_taskinfo reports Mach absolute ticks (not nanoseconds on ARM).
        // Convert with wide arithmetic before comparing against wall time.
        let ticks = u128::from(task.pti_total_user) + u128::from(task.pti_total_system);
        let cpu =
            u64::try_from(ticks * u128::from(timebase.numer) / u128::from(timebase.denom)).ok()?;
        Some(Counters {
            network: None,
            energy_nj,
            identity: bsd
                .pbi_start_tvsec
                .saturating_mul(1_000_000)
                .saturating_add(bsd.pbi_start_tvusec),
            cpu,
            memory: task.pti_resident_size,
            read: has_io.then_some(io.ri_diskio_bytesread),
            write: has_io.then_some(io.ri_diskio_byteswritten),
        })
    }
}

#[cfg(target_os = "macos")]
pub(super) fn with_network(
    mut counters: BTreeMap<u32, Counters>,
    cancel: &std::sync::atomic::AtomicBool,
) -> BTreeMap<u32, Counters> {
    if counters.is_empty() {
        return counters;
    }
    let mut command = std::process::Command::new("/usr/bin/nettop");
    command.args(["-P", "-L", "1", "-n", "-x", "-J", "bytes_in,bytes_out"]);
    for pid in counters.keys() {
        command.arg("-p").arg(pid.to_string());
    }
    if let Ok(bytes) = crate::runtime::capture(
        &mut command,
        std::time::Duration::from_secs(2),
        1024 * 1024,
        cancel,
    ) {
        let output = String::from_utf8_lossy(&bytes);
        for line in output.lines().skip(1) {
            let mut fields = line.trim_end_matches(',').rsplitn(3, ',');
            let sent = fields.next().and_then(|s| s.parse::<u64>().ok());
            let received = fields.next().and_then(|s| s.parse::<u64>().ok());
            let pid = fields
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .and_then(|(_, pid)| pid.parse::<u32>().ok());
            if let Some(row) = pid.and_then(|id| counters.get_mut(&id)) {
                row.network = sent.zip(received).and_then(|(s, r)| s.checked_add(r));
            }
        }
    }
    counters
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn measured_network_bytes_increase_for_an_owned_socket() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        let pid = std::process::id();
        let mut reader = Reader::default();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut snapshot = || with_network(reader.read(&[pid]), &cancel)[&pid].network;
        let before = snapshot().unwrap_or(0);
        let buffer = [0u8; 8192];
        client.write_all(&buffer).unwrap();
        server.read_exact(&mut [0u8; 8192]).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        while snapshot().is_none_or(|n| n < before + 8192) {
            assert!(
                std::time::Instant::now() < deadline,
                "nettop did not report the test socket"
            );
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    #[cfg(unix)]
    #[test]
    fn cpu_counter_units_match_the_operating_system_under_load() {
        fn cpu_ns() -> u64 {
            // SAFETY: getrusage writes the correctly sized POD output buffer.
            unsafe {
                let mut usage: libc::rusage = std::mem::zeroed();
                assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut usage), 0);
                ((usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as u64 * 1_000_000
                    + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as u64)
                    * 1_000
            }
        }
        let pid = std::process::id();
        let mut reader = Reader::default();
        let before = reader.read(&[pid])[&pid].cpu;
        let cpu_before = cpu_ns();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < deadline {
            std::hint::spin_loop();
        }
        let after = reader.read(&[pid])[&pid].cpu;
        let expected = cpu_ns() - cpu_before;
        let ratio = (after - before) as f64 / expected as f64;
        assert!(
            (0.7..=1.3).contains(&ratio),
            "CPU counter / OS CPU time = {ratio}"
        );
    }
    #[test]
    fn measures_own_process_without_collecting_arguments_or_environment() {
        let mut reader = Reader::default();
        let before = reader.read(&[std::process::id()]);
        let c = &before[&std::process::id()];
        assert!(c.memory > 0);
        assert!(c.identity > 0);
        assert!(reader.read(&[u32::MAX]).is_empty());
        #[cfg(not(target_os = "macos"))]
        assert!(reader.0.processes().is_empty());
    }
}
