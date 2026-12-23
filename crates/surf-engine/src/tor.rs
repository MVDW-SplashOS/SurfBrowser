//! Tor windows (as Brave's Private Windows with Tor): pages of the Tor
//! session go through a tor process the browser starts itself, over SOCKS5
//! with remote DNS. SplashOS's CEF build sends each request's top-frame site
//! as SOCKS credentials to that one port (patches/splash/tor-socks-chromium),
//! so Tor gives every site its own circuit. WebRTC may only use the proxy.
//!
//! tor runs from the first Tor page until the Tor session ends
//! ([`crate::end_tor_session`]) or the browser exits (tor watches our pid).
//! `SURF_TOR` names the tor binary; else `tor` is looked up in PATH.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::OnceLock;

use gtk::glib;

/// Where the Tor connection is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TorStatus {
    /// No tor process (no Tor page yet, or the Tor session ended).
    Stopped,
    /// tor is building its first circuit: percent done, what it does.
    Connecting { percent: u8, summary: String },
    /// Pages can load.
    Connected,
    /// tor could not start or stopped: why.
    Failed(String),
}

/// The loopback port tor's SOCKS listener uses, chosen at startup: the CEF
/// patch only sends site credentials to this port.
static SOCKS_PORT: OnceLock<u16> = OnceLock::new();

type Observer = Rc<dyn Fn(&TorStatus)>;

thread_local! {
    static STATUS: RefCell<TorStatus> = const { RefCell::new(TorStatus::Stopped) };
    static OBSERVERS: RefCell<Vec<(u64, Observer)>> = const { RefCell::new(Vec::new()) };
    static NEXT_OBSERVER: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    static ON_CONNECTED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
    static CHILD: RefCell<Option<Child>> = const { RefCell::new(None) };
    /// Bumped for every tor started: lines of an older one are ignored.
    static GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Picks the SOCKS port (once, before CEF starts) and returns the
/// `enable-features` entry for the CEF patch.
pub(crate) fn feature_switch() -> Option<String> {
    let port = *SOCKS_PORT.get_or_init(|| {
        // a free port now; tor binds it when a Tor window opens
        std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_or(0, |a| a.port())
    });
    (port != 0).then(|| format!("SplashSocksSiteCredentials:port/{port}"))
}

/// The proxy the Tor session uses.
pub(crate) fn proxy_server() -> Option<String> {
    SOCKS_PORT.get().filter(|p| **p != 0).map(|p| format!("socks5://127.0.0.1:{p}"))
}

pub fn tor_status() -> TorStatus {
    STATUS.with_borrow(Clone::clone)
}

/// Calls `f` (on the UI thread) whenever the status changes; returns an id
/// for [`disconnect_tor_status`].
pub fn connect_tor_status(f: impl Fn(&TorStatus) + 'static) -> u64 {
    let id = NEXT_OBSERVER.get();
    NEXT_OBSERVER.set(id + 1);
    OBSERVERS.with_borrow_mut(|o| o.push((id, Rc::new(f))));
    id
}

pub fn disconnect_tor_status(id: u64) {
    OBSERVERS.with_borrow_mut(|o| o.retain(|(i, _)| *i != id));
}

fn set_status(status: TorStatus) {
    if STATUS.with_borrow(|s| *s == status) {
        return;
    }
    match &status {
        TorStatus::Connecting { percent, summary } => log::debug!("tor: {percent}% {summary}"),
        other => log::info!("tor: {other:?}"),
    }
    STATUS.replace(status.clone());
    let observers: Vec<Observer> = OBSERVERS.with_borrow(|o| o.iter().map(|(_, f)| f.clone()).collect());
    for f in observers {
        f(&status);
    }
    if status == TorStatus::Connected {
        for f in ON_CONNECTED.with_borrow_mut(std::mem::take) {
            f();
        }
    }
}

/// Runs `f` once Tor is connected (now if it is), starting tor if needed.
pub(crate) fn when_connected(f: impl FnOnce() + 'static) {
    if tor_status() == TorStatus::Connected {
        f();
        return;
    }
    ON_CONNECTED.with_borrow_mut(|v| v.push(Box::new(f)));
    start();
}

fn tor_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SURF_TOR") {
        return Some(path.into());
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    std::env::split_paths(&path).chain([PathBuf::from("/usr/sbin")]).map(|d| d.join("tor")).find(|p| p.is_file())
}

/// GeoIP files next to the tor binary (`<prefix>/share/tor/geoip{,6}`).
fn geoip_args(tor: &Path) -> Vec<std::ffi::OsString> {
    let real = std::fs::canonicalize(tor).unwrap_or_else(|_| tor.to_owned());
    let Some(share) = real.parent().and_then(Path::parent).map(|p| p.join("share/tor")) else { return Vec::new() };
    let mut args = Vec::new();
    for (option, file) in [("--GeoIPFile", "geoip"), ("--GeoIPv6File", "geoip6")] {
        if share.join(file).is_file() {
            args.push(option.into());
            args.push(share.join(file).into());
        }
    }
    args
}

/// tor's state (consensus, guards): kept, so later sessions connect faster.
fn data_dir() -> PathBuf {
    glib::user_cache_dir().join("surf-browser").join("tor")
}

/// Control files of the running tor (its port, cookie): runtime only.
fn control_dir() -> PathBuf {
    glib::user_runtime_dir().join("surf-browser-tor")
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // tor refuses a data directory others can read
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Starts tor unless it runs (or is starting).
pub fn start() {
    if matches!(tor_status(), TorStatus::Connecting { .. } | TorStatus::Connected) {
        return;
    }
    let Some(socks) = proxy_server() else {
        return set_status(TorStatus::Failed("No free port for Tor".into()));
    };
    let Some(tor) = tor_binary() else {
        return set_status(TorStatus::Failed("Tor is not installed".into()));
    };
    let (data, control) = (data_dir(), control_dir());
    if let Err(e) = private_dir(&data).and_then(|_| private_dir(&control)) {
        return set_status(TorStatus::Failed(format!("Cannot create Tor's folder: {e}")));
    }
    let _ = std::fs::remove_file(control.join("controlport"));
    let port = socks.trim_start_matches("socks5://");
    let mut command = Command::new(&tor);
    command
        .args(["--ignore-missing-torrc", "-f", "/dev/null", "--defaults-torrc", "/dev/null"])
        .arg("--DataDirectory")
        .arg(&data)
        // the default IsolateSOCKSAuth gives each site (its credentials) its own circuit
        .args(["--SocksPort", &format!("{port} IsolateSOCKSAuth")])
        .args(["--ControlPort", "auto", "--CookieAuthentication", "1"])
        .arg("--ControlPortWriteToFile")
        .arg(control.join("controlport"))
        .arg("--CookieAuthFile")
        .arg(control.join("control_auth_cookie"))
        .args(["--__OwningControllerProcess", &std::process::id().to_string()])
        .args(["--ClientOnly", "1", "--AvoidDiskWrites", "1", "--Log", "notice stdout"])
        // relays' countries (the circuit view): tor's GeoIP files, which a
        // tor without a torrc looks for at its build's path
        .args(geoip_args(&tor))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // tor ends with us even if we crash
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return set_status(TorStatus::Failed(format!("Tor did not start: {e}"))),
    };
    log::info!("tor started ({}, pid {}, SOCKS {port})", tor.display(), child.id());
    let generation = GENERATION.get() + 1;
    GENERATION.set(generation);
    let stdout = child.stdout.take();
    CHILD.replace(Some(child));
    set_status(TorStatus::Connecting { percent: 0, summary: "Starting".into() });
    if let Some(stdout) = stdout {
        std::thread::spawn(move || read_log(stdout, generation));
    }
}

/// Follows tor's log (its stdout) on a thread: bootstrap progress, errors.
fn read_log(stdout: impl Read, generation: u64) {
    let mut last_problem = None::<String>;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let update = if let Some((percent, summary)) = bootstrap_line(&line) {
            Some(if percent >= 100 { TorStatus::Connected } else { TorStatus::Connecting { percent, summary } })
        } else {
            if line.contains("[err]") || line.contains("[warn]") {
                log::warn!("tor: {line}");
                last_problem = line.split("] ").nth(1).map(str::to_owned);
            }
            None
        };
        if let Some(status) = update {
            glib::MainContext::default().invoke(move || {
                if GENERATION.get() == generation {
                    set_status(status);
                }
            });
        }
    }
    // stdout closed: tor exited
    glib::MainContext::default().invoke(move || {
        if GENERATION.get() != generation {
            return;
        }
        if let Some(mut child) = CHILD.take() {
            let _ = child.wait();
        }
        let why = last_problem.unwrap_or_else(|| "Tor stopped".into());
        set_status(TorStatus::Failed(why));
    });
}

/// `(percent, summary)` of a "Bootstrapped 45% (tag): Summary" log line.
fn bootstrap_line(line: &str) -> Option<(u8, String)> {
    let rest = &line[line.find("Bootstrapped ")? + "Bootstrapped ".len()..];
    let (percent, rest) = rest.split_once('%')?;
    let summary = rest.split_once("): ").map_or("", |(_, s)| s);
    Some((percent.trim().parse().ok()?, summary.trim().to_owned()))
}

/// Stops tor (the Tor session ended).
pub(crate) fn stop() {
    GENERATION.set(GENERATION.get() + 1);
    ON_CONNECTED.with_borrow_mut(Vec::clear);
    if let Some(mut child) = CHILD.take() {
        let _ = child.kill();
        let _ = child.wait();
        log::info!("tor stopped");
    }
    set_status(TorStatus::Stopped);
}

/// Runs `work` on a thread, then `done` with its result on the UI thread.
fn on_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(Option<T>) + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    let done = RefCell::new(Some(done));
    glib::timeout_add_local(std::time::Duration::from_millis(30), move || {
        let result = match rx.try_recv() {
            Ok(value) => Some(value),
            Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(_) => None,
        };
        if let Some(f) = done.take() {
            f(result);
        }
        glib::ControlFlow::Break
    });
}

/// New circuits for new connections (tor's NEWNYM); `done` gets whether
/// tor took it. The session's open connections are closed by the caller.
pub(crate) fn new_identity(done: impl FnOnce(bool) + 'static) {
    let control = control_dir();
    on_thread(
        move || Control::open(&control).and_then(|mut c| c.command("SIGNAL NEWNYM")).map(drop),
        |result| done(report(result, "new circuits").is_some()),
    );
}

fn report<T>(result: Option<std::io::Result<T>>, what: &str) -> Option<T> {
    match result {
        Some(Ok(value)) => Some(value),
        Some(Err(e)) => {
            log::warn!("tor: {what} failed: {e}");
            None
        }
        None => None,
    }
}

/// One relay of a circuit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relay {
    pub nickname: String,
    pub fingerprint: String,
    /// Its IP address, if tor knows it.
    pub address: Option<String>,
    /// ISO 3166 country code (lowercase), if tor's GeoIP knows it.
    pub country: Option<String>,
}

/// The Tor circuit a site's pages use, from this computer outwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Circuit {
    pub relays: Vec<Relay>,
    /// An onion site: the last relay is the rendezvous point, and the
    /// site's own relays are not known.
    pub onion: bool,
    /// Other routes to the same exit the site's traffic is split over
    /// (Tor's Conflux): these are the fastest of them.
    pub other_legs: usize,
}

/// The circuit the Tor session uses for `host`'s site (the newest, when
/// there are several), or `None`.
pub fn site_circuit(host: &str, done: impl FnOnce(Option<Circuit>) + 'static) {
    let (control, host) = (control_dir(), host.to_ascii_lowercase());
    on_thread(
        move || {
            let mut c = Control::open(&control)?;
            let status = c.command("GETINFO circuit-status")?;
            let Some(circuit) = pick_circuit(&status, &host) else { return Ok(None) };
            let relays = circuit
                .path
                .iter()
                .map(|(fingerprint, nickname)| {
                    let address = c
                        .command(&format!("GETINFO ns/id/{fingerprint}"))
                        .ok()
                        .and_then(|lines| lines.iter().find_map(|l| router_address(l)));
                    let country = address.as_ref().and_then(|ip| {
                        let reply = c.command(&format!("GETINFO ip-to-country/{ip}")).ok()?;
                        let code = reply.first()?.rsplit('=').next()?.to_ascii_lowercase();
                        (code.len() == 2 && code != "??").then_some(code)
                    });
                    Relay { nickname: nickname.clone(), fingerprint: fingerprint.clone(), address, country }
                })
                .collect();
            Ok(Some(Circuit { relays, onion: circuit.onion, other_legs: circuit.other_legs }))
        },
        |result| done(report(result, "circuit lookup").flatten()),
    );
}

/// Closes the circuits of `host`'s site: its next connections get a new
/// one (Tor Browser's "New Tor circuit for this site"). `done` gets
/// whether there was one.
pub(crate) fn close_site_circuits(host: &str, done: impl FnOnce(bool) + 'static) {
    let (control, host) = (control_dir(), host.to_ascii_lowercase());
    on_thread(
        move || {
            let mut c = Control::open(&control)?;
            let status = c.command("GETINFO circuit-status")?;
            let ids: Vec<String> = parse_circuits(&status)
                .into_iter()
                .filter(|circuit| circuit.site.as_deref().is_some_and(|site| site_matches(&host, site)))
                .map(|circuit| circuit.id)
                .collect();
            for id in &ids {
                // already gone is fine
                let _ = c.command(&format!("CLOSECIRCUIT {id}"));
            }
            Ok(!ids.is_empty())
        },
        |result| done(report(result, "new circuit for a site").unwrap_or(false)),
    );
}

/// A line of tor's circuit-status.
#[derive(Debug, PartialEq, Eq)]
struct CircuitLine {
    id: String,
    built: bool,
    /// (fingerprint, nickname) from the first hop out.
    path: Vec<(String, String)>,
    /// The SOCKS username its streams came with: the site (see the CEF patch).
    site: Option<String>,
    purpose: String,
    created: String,
    onion: bool,
    /// Conflux: the linked set and this leg's round trip time.
    conflux: Option<String>,
    rtt: u64,
    /// Filled in by pick_circuit.
    other_legs: usize,
}

fn unquote(value: &str) -> String {
    let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
    value.replace("\\\"", "\"").replace("\\\\", "\\")
}

fn parse_circuits(lines: &[String]) -> Vec<CircuitLine> {
    lines
        .iter()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let id = words.next()?.to_owned();
            let built = words.next()? == "BUILT";
            let mut circuit = CircuitLine {
                id,
                built,
                path: Vec::new(),
                site: None,
                purpose: String::new(),
                created: String::new(),
                onion: false,
                conflux: None,
                rtt: u64::MAX,
                other_legs: 0,
            };
            for word in words {
                if let Some(path) = word.strip_prefix('$') {
                    circuit.path = path
                        .split(",$")
                        .map(|hop| {
                            let (fp, nick) = hop.split_once(['~', '=']).unwrap_or((hop, ""));
                            (fp.trim_start_matches('$').to_owned(), nick.to_owned())
                        })
                        .collect();
                } else if let Some((key, value)) = word.split_once('=') {
                    match key {
                        "SOCKS_USERNAME" => circuit.site = Some(unquote(value).to_ascii_lowercase()),
                        "PURPOSE" => circuit.purpose = value.to_owned(),
                        "TIME_CREATED" => circuit.created = value.to_owned(),
                        "REND_QUERY" => circuit.onion = true,
                        "CONFLUX_ID" => circuit.conflux = Some(value.to_owned()),
                        "CONFLUX_RTT" => circuit.rtt = value.parse().unwrap_or(u64::MAX),
                        _ => {}
                    }
                }
            }
            circuit.onion |= circuit.purpose.starts_with("HS_CLIENT");
            Some(circuit)
        })
        .collect()
}

/// Whether a circuit for the site `site` (the SOCKS username) serves `host`.
fn site_matches(host: &str, site: &str) -> bool {
    host == site || host.strip_suffix(site).is_some_and(|rest| rest.ends_with('.'))
}

fn pick_circuit(lines: &[String], host: &str) -> Option<CircuitLine> {
    let onion = host.ends_with(".onion");
    let mut matching: Vec<CircuitLine> = parse_circuits(lines)
        .into_iter()
        .filter(|c| c.built && !c.path.is_empty())
        .filter(|c| c.site.as_deref().is_some_and(|site| site_matches(host, site)))
        // an onion site's pages use the rendezvous circuit; Conflux links
        // two general circuits to one exit
        .filter(|c| match onion {
            true => c.purpose == "HS_CLIENT_REND",
            false => c.purpose == "GENERAL" || c.purpose.starts_with("CONFLUX"),
        })
        .collect();
    let newest = matching
        .iter()
        .max_by(|a, b| a.created.cmp(&b.created).then(a.id.len().cmp(&b.id.len())).then(a.id.cmp(&b.id)))?;
    let Some(set) = newest.conflux.clone() else {
        let id = newest.id.clone();
        return matching.into_iter().find(|c| c.id == id);
    };
    matching.retain(|c| c.conflux.as_ref() == Some(&set));
    let legs = matching.len();
    let mut fastest = matching.into_iter().min_by_key(|c| c.rtt)?;
    fastest.other_legs = legs - 1;
    Some(fastest)
}

/// The address of an "r" line of a router status.
fn router_address(line: &str) -> Option<String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    (words.first() == Some(&"r") && words.len() >= 7).then(|| words[6].to_owned())
}

/// A connection to the running tor's control port, authenticated.
struct Control {
    stream: std::net::TcpStream,
    reader: BufReader<std::net::TcpStream>,
}

impl Control {
    fn open(dir: &Path) -> std::io::Result<Self> {
        use std::io::{Error, ErrorKind};
        let port_file = std::fs::read_to_string(dir.join("controlport"))?;
        let addr =
            port_file.trim().strip_prefix("PORT=").ok_or_else(|| Error::new(ErrorKind::InvalidData, "port file"))?;
        let cookie = std::fs::read(dir.join("control_auth_cookie"))?;
        let hex: String = cookie.iter().map(|b| format!("{b:02x}")).collect();
        let stream = std::net::TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
        let reader = BufReader::new(stream.try_clone()?);
        let mut control = Self { stream, reader };
        control.command(&format!("AUTHENTICATE {hex}"))?;
        Ok(control)
    }

    /// Sends `command`; the reply's lines (data blocks unwrapped, the final
    /// "OK" left out), or tor's error.
    fn command(&mut self, command: &str) -> std::io::Result<Vec<String>> {
        self.stream.write_all(format!("{command}\r\n").as_bytes())?;
        let mut lines = Vec::new();
        loop {
            let line = self.line()?;
            if line.len() < 4 {
                return Err(std::io::Error::other(format!("bad reply: {line}")));
            }
            let (code, sep, rest) = (&line[..3], &line[3..4], &line[4..]);
            if code != "250" {
                let verb = command.split(' ').next().unwrap_or_default();
                return Err(std::io::Error::other(format!("{verb}: {line}")));
            }
            match sep {
                "+" => {
                    // "key=" then the data, ended by "."
                    let key = rest.trim_end_matches('=');
                    if !key.is_empty() && !rest.ends_with('=') {
                        lines.push(rest.to_owned());
                    }
                    loop {
                        let data = self.line()?;
                        if data == "." {
                            break;
                        }
                        lines.push(data.strip_prefix('.').map(str::to_owned).unwrap_or(data));
                    }
                }
                "-" => lines.push(rest.to_owned()),
                _ => {
                    if rest != "OK" {
                        lines.push(rest.to_owned());
                    }
                    return Ok(lines);
                }
            }
        }
    }

    fn line(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(std::io::Error::other("tor closed the control connection"));
        }
        Ok(line.trim_end_matches(['\r', '\n']).to_owned())
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.stream.write_all(b"QUIT\r\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_lines() {
        assert_eq!(
            bootstrap_line(
                "Dec 16 13:50:01.000 [notice] Bootstrapped 45% (requesting_descriptors): Asking for relay descriptors"
            ),
            Some((45, "Asking for relay descriptors".into()))
        );
        assert_eq!(
            bootstrap_line("Dec 16 13:50:09.000 [notice] Bootstrapped 100% (done): Done"),
            Some((100, "Done".into()))
        );
        assert_eq!(bootstrap_line("Dec 16 13:50:09.000 [notice] Opening Socks listener"), None);
    }

    #[test]
    fn circuits() {
        let lines: Vec<String> = [
            "12 BUILT $AAAA~Guard1,$BBBB~Middle1,$CCCC~Exit1 BUILD_FLAGS=NEED_CAPACITY PURPOSE=GENERAL TIME_CREATED=2026-12-16T13:00:01.000000 SOCKS_USERNAME=\"example.com\" SOCKS_PASSWORD=\"surf\"",
            "15 BUILT $AAAA~Guard1,$DDDD~Middle2,$EEEE~Exit2 PURPOSE=GENERAL TIME_CREATED=2026-12-16T13:05:00.000000 SOCKS_USERNAME=\"example.com\"",
            "16 BUILT $AAAA~Guard1,$FFFF~Other PURPOSE=GENERAL TIME_CREATED=2026-12-16T13:06:00.000000 SOCKS_USERNAME=\"notexample.com\"",
            "17 EXTENDED $AAAA~Guard1 PURPOSE=GENERAL SOCKS_USERNAME=\"example.com\"",
        ]
        .map(String::from)
        .to_vec();
        let picked = pick_circuit(&lines, "www.example.com").expect("a circuit");
        assert_eq!(picked.id, "15");
        assert_eq!(picked.path[2], ("EEEE".to_owned(), "Exit2".to_owned()));
        assert_eq!(pick_circuit(&lines, "example.org"), None);
        let conflux: Vec<String> = [
            "5 BUILT $AA~a,$BB~b,$EX~exit PURPOSE=CONFLUX_LINKED TIME_CREATED=2026-12-16T13:18:37.299348 SOCKS_USERNAME=\"torproject.org\" CONFLUX_ID=59E7 CONFLUX_RTT=253670",
            "6 BUILT $CC~c,$DD~d,$EX~exit PURPOSE=CONFLUX_LINKED TIME_CREATED=2026-12-16T13:18:37.306594 SOCKS_USERNAME=\"torproject.org\" CONFLUX_ID=59E7 CONFLUX_RTT=98775",
        ]
        .map(String::from)
        .to_vec();
        let picked = pick_circuit(&conflux, "check.torproject.org").expect("a conflux leg");
        assert_eq!((picked.id.as_str(), picked.other_legs), ("6", 1));
        assert!(site_matches("example.com", "example.com"));
        assert!(!site_matches("notexample.com", "example.com"));
        assert_eq!(
            router_address("r Exit2 base64id base64digest 2026-12-16 12:00:00 185.220.101.181 9001 0"),
            Some("185.220.101.181".to_owned())
        );
    }

    /// A control port that answers with `replies` in turn.
    fn answering(name: &str, replies: &'static [&'static str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("surf-tor-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(dir.join("controlport"), format!("PORT={}\n", listener.local_addr().unwrap())).unwrap();
        std::fs::write(dir.join("control_auth_cookie"), b"\x0a\xff").unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            for reply in replies {
                let mut asked = String::new();
                lines.read_line(&mut asked).unwrap();
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        dir
    }

    #[test]
    fn the_control_port() {
        let dir = answering(
            "answers",
            &[
                "250 OK\r\n",
                "250-version=1\r\n250 done\r\n",
                "250+ns=\r\nr relay\r\n..dot\r\n.\r\n250 OK\r\n",
                "250+first line\r\nsecond\r\n.\r\n250 OK\r\n",
                "552 Unrecognized\r\n",
                "25\r\n",
            ],
        );
        let mut c = Control::open(&dir).unwrap();
        assert_eq!(c.command("GETINFO version").unwrap(), ["version=1", "done"]);
        assert_eq!(c.command("GETINFO ns").unwrap(), ["r relay", ".dot"]);
        assert_eq!(c.command("GETINFO x").unwrap(), ["first line", "second"]);
        assert_eq!(c.command("GETINFO nothing").unwrap_err().to_string(), "GETINFO: 552 Unrecognized");
        assert_eq!(c.command("GETINFO x").unwrap_err().to_string(), "bad reply: 25");
        assert!(c.command("GETINFO x").is_err());
        std::fs::remove_dir_all(dir).unwrap();
        // refused, and with nothing there
        let dir = answering("refuses", &["515 Bad authentication\r\n"]);
        assert!(report(Some(Control::open(&dir)), "a test").is_none());
        std::fs::write(dir.join("controlport"), "nonsense").unwrap();
        assert!(Control::open(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(Control::open(&dir).is_err());
        assert_eq!(report::<()>(None, "a thread that died"), None);
        assert_eq!(report(Some(Ok(1)), "a test"), Some(1));
    }

    #[test]
    fn onion_circuits() {
        let line = "9 BUILT $AA~a,$BB PURPOSE=HS_CLIENT_REND REND_QUERY=abc OTHER=1 CONFLUX_RTT=x SOCKS_USERNAME=\"abc.onion\"";
        let found = parse_circuits(&[line.to_string(), "short".into()]);
        assert_eq!(found.len(), 1);
        assert!(found[0].onion && found[0].rtt == u64::MAX);
        assert_eq!(found[0].path[1], ("BB".to_string(), String::new()));
        assert_eq!(pick_circuit(&[line.to_string()], "abc.onion").unwrap().id, "9");
        assert_eq!(router_address("r short"), None);
    }

    #[test]
    fn countries_next_to_the_program() {
        let dir = std::env::temp_dir().join(format!("surf-tor-geoip-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("share/tor")).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/tor"), "").unwrap();
        assert!(geoip_args(&dir.join("bin/tor")).is_empty());
        std::fs::write(dir.join("share/tor/geoip"), "").unwrap();
        std::fs::write(dir.join("share/tor/geoip6"), "").unwrap();
        let args = geoip_args(&dir.join("bin/tor"));
        assert_eq!((args.len(), args[0].to_str()), (4, Some("--GeoIPFile")));
        assert!(geoip_args(Path::new("/")).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
