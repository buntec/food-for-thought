//! Tailscale access: a listener of its own behind `tailscale serve`, which can
//! be turned on and off while the server runs.
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{Notify, watch},
    time::{Instant, sleep, timeout},
};

use super::{Listener, access::Policy, api::Code, connections};
use crate::{
    qr,
    tailscale::{Guard, Machine, Problem, Running, Saved, Tailscale, consent_link, end_leftover},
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
    /// A QR code that holds only `url`: its rows from top to bottom, with `1` for
    /// dark and `0` for light. Show it dark on light, with a light margin of 4.
    qr: Option<Vec<String>>,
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
            qr: None,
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

/// How often to look at the setup, and how long to trust the last look.
#[derive(Clone, Copy)]
struct Timing {
    check: Duration,
    /// After a check without an answer.
    retry: Duration,
    /// Stop serving if nobody could confirm the owner for this long.
    trust: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            check: CHECK,
            retry: Duration::from_secs(5),
            trust: Duration::from_secs(60),
        }
    }
}

#[derive(Clone)]
pub(super) struct Access {
    status: Arc<Mutex<Status>>,
    enabled: watch::Sender<bool>,
    /// Keeps saving and applying the switch in the same order.
    switching: Arc<tokio::sync::Mutex<()>>,
    /// Try again or check the setup without waiting for the next time.
    now: Arc<Notify>,
    /// Local ports that a leftover `tailscale serve` still points at, by process
    /// group. Holding on to them keeps other programs from ending up there.
    reserved: Arc<Mutex<HashMap<u32, std::net::TcpListener>>>,
    /// Set while some leftover could not be ended.
    unclean: Arc<AtomicBool>,
    options: Arc<TailscaleOptions>,
    /// The port to publish on if it is free and no other was used before.
    preferred: u16,
    data_dir: PathBuf,
    timing: Timing,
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
    Changed(&'static str),
    /// Someone else was faster. The next attempt sees their setup.
    Conflict,
    Problem(Problem),
}

pub(super) async fn status(Extension(access): Extension<Access>) -> Json<Status> {
    Json(access.status.lock().unwrap().clone())
}

pub(super) async fn switch(
    Extension(access): Extension<Access>,
    Json(Switch { enabled }): Json<Switch>,
) -> Result<Json<Status>, Code> {
    access.switch(enabled).await.map(Json).map_err(|error| {
        tracing::error!(%error, "cannot save Tailscale setting");
        Code::Internal
    })
}

impl Access {
    pub fn new(options: TailscaleOptions, preferred: u16, data_dir: PathBuf) -> Self {
        let saved = Saved::load(&data_dir).unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot read Tailscale state");
            Saved::default()
        });
        let enabled = options.enable || saved.enabled;
        let state = if enabled { State::Starting } else { State::Off };
        Self {
            status: Arc::new(Mutex::new(Status::new(state))),
            enabled: watch::Sender::new(enabled),
            switching: Arc::default(),
            now: Arc::default(),
            reserved: Arc::default(),
            unclean: Arc::default(),
            options: Arc::new(options),
            preferred,
            data_dir,
            timing: Timing::default(),
        }
    }

    async fn switch(&self, enabled: bool) -> std::io::Result<Status> {
        let _order = self.switching.lock().await;
        Saved::change(&self.data_dir, move |saved| saved.enabled = enabled).await?;
        let mut status = self.status.lock().unwrap();
        self.enabled.send_replace(enabled);
        if !enabled {
            *status = Status::new(State::Off);
        } else if status.state != State::On {
            *status = Status::new(State::Starting);
        }
        self.now.notify_one();
        Ok(status.clone())
    }

    /// Publish a new status, unless access was turned off in the meantime.
    fn update(&self, status: Status) {
        let mut current = self.status.lock().unwrap();
        if !*self.enabled.borrow() {
            return;
        }
        let changed = current.url != status.url || current.problem != status.problem;
        *current = status.clone();
        drop(current);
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
            use std::io::{IsTerminal, Write};
            // Logs go to stderr. A closed stdout must not stop the server.
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{text}");
            // Files and service logs can't show it.
            if let Some(rows) = &status.qr
                && stdout.is_terminal()
            {
                let _ = writeln!(
                    stdout,
                    "\n{}\nScan it with a phone that is on the same tailnet.",
                    qr::terminal(rows)
                );
            }
        }
    }

    /// End what is left of one session and forget it. Keeps the record if that
    /// fails, to try again later or when a server starts the next time.
    async fn clean_up(&self, running: &Running) {
        match end_leftover(running).await {
            Ok(true) => {}
            // Another server is using it.
            Ok(false) => return,
            Err(error) => {
                tracing::warn!(%error, port = running.port, "cannot end tailscale serve");
                self.unclean.store(true, Relaxed);
                return;
            }
        }
        let group = running.group;
        let gone = running.clone();
        let forget = Saved::change(&self.data_dir, move |saved| {
            saved.running.retain(|running| *running != gone);
        });
        if let Err(error) = forget.await {
            tracing::warn!(%error, "cannot save Tailscale state");
            self.unclean.store(true, Relaxed);
            return;
        }
        self.reserved.lock().unwrap().remove(&group);
    }

    /// The same for every session that no guard looks after.
    async fn clean_up_all(&self) {
        self.unclean.store(false, Relaxed);
        let saved = match Saved::load(&self.data_dir) {
            Ok(saved) => saved,
            Err(error) => {
                tracing::warn!(%error, "cannot read Tailscale state");
                self.unclean.store(true, Relaxed);
                return;
            }
        };
        for running in &saved.running {
            self.clean_up(running).await;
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
        let mut failures = 0;
        loop {
            let mut stopped = stop.clone();
            tokio::select! {
                biased;
                _ = stopped.changed() => return,
                () = self.clean_up_all() => {}
            }
            let mut wait = None;
            if *self.enabled.borrow() {
                let end = self.session(&app, &stop).await;
                if self.status.lock().unwrap().state == State::On {
                    failures = 0;
                }
                let first = match end {
                    End::Wanted => 0,
                    End::Changed(reason) => {
                        tracing::info!(reason, "setting up Tailscale access again");
                        self.update(Status::new(State::Starting));
                        failures = 0;
                        1
                    }
                    End::Conflict => {
                        tracing::info!("the Tailscale setup changed at the same time");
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
                if self.unclean.load(Relaxed) {
                    wait = Some(CHECK);
                }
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
        let machine = tailscale.machine().await?.ok_or_else(Problem::slow)?;
        let logins = machine.logins(&self.options.allow)?;
        let last = Saved::load(&self.data_dir)
            .ok()
            .and_then(|saved| saved.port);
        let port = tailscale.free_port(&machine, last, self.preferred).await?;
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
        let (listener, reservation, local) = match bind() {
            Ok(bound) => bound,
            Err(error) => return cannot_start(&error),
        };
        let origin = address.machine.origin(address.port);
        let listens = Listener::tailscale(local, origin, address.logins.clone());
        let policy = match listens.policy(local, &self.data_dir) {
            Ok(policy) => policy,
            Err(error) => return cannot_start(&error),
        };
        let target = format!("http://{local}");
        let mut guard =
            match address
                .tailscale
                .publish(&self.options.executable, address.port, &target)
            {
                Ok(guard) => guard,
                Err(error) => return cannot_start(&error),
            };
        let Some(group) = guard.id() else {
            return cannot_start(&"the guard ended");
        };
        let running = Running {
            group,
            port: address.port,
            target: target.clone(),
        };
        self.reserved.lock().unwrap().insert(group, reservation);
        let record = running.clone();
        let end = match Saved::change(&self.data_dir, |saved| saved.running.push(record)).await {
            Ok(()) => {
                self.serve(&address, &target, &mut guard, listener, policy, app, stop)
                    .await
            }
            Err(error) => cannot_start(&error),
        };
        guard.stop().await;
        // Usually nothing is left, unless the guard was killed.
        self.clean_up(&running).await;
        end
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve(
        &self,
        address: &Address,
        target: &str,
        guard: &mut Guard,
        listener: TcpListener,
        policy: Arc<Policy>,
        app: &impl Fn(Arc<Policy>, watch::Receiver<()>) -> Router,
        stop: &watch::Receiver<()>,
    ) -> End {
        let ready = tokio::select! {
            biased;
            () = self.ended(stop) => return End::Wanted,
            ready = self.ready(address, target, guard) => ready,
        };
        let verified = match ready {
            Ok(verified) => verified,
            Err(end) => return end,
        };
        // Requests had to wait until here, as the owner may have changed while
        // Tailscale waited for HTTPS. Closing also ends live updates, which would
        // keep connections open.
        let (close, closed) = watch::channel(());
        let app = app(policy, closed.clone());
        let mut server = tokio::spawn(connections::serve(
            listener,
            app,
            closed,
            connections::LIMITS,
        ));
        let end = tokio::select! {
            biased;
            () = self.ended(stop) => End::Wanted,
            end = self.watch(address, target, guard, verified) => end,
            _ = &mut server => End::Changed("the local listener stopped"),
        };
        let _ = close.send(());
        // The answer to the request that turned it off still has to get through.
        if !server.is_finished() && timeout(Duration::from_secs(2), &mut server).await.is_err() {
            server.abort();
        }
        end
    }

    /// Wait until Tailscale serves the address and confirms that it still
    /// belongs to the same machine and owner. Returns when it was asked.
    async fn ready(
        &self,
        address: &Address,
        target: &str,
        guard: &mut Guard,
    ) -> Result<Instant, End> {
        let Address {
            tailscale,
            machine,
            port,
            ..
        } = address;
        let began = Instant::now();
        let mut checked = began;
        loop {
            match tailscale.setup().await {
                Ok(Some(setup)) if setup.publishes(&machine.name, *port, target) => break,
                Ok(_) => {}
                Err(problem) => return Err(End::Problem(problem)),
            }
            if let Some(link) = guard.consent_link() {
                // The command waits for this and then continues by itself.
                self.update(Status {
                    problem: Some(Problem::https_disabled(Some(&link))),
                    ..Status::new(State::Problem)
                });
                // That can take days. The command would keep using an old name.
                if checked.elapsed() >= self.timing.check {
                    checked = Instant::now();
                    match tailscale.machine().await {
                        Ok(Some(now)) if !now.same(machine) => return Err(changed()),
                        Ok(_) => {}
                        Err(problem) => return Err(End::Problem(problem)),
                    }
                }
            } else if began.elapsed() > START_LIMIT {
                return Err(End::Problem(Problem::failed(
                    "`tailscale serve` took too long to start",
                )));
            }
            let pause = match began.elapsed() {
                elapsed if elapsed < START_LIMIT => Duration::from_millis(300),
                _ => Duration::from_secs(3),
            };
            tokio::select! {
                output = guard.ended() => return Err(failure(&output)),
                _ = sleep(pause) => {}
            }
        }
        let asked = Instant::now();
        match tailscale.machine().await {
            Ok(Some(now)) if !now.same(machine) => return Err(changed()),
            // Without certificates browsers cannot connect, even if Tailscale serves.
            Ok(Some(now)) if !now.https => {
                return Err(End::Problem(Problem::https_disabled(None)));
            }
            Ok(Some(_)) => {}
            Ok(None) => return Err(End::Problem(Problem::slow())),
            Err(problem) => return Err(End::Problem(problem)),
        }
        let port = *port;
        if let Err(error) =
            Saved::change(&self.data_dir, move |saved| saved.port = Some(port)).await
        {
            tracing::warn!(%error, "cannot save Tailscale state");
        }
        Ok(asked)
    }

    /// Serve for as long as nothing changes.
    async fn watch(
        &self,
        address: &Address,
        target: &str,
        guard: &mut Guard,
        mut verified: Instant,
    ) -> End {
        let Address {
            tailscale,
            machine,
            logins,
            port,
        } = address;
        let mut pause = self.timing.check;
        let url = machine.origin(*port);
        let qr = qr::rows(&url);
        loop {
            // Again after each check, in case it was turned off and on in between.
            self.update(Status {
                url: Some(url.clone()),
                qr: qr.clone(),
                logins: logins.clone(),
                ..Status::new(State::On)
            });
            tokio::select! {
                _ = guard.ended() => return End::Changed("`tailscale serve` ended"),
                _ = self.now.notified() => {}
                _ = sleep(pause) => {}
            }
            if self.unclean.load(Relaxed) {
                self.clean_up_all().await;
            }
            let asked = Instant::now();
            match tailscale.machine().await {
                Ok(Some(now)) if !now.same(machine) => return changed(),
                Ok(Some(_)) => {
                    verified = asked;
                    pause = self.timing.check;
                }
                // Don't cut connections for a hiccup, but the owner may have
                // changed by now.
                Ok(None) if verified.elapsed() >= self.timing.trust => {
                    return End::Problem(Problem::slow());
                }
                Ok(None) => {
                    pause = self.timing.retry;
                    continue;
                }
                Err(problem) => return End::Problem(problem),
            }
            match tailscale.setup().await {
                Ok(Some(setup)) if !setup.publishes(&machine.name, *port, target) => {
                    return End::Changed("the setup was removed");
                }
                Ok(_) => {}
                Err(problem) => return End::Problem(problem),
            }
        }
    }
}

fn changed() -> End {
    End::Changed("this machine's name, addresses or owner changed")
}

/// A listener, another handle that keeps its port taken, and the address.
fn bind() -> std::io::Result<(TcpListener, std::net::TcpListener, SocketAddr)> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let reservation = listener.try_clone()?;
    let address = listener.local_addr()?;
    Ok((TcpListener::from_std(listener)?, reservation, address))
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
    let conflicts = [
        "listener already exists",
        // Before 1.102.
        "foreground already exists",
        "background configuration already exists",
        "Another client is changing",
    ];
    if conflicts.iter().any(|conflict| output.contains(conflict)) {
        return End::Conflict;
    }
    End::Problem(Problem::from_output(output))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn recognizes_conflicts_in_old_and_new_versions() {
        for output in [
            "error: updating config: listener already exists for port 443",
            "foreground already exists under this port",
            "background configuration already exists, use `tailscale serve --https=443 off` to \
             remove the existing configuration",
            "Another client is changing the serve config; please try again.",
        ] {
            assert!(matches!(failure(output), End::Conflict), "{output}");
        }
        assert!(matches!(failure("other"), End::Problem(_)));
    }

    /// The owner can change while Tailscale doesn't answer, so the old rule for
    /// who gets in must not stay in force.
    #[tokio::test]
    async fn stops_serving_when_the_owner_cannot_be_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().display();
        let script = |name: &str, text: String| {
            let file = dir.path().join(name);
            fs::write(&file, format!("#!/bin/sh\n{text}\n")).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            file
        };
        fs::write(
            dir.path().join("status"),
            r#"{"BackendState":"Running","Self":{"DNSName":"a.ts.net.","UserID":1},
                "User":{"1":{"LoginName":"owner@example.com"}},"CertDomains":["a.ts.net"]}"#,
        )
        .unwrap();
        let target = "http://127.0.0.1:1";
        let program = script(
            "tailscale",
            format!(
                r#"case "$*" in
                status*) [ -e '{path}/hang' ] && exec sleep 60; cat '{path}/status' ;;
                "serve status"*) echo '{{"Foreground":{{"s":{{"Web":{{"a.ts.net:443":{{"Handlers":{{"/":{{"Proxy":"{target}"}}}}}}}}}}}}}}' ;;
                *) exec sleep 60 ;;
                esac"#
            ),
        );
        // Stands in for fft, which isn't built for unit tests.
        let executable = script("fft", "shift 2; \"$@\" & cat; kill $!".into());
        let options = TailscaleOptions {
            enable: true,
            allow: Vec::new(),
            executable: executable.clone(),
        };
        let mut access = Access::new(options, 443, dir.path().to_owned());
        access.timing = Timing {
            check: Duration::from_millis(10),
            retry: Duration::from_millis(10),
            trust: Duration::from_secs(3),
        };
        let tailscale = Tailscale::new(program, Duration::from_secs(2));
        let machine = tailscale.machine().await.unwrap().unwrap();
        let mut guard = tailscale.publish(&executable, 443, target).unwrap();
        let address = Address {
            logins: machine.logins(&[]).unwrap(),
            tailscale,
            machine,
            port: 443,
        };
        let verified = access.ready(&address, target, &mut guard).await;
        let Ok(verified) = verified else {
            panic!("not ready");
        };
        let watch = access.watch(&address, target, &mut guard, verified);
        let mut watch = Box::pin(watch);
        // Longer than an unconfirmed owner is trusted.
        let healthy = timeout(Duration::from_millis(3500), &mut watch).await;
        assert!(healthy.is_err(), "ended while Tailscale answered");
        fs::write(dir.path().join("hang"), "").unwrap();
        let since = Instant::now();
        let end = timeout(Duration::from_secs(20), watch).await.unwrap();
        assert!(matches!(end, End::Problem(problem) if problem == Problem::slow()));
        // A single missing answer is not enough.
        assert!(since.elapsed() > Duration::from_millis(2500));
        guard.stop().await;
    }
}
