//! Process limits for the commands the `bash` tool runs.
//!
//! Measured in step 6+ (docs/steps/06b-process-limits.md): under gVisor every guest process costs
//! about 1 MiB of the pod's memory, so an unlimited fork bomb reaches the memory limit within
//! seconds and the cgroup OOM killer takes out gVisor's kernel (`gvisor_sentry`): the whole
//! sandbox, relay included, dies and restarts. gVisor does enforce `RLIMIT_NPROC`, so:
//!
//! - every command runs with `RLIMIT_NPROC` = `max_procs` (soft and hard): a fork bomb gets
//!   EAGAIN ("fork: Resource temporarily unavailable") long before the memory limit, and the
//!   sandbox survives;
//! - after every command, all other processes of the tool user are killed (`sweep`). The limit
//!   counts every process of the user, so a process that escaped the command's process group
//!   (`setsid`) would otherwise hold slots and starve every later command.

use std::path::Path;

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessLimits {
    /// `RLIMIT_NPROC` for commands; `None` leaves the inherited limit.
    pub max_procs: Option<u64>,
    /// Kill every other process of this user after each command. Only for the sandbox, where
    /// the executor's user runs nothing else: on a developer machine it would kill the
    /// developer's own processes.
    pub sweep_after_command: bool,
}

/// Apply `RLIMIT_NPROC` in the child, between fork and exec.
pub fn set_nproc(limit: u64) -> std::io::Result<()> {
    let rl = libc::rlimit {
        rlim_cur: limit as libc::rlim_t,
        rlim_max: limit as libc::rlim_t,
    };
    // SAFETY: plain syscall on a stack value; async-signal-safe, as required in pre_exec.
    if unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &rl) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Kill every process under `proc_root` owned by `uid`, except `me` and PID 1 (the container's
/// init, tini). Returns how many were signalled. `kill` is the signal function, injectable for
/// tests.
pub fn sweep(proc_root: &Path, uid: u32, me: u32, mut kill: impl FnMut(u32)) -> usize {
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return 0;
    };
    let mut killed = 0;
    for entry in entries.filter_map(Result::ok) {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == me || pid == 1 {
            continue;
        }
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue; // already gone
        };
        // "Uid:\t<real>\t<effective>\t<saved>\t<fs>": the real UID is what RLIMIT_NPROC counts.
        let real_uid = status
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|u| u.parse::<u32>().ok());
        if real_uid == Some(uid) {
            kill(pid);
            killed += 1;
        }
    }
    killed
}

/// [`sweep`] over the real `/proc` for the current user, with SIGKILL.
pub fn sweep_own_processes() -> usize {
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    sweep(Path::new("/proc"), uid, std::process::id(), |pid| {
        // SAFETY: plain syscall; ESRCH (already gone) is fine.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_proc(dir: &Path, pid: u32, uid: u32) {
        let p = dir.join(pid.to_string());
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(
            p.join("status"),
            format!("Name:\tsh\nPid:\t{pid}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
        )
        .unwrap();
    }

    #[test]
    fn sweep_kills_the_users_other_processes_only() {
        let dir = tempfile::tempdir().unwrap();
        fake_proc(dir.path(), 1, 1001); // init (tini): spared
        fake_proc(dir.path(), 7, 1001); // the executor itself: spared
        fake_proc(dir.path(), 40, 1001); // a leftover command: killed
        fake_proc(dir.path(), 41, 1001); // a setsid escapee: killed
        fake_proc(dir.path(), 50, 1000); // another user (the relay): spared
        std::fs::create_dir(dir.path().join("self")).unwrap(); // non-numeric: ignored
        let mut killed = Vec::new();
        let n = sweep(dir.path(), 1001, 7, |pid| killed.push(pid));
        killed.sort();
        assert_eq!((n, killed), (2, vec![40, 41]));
    }
}
