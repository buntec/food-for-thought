//! The installed `tailscale` command: what it reports, and a supervised
//! `tailscale serve` that cannot outlive fft.
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::{Child, ChildStdin, Command},
    time::timeout,
};

/// Names the command to run instead of looking for an installation.
const OVERRIDE: &str = "FFT_TAILSCALE";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const STATE: &str = "tailscale.json";
const LOCK: &str = "tailscale.lock";

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TailscaleConfig {
    /// Logins allowed in addition to the machine's owner.
    pub allow: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "TailscaleProblemCode"))]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProblemCode {
    Missing,
    Outdated,
    Stopped,
    SignedOut,
    NeedsApproval,
    HttpsDisabled,
    Permission,
    NoOwner,
    NoPort,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "TailscaleProblem"))]
pub(crate) struct Problem {
    pub code: ProblemCode,
    /// What to do about it, as plain text.
    pub message: String,
    /// A page that helps to solve it.
    pub link: Option<String>,
}

impl Problem {
    fn new(code: ProblemCode, message: impl Into<String>, link: Option<&str>) -> Self {
        Self {
            code,
            message: message.into(),
            link: link.map(Into::into),
        }
    }

    fn missing() -> Self {
        Self::new(
            ProblemCode::Missing,
            "Tailscale isn't installed on this machine, or fft can't find it. Install it and sign in.",
            Some("https://tailscale.com/download"),
        )
    }

    fn stopped() -> Self {
        Self::new(
            ProblemCode::Stopped,
            "Tailscale isn't running. Start the Tailscale app, or run `tailscale up`.",
            None,
        )
    }

    pub fn https_disabled(link: Option<&str>) -> Self {
        Self::new(
            ProblemCode::HttpsDisabled,
            "HTTPS isn't enabled for your tailnet. An admin can enable it. Certificates put the \
             names of your machines in a public log.",
            Some(link.unwrap_or("https://login.tailscale.com/admin/dns")),
        )
    }

    /// Not the same as a tagged machine: there is an owner who must get in.
    fn unknown_owner() -> Self {
        Self::new(
            ProblemCode::Failed,
            "Tailscale doesn't say who owns this machine, so fft can't tell whom to let in. \
             Restarting Tailscale may help.",
            None,
        )
    }

    pub fn slow() -> Self {
        Self::failed("`tailscale` took too long to answer")
    }

    fn no_owner() -> Self {
        Self::new(
            ProblemCode::NoOwner,
            "This machine is tagged, so it has no owner whose login fft could allow. Add logins \
             to `allow` under [tailscale] in config.toml and restart fft.",
            None,
        )
    }

    pub fn no_port(preferred: u16) -> Self {
        Self::new(
            ProblemCode::NoPort,
            format!(
                "Ports {preferred} and {} to {} are all in use on this machine. Free one of them.",
                ALTERNATIVES.start(),
                ALTERNATIVES.end()
            ),
            None,
        )
    }

    pub fn failed(detail: &str) -> Self {
        Self::new(
            ProblemCode::Failed,
            format!("Tailscale reported a problem: {}", detail.trim()),
            None,
        )
    }

    /// Recognize the errors that people can act on. Everything else is shown as is.
    pub fn from_output(text: &str) -> Self {
        let lower = text.to_ascii_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
        if has(&["access denied", "sudo tailscale", "permission denied"]) {
            let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
            return Self::new(
                ProblemCode::Permission,
                format!(
                    "fft isn't allowed to change the Tailscale setup. Run this once: \
                     `sudo tailscale set --operator={user}`"
                ),
                None,
            );
        }
        if has(&[
            "failed to connect to local",
            "is tailscale running",
            "tailscaled not running",
            "lost connection to tailscaled",
            "gui failed to start",
        ]) {
            return Self::stopped();
        }
        if has(&["flag provided but not defined"]) {
            return Self::outdated("The installed version");
        }
        if text.trim().is_empty() {
            return Self::failed("`tailscale` stopped without a message");
        }
        Self::failed(text)
    }

    fn outdated(version: &str) -> Self {
        Self::new(
            ProblemCode::Outdated,
            format!("{version} of Tailscale is too old. Update it to 1.52 or later."),
            Some("https://tailscale.com/download"),
        )
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)?;
        if let Some(link) = &self.link {
            write!(f, " {link}")?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStatus {
    #[serde(default)]
    version: String,
    backend_state: String,
    #[serde(rename = "Self")]
    node: Option<RawNode>,
    user: Option<HashMap<String, RawUser>>,
    cert_domains: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct RawNode {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "UserID")]
    user: i64,
    #[serde(rename = "Tags")]
    tags: Option<Vec<String>>,
    #[serde(rename = "TailscaleIPs")]
    addresses: Option<Vec<IpAddr>>,
}

#[derive(Deserialize)]
struct RawUser {
    #[serde(rename = "LoginName")]
    login: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Owner {
    Login(String),
    /// The machine belongs to the tailnet instead of a person.
    Tagged,
    /// Before 1.102, Tailscale names the owner only together with all peers.
    Unknown,
}

/// This machine on its tailnet, once Tailscale is ready to serve.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Machine {
    pub name: String,
    pub owner: Owner,
    pub addresses: Vec<IpAddr>,
    pub https: bool,
}

impl Machine {
    fn parse(json: &[u8]) -> Result<Self, Problem> {
        let status: RawStatus = serde_json::from_slice(json)
            .map_err(|error| Problem::failed(&format!("unexpected status: {error}")))?;
        let mut version = status.version.split(['.', '-']).map(str::parse::<u32>);
        if let (Some(Ok(major)), Some(Ok(minor))) = (version.next(), version.next())
            && (major, minor) < (1, 52)
        {
            return Err(Problem::outdated(&format!("Version {major}.{minor}")));
        }
        match status.backend_state.as_str() {
            "Running" => {}
            "NeedsLogin" => {
                return Err(Problem::new(
                    ProblemCode::SignedOut,
                    "Tailscale is signed out. Sign in with the Tailscale app, or run `tailscale up`.",
                    None,
                ));
            }
            "NeedsMachineAuth" => {
                return Err(Problem::new(
                    ProblemCode::NeedsApproval,
                    "An admin of your tailnet has to approve this machine.",
                    Some("https://login.tailscale.com/admin/machines"),
                ));
            }
            _ => return Err(Problem::stopped()),
        }
        let node = status.node.ok_or_else(Problem::stopped)?;
        let name = node.dns_name.trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() {
            return Err(Problem::https_disabled(None));
        }
        let owner = if node.tags.is_some_and(|tags| !tags.is_empty()) {
            Owner::Tagged
        } else {
            status
                .user
                .and_then(|mut users| users.remove(&node.user.to_string()))
                .map(|user| user.login)
                .filter(|login| !login.is_empty())
                .map_or(Owner::Unknown, Owner::Login)
        };
        Ok(Self {
            name,
            owner,
            addresses: node.addresses.unwrap_or_default(),
            https: status.cert_domains.is_some_and(|names| !names.is_empty()),
        })
    }

    /// Whether the address and the rule for who gets in are still right.
    pub fn same(&self, other: &Self) -> bool {
        (&self.name, &self.owner, &self.addresses) == (&other.name, &other.owner, &other.addresses)
    }

    /// The owner and everyone on the allowlist.
    pub fn logins(&self, allow: &[String]) -> Result<Vec<String>, Problem> {
        let mut logins = match &self.owner {
            Owner::Login(login) => vec![login.clone()],
            Owner::Tagged => Vec::new(),
            Owner::Unknown => return Err(Problem::unknown_owner()),
        };
        for login in allow {
            if !logins.contains(login) {
                logins.push(login.clone());
            }
        }
        if logins.is_empty() {
            return Err(Problem::no_owner());
        }
        Ok(logins)
    }

    /// `https://` origin as browsers send it, without the default port.
    pub fn origin(&self, port: u16) -> String {
        match port {
            443 => format!("https://{}", self.name),
            _ => format!("https://{}:{port}", self.name),
        }
    }

    /// Whether another program on this machine answers at the tailnet address.
    /// `tailscale serve` would take that port over without a warning.
    async fn listens(&self, port: u16) -> bool {
        for &address in &self.addresses {
            let connect = tokio::net::TcpStream::connect(SocketAddr::new(address, port));
            if matches!(
                timeout(Duration::from_millis(300), connect).await,
                Ok(Ok(_))
            ) {
                return true;
            }
        }
        false
    }
}

/// The whole `tailscale serve` setup, including other people's foreground sessions.
pub(crate) struct Setup(Value);

impl Setup {
    fn configs(&self) -> impl Iterator<Item = &Value> {
        std::iter::once(&self.0).chain(self.sessions())
    }

    fn sessions(&self) -> impl Iterator<Item = &Value> {
        self.0["Foreground"]
            .as_object()
            .into_iter()
            .flat_map(|sessions| sessions.values())
    }

    /// Ports with any setup at all, whether private or public through Funnel.
    fn ports(&self) -> HashSet<u16> {
        self.configs()
            .flat_map(|config| ["TCP", "Web", "AllowFunnel"].map(|key| &config[key]))
            .filter_map(Value::as_object)
            .flat_map(|entries| entries.keys())
            .filter_map(|key| key.rsplit(':').next()?.parse().ok())
            .collect()
    }

    /// Whether a foreground session proxies this port to the target.
    pub fn publishes(&self, name: &str, port: u16, target: &str) -> bool {
        self.sessions().any(|config| {
            config["Web"][format!("{name}:{port}")]["Handlers"]["/"]["Proxy"] == target
        })
    }
}

/// Away from the ports after the default, which belong to similar apps.
const ALTERNATIVES: std::ops::RangeInclusive<u16> = 8443..=8452;

#[derive(Debug, Clone)]
pub(crate) struct Tailscale {
    program: PathBuf,
    /// How long commands that only read may take.
    timeout: Duration,
}

impl Tailscale {
    pub fn new(program: PathBuf, timeout: Duration) -> Self {
        Self { program, timeout }
    }

    pub fn locate() -> Result<Self, Problem> {
        if let Some(path) = std::env::var_os(OVERRIDE) {
            return Ok(Self::new(path.into(), COMMAND_TIMEOUT));
        }
        let name = format!("tailscale{}", std::env::consts::EXE_SUFFIX);
        let path = std::env::var_os("PATH").unwrap_or_default();
        // Services often start with a short PATH.
        let usual = [
            "/usr/local/bin/tailscale",
            "/opt/homebrew/bin/tailscale",
            "/usr/bin/tailscale",
            // NixOS and nix-darwin
            "/run/current-system/sw/bin/tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            r"C:\Program Files\Tailscale\tailscale.exe",
        ];
        std::env::split_paths(&path)
            .map(|dir| dir.join(&name))
            .chain(usual.map(PathBuf::from))
            .find(|path| path.is_absolute() && path.is_file())
            .map(|path| Self::new(path, COMMAND_TIMEOUT))
            .ok_or_else(Problem::missing)
    }

    /// Run a command that only reads. `None` if it takes too long.
    async fn read(&self, args: &[&str]) -> Result<Option<Vec<u8>>, Problem> {
        let output = Command::new(&self.program)
            .args(args)
            // The macOS app's binary doubles as the command.
            .env("TAILSCALE_BE_CLI", "1")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = match timeout(self.timeout, output).await {
            Err(_) => return Ok(None),
            Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Err(Problem::missing());
            }
            Ok(Err(error)) => return Err(Problem::failed(&error.to_string())),
            Ok(Ok(output)) => output,
        };
        if output.status.success() {
            return Ok(Some(output.stdout));
        }
        Err(Problem::from_output(&String::from_utf8_lossy(
            &output.stderr,
        )))
    }

    pub async fn machine(&self) -> Result<Option<Machine>, Problem> {
        // Large tailnets have thousands of peers, so ask for them only if needed.
        for args in [
            &["status", "--json", "--peers=false"][..],
            &["status", "--json"],
        ] {
            let Some(json) = self.read(args).await? else {
                return Ok(None);
            };
            let machine = Machine::parse(&json)?;
            if machine.owner != Owner::Unknown {
                return Ok(Some(machine));
            }
        }
        Err(Problem::unknown_owner())
    }

    pub async fn setup(&self) -> Result<Option<Setup>, Problem> {
        let json = self.read(&["serve", "status", "--json"]).await?;
        json.map(|json| {
            serde_json::from_slice(&json)
                .map(Setup)
                .map_err(|error| Problem::failed(&format!("unexpected serve status: {error}")))
        })
        .transpose()
    }

    /// The first free port. `last` comes first, so that the address stays the
    /// same, and gets a moment in case an earlier fft is still letting go of it.
    /// Then `preferred`, the port of the local address.
    pub async fn free_port(
        &self,
        machine: &Machine,
        last: Option<u16>,
        preferred: u16,
    ) -> Result<u16, Problem> {
        for attempt in 0..8 {
            let used = self.setup().await?.ok_or_else(Problem::slow)?.ports();
            if let Some(port) = last {
                if !used.contains(&port) && !machine.listens(port).await {
                    return Ok(port);
                }
                if attempt < 7 {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
            }
            for port in std::iter::once(preferred).chain(ALTERNATIVES) {
                if !used.contains(&port) && !machine.listens(port).await {
                    return Ok(port);
                }
            }
            break;
        }
        Err(Problem::no_port(preferred))
    }

    /// Start `tailscale serve` in the foreground, where Tailscale itself removes
    /// the setup once the command ends and refuses ports that are in use.
    /// `executable` is fft, whose hidden guard command ends it if fft dies.
    pub fn publish(&self, executable: &Path, port: u16, target: &str) -> io::Result<Guard> {
        let mut command = Command::new(executable);
        command
            .args(["tailscale-guard", "--"])
            .arg(&self.program)
            .args(serve_args(port, target))
            .env("TAILSCALE_BE_CLI", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Keep Ctrl-C in a terminal from reaching it before connections drain.
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn()?;
        let output = Arc::new(Mutex::new(Vec::new()));
        collect(child.stdout.take().unwrap(), output.clone());
        collect(child.stderr.take().unwrap(), output.clone());
        let input = child.stdin.take().unwrap();
        Ok(Guard {
            child,
            input,
            output,
        })
    }
}

fn serve_args(port: u16, target: &str) -> [String; 3] {
    ["serve".into(), format!("--https={port}"), target.into()]
}

fn collect(pipe: impl AsyncRead + Send + Unpin + 'static, output: Arc<Mutex<Vec<String>>>) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(pipe).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut output = output.lock().unwrap();
            if output.len() < 50 {
                output.push(line);
            }
        }
    });
}

/// A running `tailscale serve`. Dropping this closes the guard's input, which ends it.
pub(crate) struct Guard {
    child: Child,
    /// Held here because waiting for a child closes the input it still owns.
    input: ChildStdin,
    output: Arc<Mutex<Vec<String>>>,
}

impl Guard {
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Wait for an unexpected end and return what the command printed.
    pub async fn ended(&mut self) -> String {
        let _ = self.child.wait().await;
        // The readers finish with the process. Give them a chance to run.
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.output.lock().unwrap().join("\n")
    }

    /// The page to enable HTTPS, which the command prints before it waits for that.
    pub fn consent_link(&self) -> Option<String> {
        consent_link(&self.output.lock().unwrap())
    }

    pub async fn stop(mut self) {
        drop(self.input);
        if timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            tracing::warn!("tailscale serve did not stop in time");
            let _ = self.child.kill().await;
        }
    }
}

pub(crate) fn consent_link(output: &[String]) -> Option<String> {
    output
        .iter()
        .map(|line| line.trim())
        .find(|line| line.starts_with("https://login.tailscale.com/") && !line.contains(' '))
        .map(Into::into)
}

/// Run `tailscale serve` until it ends, or until fft closes the other end of
/// our input, which also happens when fft crashes.
pub fn run_guard(command: &[OsString]) -> io::Result<()> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| io::Error::other("missing command"))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(guard(program, args))
}

async fn guard(program: &OsStr, args: &[OsString]) -> io::Result<()> {
    let (closed, input) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = io::stdin().lock().read_to_end(&mut Vec::new());
        let _ = closed.send(());
    });
    let mut signal = crate::server::shutdown_signals()?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .spawn()?;
    tokio::select! {
        status = child.wait() => std::process::exit(status?.code().unwrap_or(1)),
        _ = input => {}
        _ = signal() => {}
    }
    // The command can be a shell script that started the real one, as with the
    // macOS app, so end the whole group. It is ours alone.
    #[cfg(unix)]
    if let Ok(group) = libc::pid_t::try_from(std::process::id())
        // SAFETY: plain system calls without memory arguments.
        && unsafe { libc::getpgrp() } == group
    {
        unsafe { libc::kill(-group, libc::SIGTERM) };
        let _ = timeout(Duration::from_secs(1), child.wait()).await;
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    child.kill().await
}

/// What fft remembers between runs, shared by all servers for a library.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    /// Turned on in the settings.
    pub enabled: bool,
    /// The last port, so that addresses on other devices keep working.
    pub port: Option<u16>,
    /// Each `tailscale serve` that runs now, or ran when its fft was killed.
    pub running: Vec<Running>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Running {
    /// Process group, which is also the guard's process ID.
    pub group: u32,
    pub port: u16,
    pub target: String,
}

impl Saved {
    pub fn load(dir: &Path) -> io::Result<Self> {
        let path = dir.join(STATE);
        match fs::read(&path) {
            Ok(json) => Ok(serde_json::from_slice(&json).unwrap_or_else(|error| {
                tracing::warn!(path = %path.display(), %error, "ignoring invalid Tailscale state");
                Self::default()
            })),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// Change the current state, not a copy from earlier, which another server
    /// may have changed since.
    pub async fn change(
        dir: &Path,
        change: impl FnOnce(&mut Self) + Send + 'static,
    ) -> io::Result<()> {
        let dir = dir.to_owned();
        tokio::task::spawn_blocking(move || {
            // Closing the file unlocks it. Never remove it while others can open it.
            let lock = fs::File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join(LOCK))?;
            lock.lock()?;
            let mut saved = Self::load(&dir)?;
            change(&mut saved);
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            serde_json::to_writer(&mut file, &saved)?;
            file.flush()?;
            file.persist(dir.join(STATE)).map_err(|e| e.error)?;
            Ok(())
        })
        .await?
    }
}

/// End what is left of a `tailscale serve` whose guard is gone. It would keep
/// publishing a port that any program may use by now. True once nothing is
/// left, false if the guard is alive, as another server is using it.
pub(crate) async fn end_leftover(running: &Running) -> io::Result<bool> {
    // Usually the guard ended everything. Slim containers have no `ps` to ask.
    #[cfg(unix)]
    if group_is_gone(running.group).await {
        return Ok(true);
    }
    #[cfg(unix)]
    for attempt in 0..10 {
        let list = Command::new("ps")
            .args(["-A", "-ww", "-o", "pid=,pgid=,command="])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let list = timeout(COMMAND_TIMEOUT, list)
            .await
            .map_err(|_| io::Error::other("ps took too long"))??;
        if !list.status.success() || list.stdout.is_empty() {
            return Err(io::Error::other("ps failed"));
        }
        let Some(left) = leftovers(&String::from_utf8_lossy(&list.stdout), running) else {
            return Ok(false);
        };
        if left.is_empty() {
            return Ok(true);
        }
        let signal = if attempt < 5 {
            libc::SIGTERM
        } else {
            libc::SIGKILL
        };
        for pid in left {
            tracing::info!(pid, port = running.port, "ending leftover tailscale serve");
            // SAFETY: a plain system call without memory arguments.
            if unsafe { libc::kill(pid, signal) } != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    #[cfg(unix)]
    return Err(io::Error::other("it is still running"));
    #[cfg(not(unix))]
    {
        let _ = running;
        Ok(true)
    }
}

#[cfg(unix)]
async fn group_is_gone(group: u32) -> bool {
    let Some(group) = libc::pid_t::try_from(group).ok().filter(|&group| group > 1) else {
        return false;
    };
    // Ended processes stay visible for a moment.
    for _ in 0..5 {
        // SAFETY: signal 0 only checks whether any process is left.
        if unsafe { libc::kill(-group, 0) } != 0
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// Process IDs can be reused, so the group and the full arguments must match.
/// `None` if the guard is alive.
#[cfg(unix)]
fn leftovers(list: &str, running: &Running) -> Option<Vec<libc::pid_t>> {
    let args = serve_args(running.port, &running.target).join(" ");
    let group = i64::from(running.group);
    let mut found = Vec::new();
    for line in list.lines() {
        let mut fields = line.split_whitespace();
        let mut number = || fields.next()?.parse::<i64>().ok();
        let (Some(pid), Some(pgid)) = (number(), number()) else {
            continue;
        };
        if pgid != group || !line.trim_end().ends_with(&args) {
            continue;
        }
        if pid == group {
            return None;
        }
        found.extend(libc::pid_t::try_from(pid));
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status() -> Value {
        json!({
            "Version": "1.102.3-t9329c3677",
            "BackendState": "Running",
            "Self": {
                "DNSName": "Reader.tail1234.ts.net.",
                "UserID": 12345678901234567_i64,
                "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"],
            },
            "User": {"12345678901234567": {"LoginName": "owner@example.com"}},
            "CertDomains": ["reader.tail1234.ts.net"],
        })
    }

    fn parse(status: &Value) -> Result<Machine, Problem> {
        Machine::parse(status.to_string().as_bytes())
    }

    #[test]
    fn reads_the_machine_and_its_owner() {
        let machine = parse(&status()).unwrap();
        assert_eq!(machine.name, "reader.tail1234.ts.net");
        assert!(machine.https);
        assert_eq!(machine.origin(443), "https://reader.tail1234.ts.net");
        assert_eq!(machine.origin(8443), "https://reader.tail1234.ts.net:8443");
        let allow = ["friend@example.com".into(), "owner@example.com".into()];
        assert_eq!(
            machine.logins(&allow).unwrap(),
            ["owner@example.com", "friend@example.com"]
        );

        // Tagged machines report a placeholder user.
        let mut tagged = status();
        tagged["Self"]["Tags"] = json!(["tag:server"]);
        let machine = parse(&tagged).unwrap();
        assert_eq!(machine.owner, Owner::Tagged);
        assert_eq!(machine.logins(&[]).unwrap_err().code, ProblemCode::NoOwner);
        assert_eq!(machine.logins(&allow[..1]).unwrap(), ["friend@example.com"]);

        // Without its user, the owner must not be left out silently.
        let mut unknown = status();
        unknown["User"] = Value::Null;
        let machine = parse(&unknown).unwrap();
        assert_eq!(machine.owner, Owner::Unknown);
        assert_eq!(
            machine.logins(&allow).unwrap_err().code,
            ProblemCode::Failed
        );
    }

    #[test]
    fn explains_why_tailscale_is_not_ready() {
        use ProblemCode::*;
        for (state, code) in [
            ("NeedsLogin", SignedOut),
            ("NeedsMachineAuth", NeedsApproval),
            ("Stopped", Stopped),
            ("Starting", Stopped),
            ("NoState", Stopped),
        ] {
            let mut status = status();
            status["BackendState"] = state.into();
            assert_eq!(parse(&status).unwrap_err().code, code, "{state}");
        }
        let mut old = status();
        old["Version"] = "1.50.1".into();
        assert_eq!(parse(&old).unwrap_err().code, Outdated);
        assert_eq!(Machine::parse(b"null").unwrap_err().code, Failed);
        for (text, code) in [
            (
                "Access denied: serve config denied\n\nUse 'sudo tailscale serve 3000'.",
                Permission,
            ),
            (
                "failed to connect to local Tailscale service; is Tailscale running?",
                Stopped,
            ),
            ("flag provided but not defined: -https", Outdated),
            ("something else", Failed),
            ("", Failed),
        ] {
            assert_eq!(Problem::from_output(text).code, code, "{text}");
        }
    }

    #[test]
    fn knows_every_port_in_use() {
        let setup = Setup(json!({
            "TCP": {"443": {"HTTPS": true}, "5432": {"TCPForward": "127.0.0.1:5432"}},
            "Web": {"reader.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:1"}}}},
            "AllowFunnel": {"reader.ts.net:10000": true},
            "Foreground": {"session": {
                "TCP": {"8443": {"HTTPS": true}},
                "Web": {"reader.ts.net:8443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:2"}}}},
            }},
        }));
        assert_eq!(setup.ports(), HashSet::from([443, 5432, 8443, 10000]));
        assert!(setup.publishes("reader.ts.net", 8443, "http://127.0.0.1:2"));
        assert!(!setup.publishes("reader.ts.net", 8443, "http://127.0.0.1:3"));
        // A background setup is never ours.
        assert!(!setup.publishes("reader.ts.net", 443, "http://127.0.0.1:1"));
        // `null` is the status without any setup.
        assert!(Setup(Value::Null).ports().is_empty());
    }

    #[tokio::test]
    async fn notices_programs_on_the_tailnet_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut machine = parse(&status()).unwrap();
        machine.addresses = vec![[127, 0, 0, 1].into()];
        assert!(machine.listens(port).await);
        // A port that nothing uses. Others could be taken by tests that run now.
        assert!(!machine.listens(1).await);
    }

    #[test]
    fn finds_the_page_that_enables_https() {
        let output = [
            "",
            "Serve is not enabled on your tailnet.",
            "To enable, visit:",
            "",
            "         https://login.tailscale.com/f/serve?node=n123",
        ]
        .map(String::from);
        assert_eq!(
            consent_link(&output).unwrap(),
            "https://login.tailscale.com/f/serve?node=n123"
        );
        assert_eq!(consent_link(&output[..3]), None);
    }

    #[cfg(unix)]
    #[test]
    fn only_ends_processes_that_fft_left_behind() {
        let running = Running {
            group: 70,
            port: 443,
            target: "http://127.0.0.1:5000".into(),
        };
        let serve = "/bin/tailscale serve --https=443 http://127.0.0.1:5000";
        let list = format!(
            "  71    70 /bin/sh {serve}\n  72 70 {serve}\n  73 73 {serve}\n  74 70 vim\n  \
             75 70 {serve}0\n"
        );
        assert_eq!(leftovers(&list, &running), Some(vec![71, 72]));
        let guarded = format!("70 70 fft tailscale-guard -- {serve}\n{list}");
        assert_eq!(leftovers(&guarded, &running), None);
    }
}
