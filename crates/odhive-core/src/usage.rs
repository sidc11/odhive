//! CPU and memory use of running instances.
//!
//! An instance is its `odoo-bin` process and every process below it (Odoo's
//! workers, its gevent process). CPU use is measured between two samples, so
//! the first sample of a process reports 0 %.
//!
//! An instance whose Odoo runs in a container has no host process tree of
//! its own here: its figures come from the engine's samples
//! ([`crate::container::odoo::stats`]) through
//! [`UsageMonitor::containers`], with CPU use worked out the same way.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::container::odoo::stats::ContainerSample;

/// Samples closer together than this reuse the previous one: CPU use over a
/// very short window says little, and many clients may ask at once.
pub const MIN_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// Resource use of one process tree.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Usage {
    /// CPU use since the previous sample, in percent of one core (can exceed
    /// 100 on several cores).
    pub cpu_percent: f32,
    /// Resident memory, in bytes.
    pub memory_bytes: u64,
    /// Processes in the tree.
    pub processes: u32,
    /// When the root process started, in seconds since the Unix epoch.
    pub started_at: u64,
}

/// Keeps the process table between samples, which CPU use needs.
#[derive(Debug)]
pub struct UsageMonitor {
    system: Option<System>,
    sampled: Option<Instant>,
    /// Per container id: the sample CPU use is measured from, and the CPU
    /// use reported last.
    containers: HashMap<String, (ContainerSample, f32)>,
}

/// Percent of one core used between `from` and `to` (0 when no time
/// passed or the counter went back).
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn cpu_percent(from: &ContainerSample, to: &ContainerSample) -> f32 {
    let wall = to.read_nanos.saturating_sub(from.read_nanos);
    if wall == 0 {
        return 0.0;
    }
    let used = to.cpu_total_nanos.saturating_sub(from.cpu_total_nanos);
    (used as f64 / wall as f64 * 100.0) as f32
}

impl Default for UsageMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl UsageMonitor {
    /// A monitor with no samples yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            system: None,
            sampled: None,
            containers: HashMap::new(),
        }
    }

    /// Use of instance containers from one engine sample each, keyed as
    /// given. CPU use is measured from the previous sample of the same
    /// container id (0 on the first); a sample less than
    /// [`MIN_SAMPLE_INTERVAL`] after it reports the previous figure and keeps
    /// the older sample to measure from. Containers missing from `samples`
    /// are forgotten.
    pub fn containers<K: Eq + std::hash::Hash>(
        &mut self,
        samples: HashMap<K, ContainerSample>,
    ) -> HashMap<K, Usage> {
        let mut kept = HashMap::with_capacity(samples.len());
        let mut out = HashMap::with_capacity(samples.len());
        for (key, sample) in samples {
            let (base, cpu) = match self.containers.remove(&sample.id) {
                Some((prev, last))
                    if sample.read_nanos.saturating_sub(prev.read_nanos)
                        < MIN_SAMPLE_INTERVAL.as_nanos() =>
                {
                    (prev, last)
                }
                Some((prev, _)) => {
                    let cpu = cpu_percent(&prev, &sample);
                    (sample.clone(), cpu)
                }
                None => (sample.clone(), 0.0),
            };
            out.insert(
                key,
                Usage {
                    cpu_percent: cpu,
                    memory_bytes: sample.memory_bytes,
                    processes: sample.processes,
                    started_at: sample.started_at,
                },
            );
            kept.insert(sample.id, (base, cpu));
        }
        self.containers = kept;
        out
    }

    /// Use of the process trees rooted at `roots`, keyed by root pid. A root
    /// that does not run is left out. Refreshes the process table unless the
    /// last refresh is less than [`MIN_SAMPLE_INTERVAL`] old. Returns an
    /// empty map when the process table cannot be read.
    pub fn sample(&mut self, roots: &[u32]) -> HashMap<u32, Usage> {
        if roots.is_empty() {
            return HashMap::new();
        }
        let fresh = self
            .sampled
            .is_some_and(|at| at.elapsed() < MIN_SAMPLE_INTERVAL);
        if self.system.is_none() {
            self.system = System::new().ok();
        }
        let Some(system) = self.system.as_mut() else {
            return HashMap::new();
        };
        if !fresh {
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_cpu().with_memory(),
            );
            self.sampled = Some(Instant::now());
        }
        trees(system, roots)
    }
}

fn trees(system: &System, roots: &[u32]) -> HashMap<u32, Usage> {
    // Threads are listed as processes on Linux; they share their process's
    // memory and CPU figures, so counting them would count twice.
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, process) in system.processes() {
        if process.thread_kind().is_some() {
            continue;
        }
        if let Some(parent) = process.parent() {
            children.entry(parent).or_default().push(*pid);
        }
    }
    let mut out = HashMap::with_capacity(roots.len());
    for &root in roots {
        let root_pid = Pid::from_u32(root);
        let Some(process) = system.process(root_pid) else {
            continue;
        };
        let mut usage = Usage {
            cpu_percent: 0.0,
            memory_bytes: 0,
            processes: 0,
            started_at: process.start_time(),
        };
        let mut seen = HashSet::new();
        let mut stack = vec![root_pid];
        while let Some(pid) = stack.pop() {
            if !seen.insert(pid) {
                continue;
            }
            if let Some(p) = system.process(pid) {
                usage.cpu_percent += p.cpu_usage();
                usage.memory_bytes += p.memory();
                usage.processes += 1;
            }
            if let Some(kids) = children.get(&pid) {
                stack.extend(kids.iter().copied());
            }
        }
        out.insert(root, usage);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn no_roots_needs_no_sample() {
        let mut monitor = UsageMonitor::new();
        assert!(monitor.sample(&[]).is_empty());
        assert!(monitor.sampled.is_none());
    }

    #[test]
    fn own_process_is_measured() {
        let mut monitor = UsageMonitor::new();
        let me = std::process::id();
        let usage = monitor.sample(&[me])[&me];
        assert!(usage.processes >= 1);
        assert!(usage.memory_bytes > 0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(usage.started_at <= now && usage.started_at > now - 3600);
    }

    #[test]
    fn children_are_counted_and_missing_roots_left_out() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut monitor = UsageMonitor::new();
        let me = std::process::id();
        let alone = {
            let mut solo = UsageMonitor::new();
            solo.sample(&[child.id()])[&child.id()]
        };
        assert_eq!(alone.processes, 1);
        let out = monitor.sample(&[me, u32::MAX - 1]);
        assert!(out[&me].processes >= 2, "{:?}", out[&me]);
        assert!(!out.contains_key(&(u32::MAX - 1)));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn sample(id: &str, read_secs: u64, cpu_secs: u64) -> ContainerSample {
        ContainerSample {
            id: id.to_owned(),
            read_nanos: u128::from(read_secs) * 1_000_000_000,
            cpu_total_nanos: cpu_secs * 1_000_000_000,
            memory_bytes: 300 << 20,
            processes: 3,
            started_at: 1_700_000_000,
        }
    }

    #[test]
    fn container_cpu_is_measured_between_samples() {
        let mut monitor = UsageMonitor::new();
        let first = monitor.containers(HashMap::from([("main", sample("c0ffee", 100, 50))]));
        assert_eq!(
            first["main"],
            Usage {
                cpu_percent: 0.0,
                memory_bytes: 300 << 20,
                processes: 3,
                started_at: 1_700_000_000,
            }
        );
        // 3 s of CPU in 2 s: 150 % of one core.
        let second = monitor.containers(HashMap::from([("main", sample("c0ffee", 102, 53))]));
        assert!(
            (second["main"].cpu_percent - 150.0).abs() < 0.01,
            "{second:?}"
        );
        // Half a second later: the same figure, measured from the older sample.
        let soon = monitor.containers(HashMap::from([(
            "main",
            ContainerSample {
                read_nanos: 102_500_000_000,
                cpu_total_nanos: 60_000_000_000,
                ..sample("c0ffee", 0, 0)
            },
        )]));
        assert!((soon["main"].cpu_percent - 150.0).abs() < 0.01, "{soon:?}");
        // 1 s of CPU in 4 s since the kept sample (102 s, 53 s).
        let later = monitor.containers(HashMap::from([("main", sample("c0ffee", 106, 54))]));
        assert!((later["main"].cpu_percent - 25.0).abs() < 0.01, "{later:?}");
    }

    #[test]
    fn a_new_container_starts_again_and_gone_ones_are_forgotten() {
        let mut monitor = UsageMonitor::new();
        monitor.containers(HashMap::from([
            ("main", sample("c0ffee", 100, 50)),
            ("test", sample("beef", 100, 10)),
        ]));
        // `main` was restarted (new id, counter from 0); `test` stopped.
        let out = monitor.containers(HashMap::from([("main", sample("d00d", 105, 1))]));
        assert_eq!(out["main"].cpu_percent, 0.0);
        assert_eq!(out.len(), 1);
        assert_eq!(monitor.containers.len(), 1);
        assert!(monitor.containers.contains_key("d00d"));
        // A counter that went back (or no time passed) is 0, never negative.
        let mut back = monitor;
        let out = back.containers(HashMap::from([("main", sample("d00d", 110, 0))]));
        assert_eq!(out["main"].cpu_percent, 0.0);
    }

    #[test]
    fn samples_close_together_reuse_the_table() {
        let mut monitor = UsageMonitor::new();
        let me = std::process::id();
        monitor.sample(&[me]);
        let first = monitor.sampled.unwrap();
        monitor.sample(&[me]);
        assert_eq!(monitor.sampled.unwrap(), first);
    }
}
