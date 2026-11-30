use super::ProcessGroup;
use std::{io, time::Duration};
use tokio::{process::Command, time::timeout};

#[derive(PartialEq, Eq)]
pub enum LoopbackListener {
    Vacant,
    Owned(Vec<String>),
    External,
}

impl ProcessGroup {
    /// Inspect IPv4 TCP listeners on the endpoint used by both local model launchers.
    pub async fn loopback_listener(&self, port: u16) -> io::Result<LoopbackListener> {
        let pgid = self.pgid.ok_or(io::ErrorKind::NotFound)?;
        let query = Command::new("/usr/sbin/lsof")
            .args([
                "-nPw",
                "-a",
                "-sTCP:LISTEN",
                &format!("-i4TCP:{port}"),
                "-Fgdn",
            ])
            .kill_on_drop(true)
            .output();
        let output = timeout(Duration::from_secs(2), query).await??;
        if !output.status.success() {
            // macOS lsof exits 1 with no output when the selection is empty.
            if output.status.code() == Some(1)
                && output.stdout.is_empty()
                && output.stderr.is_empty()
            {
                return Ok(LoopbackListener::Vacant);
            }
            return Err(io::Error::other(format!("lsof: {}", output.status)));
        }
        let fields = std::str::from_utf8(&output.stdout)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(classify(fields, pgid, port))
    }
}

fn classify(fields: &str, pgid: libc::pid_t, port: u16) -> LoopbackListener {
    let group = format!("g{pgid}");
    let loopback = format!("n127.0.0.1:{port}");
    let wildcard = format!("n*:{port}");
    let mut owned = false;
    let mut device = None;
    let mut sockets = Vec::new();
    for field in fields.lines() {
        if field.starts_with('p') {
            owned = false;
        } else if field.starts_with('g') {
            owned = field == group;
        } else if field.starts_with('f') {
            device = None;
        } else if let Some(id) = field.strip_prefix('d') {
            // Darwin supplies an opaque socket identifier in the device field.
            device = Some(id);
        } else if field == loopback || field == wildcard {
            let Some(id) = device.filter(|id| owned && !id.is_empty()) else {
                return LoopbackListener::External;
            };
            sockets.push(id.to_owned());
        }
    }
    if sockets.is_empty() {
        return LoopbackListener::Vacant;
    }
    sockets.sort_unstable();
    sockets.dedup();
    LoopbackListener::Owned(sockets)
}
