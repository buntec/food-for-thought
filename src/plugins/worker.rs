//! One child per evaluation. Only the host reads plugin files.
use std::io::{self, Read};
use std::path::Path;
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

use super::{Hook, Manifest, SOURCE_LIMIT, vm};

// Bound aggregate VM memory across concurrent refreshes.
pub(super) const MAX_WORKERS: usize = 4;
static SLOTS: Semaphore = Semaphore::const_new(MAX_WORKERS);

pub(super) async fn evaluate(
    executable: &Path,
    name: &str,
    source: &[u8],
    hook: Option<Hook>,
) -> Result<Manifest, String> {
    let _slot = SLOTS.acquire().await.unwrap();
    let mut cmd = Command::new(executable);
    cmd.arg("plugin-worker")
        .arg(name)
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(hook) = hook {
        cmd.arg(hook.key());
    }
    let run = async {
        let mut child = cmd.spawn()?;
        child.stdin.take().unwrap().write_all(source).await?;
        child.wait_with_output().await
    };
    let output = tokio::time::timeout(Duration::from_secs(2), run)
        .await
        .map_err(|_| "?: plugin worker unresponsive (time limit exceeded)".to_owned())?
        .map_err(|e| format!("1: plugin worker: {e}"))?;
    if !output.status.success() {
        return Err(format!("1: plugin worker stopped ({})", output.status));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("1: invalid worker response: {e}"))?
}

#[doc(hidden)]
pub fn run_worker(name: &str, hook: Option<Hook>) -> io::Result<()> {
    let mut source = String::new();
    io::stdin()
        .take(SOURCE_LIMIT + 1)
        .read_to_string(&mut source)?;
    if source.len() as u64 > SOURCE_LIMIT {
        return Err(io::Error::other("plugin too large"));
    }
    // Keep the worker main thread as watchdog and sole protocol writer.
    // Returning from main terminates even a detached, stuck native call.
    let line = Arc::new(AtomicUsize::new(1));
    let observed = line.clone();
    let name = name.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let _ = tx.send(vm::execute(&name, &source, hook, observed));
        })?;
    let result = match rx.recv_timeout(Duration::from_millis(1500)) {
        Ok(result) => result,
        Err(reason) => {
            let detail = match reason {
                mpsc::RecvTimeoutError::Timeout => "plugin worker time limit exceeded",
                mpsc::RecvTimeoutError::Disconnected => "plugin VM stopped unexpectedly",
            };
            Err(format!("{}: {detail}", line.load(Ordering::Relaxed)))
        }
    };
    serde_json::to_writer(io::stdout(), &result)?;
    Ok(())
}
