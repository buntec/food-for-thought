//! Tailscale access: a listener of its own behind `tailscale serve`, which can
//! be turned on and off while the server runs.
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{Notify, watch},
    time::{Instant, sleep, timeout},
};

use super::{Listener, access::Policy, api::Code};
use crate::tailscale::{
    Guard, Machine, Problem, Running, Saved, Tailscale, consent_link, end_leftover,
};

/// How often to check that nothing changed outside of fft.
const CHECK: Duration = Duration::from_secs(30);
const START_LIMIT: Duration = Duration::from_secs(20);

/// Pass the `[tailscale]` settings and the path of the fft binary.
pub struct TailscaleOptions {
    /// `fft serve --tailscale`: on for this run, whatever the settings say.
    pub enable: bool,
    pub allow: Vec<String>,
    pub executable: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "TailscaleState"))]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Off,
    Starting,
    On,
    /// fft keeps trying, so solving the problem is enough.
    Problem,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "TailscaleStatus"))]
pub(super) struct Status {
    state: State,
    /// Where to open the reader, while `state` is `on`.
    url: Option<String>,
    /// Tailscale logins that may use the reader, while `state` is `on`.
    logins: Vec<String>,
    /// Set while `state` is `problem`.
    problem: Option<Problem>,
}

impl Status {
    fn new(state: State) -> Self {
        Self {
            state,
            url: None,
            logins: Vec::new(),
            problem: None,
        }
    }
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "TailscaleSwitch"))]
#[serde(deny_unknown_fields)]
pub(super) struct Switch {
    enabled: bool,
}

struct Inner {
    status: Status,
    saved: Saved,
}

#[derive(Clone)]
pub(super) struct Access {
    inner: Arc<Mutex<Inner>>,
    enabled: watch::Sender<bool>,
    /// Try again or check the setup without waiting for the next time.
    now: Arc<Notify>,
    options: Arc<TailscaleOptions>,
    data_dir: PathBuf,
}

/// Where and for whom the reader will be available.
struct Address {
    tailscale: Tailscale,
    machine: Machine,
    logins: Vec<String>,
    port: u16,
}

enum End {
    /// Turned off, or the server stops.
    Wanted,
    /// Something changed. Set it up again.
    Again(&'static str),
    Problem(Problem),
}

pub(super) async fn status(Extension(access): Extension<Access>) -> Json<Status> {
    Json(access.inner.lock().unwrap().status.clone())
}

pub(super) async fn switch(
    Extension(access): Extension<Access>,
    Json(Switch { enabled }): Json<Switch>,
) -> Result<Json<Status>, Code> {
    access.switch(enabled).map(Json).map_err(|error| {
        tracing::error!(%error, "cannot save Tailscale setting");
        Code::Internal
    })
}

impl Access {
    pub fn new(options: TailscaleOptions, data_dir: PathBuf) -> Self {
        let saved = Saved::load(&data_dir);
        let enabled = options.enable || saved.enabled;
        Self {
            inner: Arc::new(Mutex::new(Inner {
                status: Status::new(if enabled { State::Starting } else { State::Off }),
                saved,
            })),
            enabled: watch::Sender::new(enabled),
            now: Arc::default(),
            options: Arc::new(options),
            data_dir,
        }
    }

    fn switch(&self, enabled: bool) -> std::io::Result<Status> {
        let mut inner = self.inner.lock().unwrap();
        let mut saved = inner.saved.clone();
        saved.enabled = enabled;
        saved.store(&self.data_dir)?;
        inner.saved = saved;
        self.enabled.send_replace(enabled);
        if !enabled {
            inner.status = Status::new(State::Off);
        } else if inner.status.state != State::On {
            inner.status = Status::new(State::Starting);
        }
        self.now.notify_one();
        Ok(inner.status.clone())
    }

    /// Publish a new status, unless access was turned off in the meantime.
    fn update(&self, status: Status) {
        let mut inner = self.inner.lock().unwrap();
        if !*self.enabled.borrow() {
            return;
        }
        let changed = inner.status.url != status.url || inner.status.problem != status.problem;
        inner.status = status.clone();
        drop(inner);
        if !changed {
            return;
        }
        let text = match (&status.url, &status.problem) {
            (Some(url), _) => {
                tracing::info!(%url, "available on the tailnet");
                format!("Available on your tailnet: {url}")
            }
            (_, Some(problem)) => {
                tracing::warn!(%problem, "Tailscale access is not available");
                format!("Not available on your tailnet yet: {problem}")
            }
            _ => return,
        };
        if self.options.enable {
            use std::io::Write;
            // Logs go to stderr. A closed stdout must not stop the server.
            let _ = writeln!(std::io::stdout().lock(), "{text}");
        }
    }

    fn remember(&self, change: impl FnOnce(&mut Saved)) {
        let mut inner = self.inner.lock().unwrap();
        change(&mut inner.saved);
        if let Err(error) = inner.saved.store(&self.data_dir) {
            tracing::warn!(%error, "cannot save Tailscale state");
        }
    }

    /// Wait until access is turned off or the server stops.
    async fn ended(&self, stop: &watch::Receiver<()>) {
        // A clone, so that the original still reports the change afterwards.
        let mut stop = stop.clone();
        let mut enabled = self.enabled.subscribe();
        tokio::select! {
            _ = stop.changed() => {}
            _ = enabled.wait_for(|enabled| !enabled) => {}
        }
    }

    /// Follow the switch until the server stops.
    pub async fn run(
        self,
        app: impl Fn(Arc<Policy>, watch::Receiver<()>) -> Router,
        stop: watch::Receiver<()>,
    ) {
        let leftover = self.inner.lock().unwrap().saved.running.clone();
        if let Some(running) = leftover {
            end_leftover(&running).await;
            self.remember(|saved| saved.running = None);
        }
        let mut failures = 0;
        loop {
            let mut wait = None;
            if *self.enabled.borrow() {
                let end = self.session(&app, &stop).await;
                if self.inner.lock().unwrap().status.state == State::On {
                    failures = 0;
                }
                let first = match end {
                    End::Wanted => 0,
                    End::Again(reason) => {
                        tracing::info!(reason, "setting up Tailscale access again");
                        self.update(Status::new(State::Starting));
                        1
                    }
                    End::Problem(problem) => {
                        self.update(Status {
                            problem: Some(problem),
                            ..Status::new(State::Problem)
                        });
                        5
                    }
                };
                wait = Some(Duration::from_secs((first << failures).min(60)));
                failures = (failures + 1).min(6);
            } else {
                failures = 0;
            }
            let pause = async {
                match wait {
                    Some(wait) => sleep(wait).await,
                    None => std::future::pending().await,
                }
            };
            let mut stopped = stop.clone();
            tokio::select! {
                biased;
                _ = stopped.changed() => return,
                _ = self.now.notified() => failures = 0,
                _ = pause => {}
            }
        }
    }

    async fn session(
        &self,
        app: &impl Fn(Arc<Policy>, watch::Receiver<()>) -> Router,
        stop: &watch::Receiver<()>,
    ) -> End {
        tokio::select! {
            biased;
            () = self.ended(stop) => End::Wanted,
            prepared = self.prepare() => match prepared {
                Ok(address) => self.publish(address, app, stop).await,
                Err(problem) => End::Problem(problem),
            },
        }
    }

    async fn prepare(&self) -> Result<Address, Problem> {
        let tailscale = Tailscale::locate()?;
        let machine = tailscale
            .machine()
            .await?
            .ok_or_else(|| Problem::failed("`tailscale status` took too long"))?;
        let logins = machine.logins(&self.options.allow)?;
        let last = self.inner.lock().unwrap().saved.port;
        let port = tailscale.free_port(&machine, last).await?;
        Ok(Address {
            tailscale,
            machine,
            logins,
            port,
        })
    }

    async fn publish(
        &self,
        address: Address,
        app: &impl Fn(Arc<Policy>, watch::Receiver<()>) -> Router,
        stop: &watch::Receiver<()>,
    ) -> End {
        // A port of its own for each session. Nothing that arrives here is local.
        let (listener, local) = match bind().await {
            Ok(bound) => bound,
            Err(error) => return cannot_start(&error),
        };
        let origin = address.machine.origin(address.port);
        let listens = Listener::tailscale(local, origin, address.logins.clone());
        let policy = match listens.policy(local, &self.data_dir) {
            Ok(policy) => policy,
            Err(error) => return cannot_start(&error),
        };
        // Also ends live updates, which would otherwise keep connections open.
        let (close, closed) = watch::channel(());
        let service =
            app(policy, closed.clone()).into_make_service_with_connect_info::<SocketAddr>();
        let target = format!("http://{local}");
        let mut guard =
            match address
                .tailscale
                .publish(&self.options.executable, address.port, &target)
            {
                Ok(guard) => guard,
                Err(error) => return cannot_start(&error),
            };
        if let Some(group) = guard.id() {
            self.remember(|saved| {
                saved.running = Some(Running {
                    group,
                    port: address.port,
                    target: target.clone(),
                });
            });
        }
        let mut closing = closed;
        let mut server = tokio::spawn(async move {
            axum::serve(listener, service)
                .with_graceful_shutdown(async move {
                    let _ = closing.changed().await;
                })
                .await
        });
        let end = tokio::select! {
            biased;
            () = self.ended(stop) => End::Wanted,
            end = self.hold(&address, &target, &mut guard) => end,
            _ = &mut server => End::Again("the local listener stopped"),
        };
        let _ = close.send(());
        // The answer to the request that turned it off still has to get through.
        if !server.is_finished() && timeout(Duration::from_secs(2), &mut server).await.is_err() {
            server.abort();
        }
        guard.stop().await;
        self.remember(|saved| saved.running = None);
        end
    }

    /// Wait until Tailscale serves the address, then watch it.
    async fn hold(&self, address: &Address, target: &str, guard: &mut Guard) -> End {
        let Address {
            tailscale,
            machine,
            logins,
            port,
        } = address;
        let mut machine = machine.clone();
        let began = Instant::now();
        loop {
            match tailscale.setup().await {
                Ok(Some(setup)) if setup.publishes(&machine.name, *port, target) => break,
                Ok(_) => {}
                Err(problem) => return End::Problem(problem),
            }
            if let Some(link) = guard.consent_link() {
                // The command waits for this and then continues by itself.
                self.update(Status {
                    problem: Some(Problem::https_disabled(Some(&link))),
                    ..Status::new(State::Problem)
                });
            } else if began.elapsed() > START_LIMIT {
                return End::Problem(Problem::failed("`tailscale serve` took too long to start"));
            }
            let pause = match began.elapsed() {
                elapsed if elapsed < START_LIMIT => Duration::from_millis(300),
                _ => Duration::from_secs(3),
            };
            tokio::select! {
                output = guard.ended() => return failure(&output),
                _ = sleep(pause) => {}
            }
        }
        if !machine.https {
            // Without certificates browsers cannot connect, even if Tailscale serves.
            match tailscale.machine().await {
                // Enabled just now, on the page that the command showed.
                Ok(Some(now)) if now.https => machine.https = true,
                Ok(_) => return End::Problem(Problem::https_disabled(None)),
                Err(problem) => return End::Problem(problem),
            }
        }
        self.remember(|saved| saved.port = Some(*port));
        loop {
            // Again after each check, in case it was turned off and on in between.
            self.update(Status {
                url: Some(machine.origin(*port)),
                logins: logins.clone(),
                ..Status::new(State::On)
            });
            tokio::select! {
                _ = guard.ended() => return End::Again("`tailscale serve` ended"),
                _ = self.now.notified() => {}
                _ = sleep(CHECK) => {}
            }
            match tailscale.machine().await {
                Ok(Some(now)) if now != machine => {
                    return End::Again("this machine's name, addresses or owner changed");
                }
                Ok(_) => {}
                Err(problem) => return End::Problem(problem),
            }
            match tailscale.setup().await {
                Ok(Some(setup)) if !setup.publishes(&machine.name, *port, target) => {
                    return End::Again("the setup was removed");
                }
                Ok(_) => {}
                Err(problem) => return End::Problem(problem),
            }
        }
    }
}

async fn bind() -> std::io::Result<(TcpListener, SocketAddr)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = listener.local_addr()?;
    Ok((listener, address))
}

fn cannot_start(error: &dyn std::fmt::Display) -> End {
    End::Problem(Problem::failed(&format!("cannot start: {error}")))
}

/// Why `tailscale serve` ended before it was ready.
fn failure(output: &str) -> End {
    let lines: Vec<String> = output.lines().map(Into::into).collect();
    if let Some(link) = consent_link(&lines) {
        return End::Problem(Problem::https_disabled(Some(&link)));
    }
    // Someone else was faster. The next attempt sees their setup.
    if output.contains("listener already exists") || output.contains("Another client is changing") {
        return End::Again("the Tailscale setup changed at the same time");
    }
    End::Problem(Problem::from_output(output))
}
