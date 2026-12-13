//! Opt-in process-tree sampling. Working sets are summed, not unique physical pages.
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows_sys::Win32::System::{
    JobObjects::{
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
        JobObjectBasicProcessIdList, QueryInformationJobObject,
    },
    ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
    Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    },
};

const INTERVAL: Duration = Duration::from_millis(100);
const COMBINED_PEAK_WS_BUDGET: u64 = 150_000_000;
const NATIVE_POST_EXIT_WS_BUDGET: u64 = 30_000_000;

#[repr(C)]
struct ProcessList {
    assigned: u32,
    count: u32,
    ids: [usize; 64],
}

fn memory(handle: HANDLE) -> Option<(u64, u64)> {
    let mut info = PROCESS_MEMORY_COUNTERS_EX::default();
    info.cb = std::mem::size_of_val(&info) as u32;
    // SAFETY: valid process handle and correctly sized output structure.
    let ok = unsafe { K32GetProcessMemoryInfo(handle, (&raw mut info).cast(), info.cb) };
    (ok != 0).then_some((info.WorkingSetSize as u64, info.PrivateUsage as u64))
}

fn cpu(handle: HANDLE) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: each FILETIME is a separate writable output.
    let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    (ok != 0).then_some(ticks(kernel) + ticks(user))
}

#[derive(Default)]
struct Sample {
    player_ws: u64,
    child_ws: u64,
    player_private: u64,
    child_private: u64,
    player_cpu: u64,
    child_cpu: u64,
    complete: bool,
    tree_empty: bool,
}

fn sample_player() -> Sample {
    // SAFETY: pseudo-handle belongs to this process.
    let own = unsafe { GetCurrentProcess() };
    let mut result = Sample::default();
    let mut complete = true;
    if let Some((ws, private)) = memory(own) {
        result.player_ws = ws;
        result.player_private = private;
    } else {
        complete = false;
    }
    if let Some(ticks) = cpu(own) {
        result.player_cpu = ticks;
    } else {
        complete = false;
    }
    result.complete = complete;
    result
}

fn sample(job: &OwnedHandle) -> Sample {
    let handle = job.as_raw_handle().cast();
    let mut result = sample_player();
    let mut complete = result.complete;
    let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: the job handle is owned by the sampler; output size matches the class.
    let ok = unsafe {
        QueryInformationJobObject(
            handle,
            JobObjectBasicAccountingInformation,
            (&raw mut accounting).cast(),
            std::mem::size_of_val(&accounting) as u32,
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        result.child_cpu = (accounting.TotalUserTime + accounting.TotalKernelTime).max(0) as u64;
    } else {
        complete = false;
    }
    let mut list = ProcessList {
        assigned: 0,
        count: 0,
        ids: [0; 64],
    };
    // SAFETY: repr(C) matches the variable-size job PID list, including alignment.
    let ok = unsafe {
        QueryInformationJobObject(
            handle,
            JobObjectBasicProcessIdList,
            (&raw mut list).cast(),
            std::mem::size_of_val(&list) as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || list.assigned != list.count || list.count as usize > list.ids.len() {
        complete = false;
    } else {
        for &pid in &list.ids[..list.count as usize] {
            // SAFETY: query-only process access, closed after sampling.
            let process =
                unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid as u32) };
            if process.is_null() {
                complete = false;
                continue;
            }
            if let Some((ws, private)) = memory(process) {
                result.child_ws += ws;
                result.child_private += private;
            } else {
                complete = false;
            }
            unsafe { CloseHandle(process) };
        }
    }
    result.tree_empty = complete && list.count == 0 && accounting.ActiveProcesses == 0;
    result.complete = complete;
    result
}

/// At most two sequential jobs; retain accounting handles after termination
/// so cumulative child CPU includes both attempts. Job owners explicitly kill.
#[derive(Default)]
pub(super) struct RecoveryJobs {
    jobs: Vec<OwnedHandle>,
    done: bool,
}

impl RecoveryJobs {
    pub(super) fn add(&mut self, job: OwnedHandle) {
        self.jobs.push(job);
    }

    pub(super) fn done(&mut self) {
        self.done = true;
    }

    fn sample(&self) -> Sample {
        let mut total = sample_player();
        total.tree_empty = self.done && !self.jobs.is_empty();
        for job in &self.jobs {
            let s = sample(job);
            total.child_ws += s.child_ws;
            total.child_private += s.child_private;
            total.child_cpu += s.child_cpu;
            total.complete &= s.complete;
            total.tree_empty &= s.tree_empty;
        }
        total
    }
}

#[derive(Default)]
struct Summary {
    samples: u64,
    incomplete: u64,
    playback_samples: u64,
    sum_playback_ws: u64,
    max_player_ws: u64,
    max_child_ws: u64,
    max_total_ws: u64,
    max_total_private: u64,
    first_cpu: Option<u64>,
    last_cpu: u64,
    child_cpu: u64,
    post_exit_samples: u64,
    post_exit_sum_ws: u64,
    post_exit_max_ws: u64,
    post_exit_sum_private: u64,
    first_empty_ms: Option<u128>,
}

impl Summary {
    fn record(&mut self, s: Sample, playing: bool, elapsed_ms: u128) {
        self.samples += 1;
        if !s.complete {
            self.incomplete += 1;
            return;
        }
        let total = s.player_ws + s.child_ws;
        self.max_player_ws = self.max_player_ws.max(s.player_ws);
        self.max_child_ws = self.max_child_ws.max(s.child_ws);
        self.max_total_ws = self.max_total_ws.max(total);
        self.max_total_private = self
            .max_total_private
            .max(s.player_private + s.child_private);
        self.first_cpu.get_or_insert(s.player_cpu);
        self.last_cpu = s.player_cpu;
        self.child_cpu = self.child_cpu.max(s.child_cpu);
        if playing {
            self.playback_samples += 1;
            self.sum_playback_ws += total;
            if s.tree_empty {
                self.first_empty_ms.get_or_insert(elapsed_ms);
                self.post_exit_samples += 1;
                self.post_exit_sum_ws += s.player_ws;
                self.post_exit_max_ws = self.post_exit_max_ws.max(s.player_ws);
                self.post_exit_sum_private += s.player_private;
            }
        }
    }

    fn report(&self, wall: f64) {
        let player_cpu =
            self.last_cpu
                .saturating_sub(self.first_cpu.unwrap_or(self.last_cpu)) as f64
                / 10_000_000.0;
        let child_cpu = self.child_cpu as f64 / 10_000_000.0;
        println!(
            "bench_resources={}",
            serde_json::json!({
                "sample_interval_ms": 100,
                "samples": self.samples,
                "incomplete_samples": self.incomplete,
                "playback_samples": self.playback_samples,
                "sampled_player_peak_ws": self.max_player_ws,
                "sampled_resolver_tree_peak_ws": self.max_child_ws,
                "sampled_combined_peak_ws": self.max_total_ws,
                "combined_peak_ws_budget_bytes": COMBINED_PEAK_WS_BUDGET,
                "sampled_combined_peak_ws_within_budget": (self.samples > self.incomplete)
                    .then_some(self.max_total_ws < COMBINED_PEAK_WS_BUDGET),
                "sampled_combined_peak_private": self.max_total_private,
                "mean_playback_combined_ws": self.sum_playback_ws.checked_div(self.playback_samples),
                "player_cpu_seconds": player_cpu,
                "resolver_tree_cpu_seconds": child_cpu,
                "player_cpu_one_core_percent": 100.0 * player_cpu / wall.max(0.001),
                "resolver_cpu_one_core_percent": 100.0 * child_cpu / wall.max(0.001),
                "sample_window_seconds": wall,
                "resolver_tree_empty_first_sample_ms": self.first_empty_ms,
                "post_resolver_exit_playback_samples": self.post_exit_samples,
                "post_resolver_exit_mean_player_ws": self.post_exit_sum_ws.checked_div(self.post_exit_samples),
                "native_post_exit_mean_ws_budget_bytes": NATIVE_POST_EXIT_WS_BUDGET,
                "native_post_exit_mean_ws_within_budget": self.post_exit_sum_ws.checked_div(self.post_exit_samples)
                    .map(|mean| mean < NATIVE_POST_EXIT_WS_BUDGET),
                "post_resolver_exit_peak_player_ws": (self.post_exit_samples != 0).then_some(self.post_exit_max_ws),
                "post_resolver_exit_mean_player_private": self.post_exit_sum_private.checked_div(self.post_exit_samples),
            })
        );
    }
}

pub struct Monitor {
    playing: Arc<AtomicBool>,
    stop: mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Monitor {
    pub(super) fn start(job: OwnedHandle) -> Self {
        Self::start_with(move || sample(&job))
    }

    pub(super) fn start_recovery(jobs: Arc<Mutex<RecoveryJobs>>) -> Self {
        Self::start_with(move || jobs.lock().unwrap().sample())
    }

    fn start_with(sampler: impl Fn() -> Sample + Send + 'static) -> Self {
        let playing = Arc::new(AtomicBool::new(false));
        let flag = playing.clone();
        let (stop, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let start = Instant::now();
            let mut summary = Summary::default();
            loop {
                summary.record(
                    sampler(),
                    flag.load(Ordering::Acquire),
                    start.elapsed().as_millis(),
                );
                if rx.recv_timeout(INTERVAL) != Err(mpsc::RecvTimeoutError::Timeout) {
                    break;
                }
            }
            summary.record(
                sampler(),
                flag.load(Ordering::Acquire),
                start.elapsed().as_millis(),
            );
            summary.report(start.elapsed().as_secs_f64());
        });
        Self {
            playing,
            stop,
            worker: Some(worker),
        }
    }

    pub fn mark_playing(&self) {
        self.playing.store(true, Ordering::Release);
    }

    pub fn finish(mut self) {
        self.join();
    }

    fn join(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_exit_excludes_live_and_incomplete_samples() {
        let mut summary = Summary::default();
        summary.record(
            Sample {
                player_ws: 20,
                child_ws: 100,
                complete: true,
                ..Sample::default()
            },
            true,
            10,
        );
        summary.record(
            Sample {
                player_ws: 999,
                tree_empty: true,
                ..Sample::default()
            },
            true,
            20,
        );
        summary.record(
            Sample {
                player_ws: 15,
                player_private: 5,
                complete: true,
                tree_empty: true,
                ..Sample::default()
            },
            true,
            30,
        );
        assert_eq!(summary.post_exit_samples, 1);
        assert_eq!(summary.post_exit_sum_ws, 15);
        assert_eq!(summary.post_exit_sum_private, 5);
        assert_eq!(summary.first_empty_ms, Some(30));
    }

    #[test]
    fn simultaneous_peak_is_not_sum_of_separate_peaks() {
        let mut summary = Summary::default();
        for (player, child) in [(20, 10), (10, 30)] {
            summary.record(
                Sample {
                    player_ws: player,
                    child_ws: child,
                    complete: true,
                    ..Sample::default()
                },
                true,
                0,
            );
        }
        summary.record(
            Sample {
                player_ws: 999,
                ..Sample::default()
            },
            true,
            0,
        );
        assert_eq!(summary.max_total_ws, 40);
        assert_eq!(summary.max_player_ws + summary.max_child_ws, 50);
        assert_eq!(summary.incomplete, 1);
        assert_eq!(summary.sum_playback_ws / summary.playback_samples, 35);
    }
}
