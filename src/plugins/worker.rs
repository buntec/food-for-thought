//! One child per evaluation. Frame every pipe message with a big-endian length.
//! Send page bodies separately so JSON escaping cannot multiply their size.
use super::{
    Diagnostic, Hook, Host, Manifest, SOURCE_LIMIT,
    host::{Reply, Request},
    vm,
};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

pub(super) const MAX_WORKERS: usize = 4;
// Bound resident memory separately from execution. An idle worker waits
// for parent I/O on stdin and needs no execution slot until we reply.
pub(super) const MAX_PROCESSES: usize = 8;
static PROCESSES: Semaphore = Semaphore::const_new(MAX_PROCESSES);
static SLOTS: Semaphore = Semaphore::const_new(MAX_WORKERS);
pub(super) const FRAME: usize = 2 * 1024 * 1024;
pub(super) const CALLS: usize = 128;
pub(super) const IO_TIME: Duration = Duration::from_secs(35);
type Output = Result<(Manifest, super::json::Data), Diagnostic>;

#[derive(Serialize, Deserialize)]
enum Message {
    Call(Request, usize),
    Done(Output),
}

pub(super) struct Input<'a> {
    /// None gives the hook its normal inputs without access to parent services.
    pub host: Option<&'a Host>,
    pub config: &'a serde_json::Value,
    pub entry: &'a serde_json::Value,
}

// A large article or escaped config can exceed the wire limit even if
// the original text fits. Stop before building an oversized parent buffer.
#[derive(Default)]
struct Arguments(Vec<u8>);

impl Write for Arguments {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > FRAME - self.0.len() {
            return Err(io::Error::other("plugin input size limit exceeded"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn send(pipe: &mut tokio::process::ChildStdin, data: &[u8]) -> io::Result<()> {
    pipe.write_u32(data.len() as u32).await?;
    pipe.write_all(data).await
}

pub(super) async fn evaluate(
    executable: &Path,
    name: &str,
    source: &[u8],
    hook: Option<Hook>,
    input: Option<Input<'_>>,
    approval: Option<&super::Approval>,
    rate_limit: &mut Option<crate::http::RateLimit>,
) -> Output {
    let _process = PROCESSES.acquire().await.unwrap();
    let mut slot = SLOTS.acquire().await.unwrap();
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
    let args = match &input {
        Some(i) => {
            let mut args = Arguments::default();
            serde_json::to_writer(&mut args, &(i.config, i.entry))
                .map_err(|e| Diagnostic::Worker(format!("1: {e}")))?;
            args.0
        }
        None => b"[{},{}]".to_vec(),
    };
    // Library unit tests have no fft executable. With an empty path, run
    // their local fixtures in the same Luau sandbox with no host services.
    #[cfg(test)]
    if executable.as_os_str().is_empty() {
        return vm::execute(
            name,
            std::str::from_utf8(source).unwrap(),
            hook,
            Arc::new(AtomicUsize::new(1)),
            test_bridge(|_| Err("host unavailable".into())),
            std::str::from_utf8(&args).unwrap(),
        );
    }
    let mut deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut waits = IO_TIME;
    let mut line = 1;
    let run = async {
        let mut child = cmd.spawn()?;
        let mut writer = child.stdin.take().unwrap();
        let mut reader = child.stdout.take().unwrap();
        let mut reply = None;
        loop {
            let exchange = async {
                if let Some(mut result) = reply.take() {
                    let body = separate_body(&mut result);
                    send(&mut writer, &serde_json::to_vec(&result)?).await?;
                    send(&mut writer, body.as_bytes()).await?;
                } else {
                    send(&mut writer, source).await?;
                    send(&mut writer, &args).await?;
                }
                let size = reader.read_u32().await? as usize;
                if size > FRAME {
                    return Err(io::Error::other("worker frame too large"));
                }
                let mut data = vec![0; size];
                reader.read_exact(&mut data).await?;
                Ok::<Message, io::Error>(serde_json::from_slice(&data)?)
            };
            // Allocation failure can stop the worker during either half of a
            // transfer. Check its status even when writing the body failed.
            let message = tokio::time::timeout_at(deadline, async {
                match exchange.await {
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                        ) =>
                    {
                        let status = child.wait().await?;
                        let reason = if status.code() == Some(86) {
                            "plugin host memory limit exceeded"
                        } else {
                            "plugin worker stopped"
                        };
                        Ok(Message::Done(Err(Diagnostic::Worker(format!(
                            "{line}: {reason} ({status})"
                        )))))
                    }
                    result => result,
                }
            })
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
            match message {
                Message::Done(output) => return Ok(output),
                Message::Call(request, n) => {
                    line = n;
                    drop(slot);
                    let start = tokio::time::Instant::now();
                    let result = match input.as_ref().and_then(|i| i.host) {
                        Some(host) => {
                            tokio::time::timeout(
                                waits,
                                host.serve(name, request, line, approval, rate_limit),
                            )
                            .await
                        }
                        None => Ok(Err("host unavailable".into())),
                    };
                    let elapsed = start.elapsed();
                    if result.is_err() || elapsed >= waits {
                        return Ok(Err(Diagnostic::Worker(format!(
                            "{line}: plugin I/O time limit exceeded"
                        ))));
                    }
                    waits -= elapsed;
                    slot = SLOTS.acquire().await.unwrap();
                    deadline += start.elapsed();
                    reply = result.ok();
                }
            }
        }
    };
    run.await.map_err(|e: io::Error| {
        if e.kind() == io::ErrorKind::TimedOut {
            Diagnostic::Worker("?: plugin worker unresponsive (time limit exceeded)".into())
        } else {
            Diagnostic::Worker(format!("1: plugin worker: {e}"))
        }
    })?
}

fn separate_body(result: &mut Reply) -> String {
    match result {
        Ok((_, Some(body))) => std::mem::take(body),
        _ => String::new(),
    }
}

fn receive(max: usize) -> io::Result<String> {
    let mut input = io::stdin().lock();
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let size = u32::from_be_bytes(prefix) as usize;
    if size > max {
        return Err(io::Error::other("plugin input too large"));
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(io::Error::other)
}

fn emit(message: Message) -> io::Result<()> {
    let bytes = serde_json::to_vec(&message)?;
    let mut out = io::stdout().lock();
    out.write_all(&(bytes.len() as u32).to_be_bytes())?;
    out.write_all(&bytes)?;
    out.flush()
}

enum Event {
    Call(Request, mpsc::Sender<(Reply, Duration)>),
    Done(Output),
}

#[derive(Clone)]
pub(super) struct Bridge {
    tx: mpsc::Sender<Event>,
    deadline: std::rc::Rc<std::cell::Cell<Instant>>,
}

impl Bridge {
    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline.get()
    }
    pub fn call(&self, request: Request) -> mlua::Result<(String, Option<String>)> {
        if self.expired() {
            return Err(mlua::Error::runtime("plugin time limit exceeded"));
        }
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Event::Call(request, tx))
            .map_err(|_| mlua::Error::runtime("worker stopped"))?;
        let (result, elapsed) = rx.recv().map_err(mlua::Error::external)?;
        self.deadline.set(self.deadline.get() + elapsed);
        result.map_err(mlua::Error::runtime)
    }
}

/// Answer calls in place of the parent.
#[cfg(test)]
pub(super) fn test_bridge(serve: impl Fn(Request) -> Reply + Send + 'static) -> Bridge {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(Event::Call(request, reply)) = rx.recv() {
            let _ = reply.send((serve(request), Duration::ZERO));
        }
    });
    Bridge {
        tx,
        deadline: std::rc::Rc::new(std::cell::Cell::new(
            Instant::now() + Duration::from_secs(60),
        )),
    }
}

#[doc(hidden)]
pub fn run_worker(name: &str, hook: Option<Hook>) -> io::Result<()> {
    let source = receive(SOURCE_LIMIT as usize)?;
    let args = receive(FRAME)?;
    let line = Arc::new(AtomicUsize::new(1));
    let observed = line.clone();
    let name = name.to_owned();
    let (tx, rx) = mpsc::channel();
    let mut deadline = Instant::now() + Duration::from_millis(1500);
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let bridge = Bridge {
                tx: tx.clone(),
                deadline: std::rc::Rc::new(std::cell::Cell::new(Instant::now() + vm::TIME)),
            };
            let _ = tx.send(Event::Done(vm::execute(
                &name, &source, hook, observed, bridge, &args,
            )));
        })?;
    // Only this watchdog writes stdout. The VM is blocked throughout each exchange.
    let mut calls = 0;
    let result = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(Event::Done(result)) => break result,
            Ok(Event::Call(request, tx)) if !remaining.is_zero() => {
                calls += 1;
                if calls > CALLS {
                    break Err(Diagnostic::Worker(format!(
                        "{}: host call limit exceeded",
                        line.load(Ordering::Relaxed)
                    )));
                }
                emit(Message::Call(request, line.load(Ordering::Relaxed)))?;
                let start = Instant::now();
                let header = receive(FRAME)?;
                let elapsed = start.elapsed();
                deadline += elapsed;
                let mut reply: Reply = serde_json::from_str(&header)?;
                let body = receive(crate::scrape::PAGE_LIMIT)?;
                if let Ok((_, Some(data))) = &mut reply {
                    *data = body
                }
                let _ = tx.send((reply, elapsed));
            }
            other => {
                let detail = if matches!(other, Err(mpsc::RecvTimeoutError::Disconnected)) {
                    "plugin VM stopped unexpectedly"
                } else {
                    "plugin worker time limit exceeded"
                };
                break Err(Diagnostic::Worker(format!(
                    "{}: {detail}",
                    line.load(Ordering::Relaxed)
                )));
            }
        }
    };
    emit(Message::Done(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_stop_at_frame_limit() {
        let mut args = Arguments::default();
        // Each newline expands to two bytes, plus the opening and closing quotes.
        let text = "\n".repeat(FRAME / 2);
        assert!(serde_json::to_writer(&mut args, &text).is_err());
        assert!(args.0.len() <= FRAME);
        let mut exact = Arguments::default();
        serde_json::to_writer(&mut exact, &text[1..]).unwrap();
        assert_eq!(exact.0.len(), FRAME);
    }
}
