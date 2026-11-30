//! Ownership of a local service includes subprocesses spawned by its launcher.
mod listener;
pub use listener::LoopbackListener;

use std::{io, os::unix::process::ExitStatusExt, process::ExitStatus, time::Duration};
use tokio::{
    process::{Child, Command},
    time::{Instant, sleep_until},
};

pub struct ProcessGroup {
    leader: Child,
    pgid: Option<libc::pid_t>,
}

fn only_leader_left(pgid: libc::pid_t, members: &mut [libc::pid_t]) -> io::Result<bool> {
    // libproc also returns zero on failure. errno distinguishes that from an empty group.
    let count = unsafe {
        *libc::__error() = 0;
        libc::proc_listpgrppids(
            pgid,
            members.as_mut_ptr().cast(),
            std::mem::size_of_val(members) as i32,
        )
    };
    if count <= 0 {
        let error = io::Error::last_os_error();
        if count < 0 || error.raw_os_error() != Some(0) {
            return Err(error);
        }
    }
    Ok(members
        .get(..count as usize)
        .is_some_and(|pids| pids.iter().all(|pid| *pid == pgid)))
}

impl ProcessGroup {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let leader = command.process_group(0).kill_on_drop(true).spawn()?;
        let pgid = leader.id().expect("new child has a process id") as libc::pid_t;
        Ok(Self {
            leader,
            pgid: Some(pgid),
        })
    }

    // The child is exclusively ours. WNOWAIT leaves even an exited leader in the
    // process table, reserving its PID/PGID until the last group signal is sent.
    pub fn status(&self) -> io::Result<Option<ExitStatus>> {
        let Some(pid) = self.pgid else {
            return Ok(None);
        };
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { info.si_pid() } == 0 {
            return Ok(None);
        }
        let code = unsafe { info.si_status() };
        let status = match info.si_code {
            libc::CLD_EXITED => code << 8,
            libc::CLD_DUMPED => code | 0x80,
            _ => code,
        };
        Ok(Some(ExitStatus::from_raw(status)))
    }

    fn signal(&self, signal: libc::c_int) -> io::Result<()> {
        if let Some(pgid) = self.pgid {
            // SAFETY: while pgid is Some we have never reaped the leader.
            if unsafe { libc::kill(-pgid, signal) } < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// An exited launcher can still own live descendants.
    pub fn finished_status(&self) -> io::Result<Option<ExitStatus>> {
        let Some(status) = self.status()? else {
            return Ok(None);
        };
        let pgid = self.pgid.expect("observed leader");
        Ok(only_leader_left(pgid, &mut [0; 16])?.then_some(status))
    }

    pub async fn stop(&mut self) -> io::Result<()> {
        self.stop_with_grace(Duration::from_millis(300), Duration::from_secs(2))
            .await
    }

    async fn stop_with_grace(&mut self, term: Duration, kill: Duration) -> io::Result<()> {
        if self.pgid.is_none() {
            return Ok(());
        }
        let kill_at = Instant::now() + term;
        let deadline = kill_at + kill;
        let mut sent_term = false;
        loop {
            if self.finished_status()?.is_some() && self.leader.try_wait()?.is_some() {
                // No suspension between reaping the leader and retiring its numeric PGID.
                self.pgid = None;
                return Ok(());
            }
            let now = Instant::now();
            if now >= kill_at || !sent_term {
                let signal = if now >= kill_at {
                    libc::SIGKILL
                } else {
                    libc::SIGTERM
                };
                match self.signal(signal) {
                    Ok(()) => sent_term = true,
                    // Darwin may reject another signal after SIGKILL but before waitid sees the exit.
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied && now < deadline => (),
                    Err(e) => return Err(e),
                }
            }
            if now >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "等待进程组退出超时",
                ));
            }
            sleep_until((now + Duration::from_millis(15)).min(deadline)).await;
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        let _ = self.signal(libc::SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::sleep;

    #[tokio::test]
    async fn stop_reaches_a_term_resistant_descendant_after_the_launcher_exits() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(dir.path()).args([
            "-c",
            r#" /bin/sh -c 'trap "" TERM; echo $$ > pid; exec /bin/sleep 60' & exit 0 "#,
        ]);
        let mut group = ProcessGroup::spawn(&mut cmd)?;
        let pid = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if group.status()?.is_some()
                    && let Some(pid) = std::fs::read_to_string(dir.path().join("pid"))
                        .ok()
                        .and_then(|s| s.trim().parse::<i32>().ok())
                {
                    break Ok::<_, io::Error>(pid);
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        let leader = group.pgid.unwrap();
        assert!(group.status()?.unwrap().success());
        // A second non-consuming wait still sees the same waitable child.
        assert!(group.status()?.unwrap().success());
        assert_eq!(group.leader.id(), Some(leader as u32));
        group.stop().await?;
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(leader, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        Ok(())
    }
    #[test]
    fn a_failed_native_membership_query_is_not_an_empty_group() {
        // macOS returns zero and sets ENOMEM for a zero-length output buffer.
        let pid = unsafe { libc::getpgrp() };
        let error = only_leader_left(pid, &mut []).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOMEM));
    }

    #[tokio::test]
    async fn an_expired_stop_deadline_preserves_the_group_for_a_retry() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(dir.path()).args([
            "-c",
            r#"trap '' TERM; echo ready > ready; exec /bin/sleep 60"#,
        ]);
        let mut group = ProcessGroup::spawn(&mut cmd)?;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dir.path().join("ready").exists() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let error = group
            .stop_with_grace(Duration::ZERO, Duration::ZERO)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(group.pgid.is_some());
        tokio::time::timeout(Duration::from_secs(3), group.stop()).await??;
        assert!(group.pgid.is_none());
        group.stop().await
    }
}
