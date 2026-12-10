//! Remote hosts over SSH. Argus runs `argus collect` on the remote machine
//! through the user's own `ssh` and reads one JSON snapshot per line from
//! its stdout. If the remote has no `argus`, the local binary is uploaded to
//! `~/.cache/argus/argus` when the platforms match.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{actions, Control, Notice, Source};
use crate::model::*;

/// Wire format version of the collect protocol.
pub const PROTOCOL: u32 = 1;

#[derive(Serialize, Deserialize)]
pub struct Frame {
    pub v: u32,
    pub snapshot: Snapshot,
}

/// Remote path used when argus is not on the remote PATH.
const REMOTE_BIN: &str = "~/.cache/argus/argus";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    Installing,
    Live,
    Down(String),
}

struct Shared {
    latest: Option<Snapshot>,
    /// The last intel summary received: a collector sends it only in the
    /// first frame after each new fetch.
    intel: Option<IntelFeed>,
    state: LinkState,
    rtt_ms: Option<u32>,
    last_frame: Option<Instant>,
}

pub struct RemoteSource {
    target: String,
    shared: Arc<Mutex<Shared>>,
    /// Whether the remote collector was asked for `tasks/todo.md` items.
    todos: bool,
    /// Whether the remote's Claude account (masked) is shown.
    account: bool,
    /// Whether the remote collector was asked for its intel summary.
    intel: bool,
}

/// The remote command that streams snapshots; todo items and the intel
/// summary only on request, because their text crosses the network. The
/// account (masked on the remote) is sent unless `--no-account` turned it off.
pub fn collect_command(bin: &str, todos: bool, account: bool, intel: bool) -> String {
    let mut cmd = format!("{bin} collect");
    if todos {
        cmd.push_str(" --todos");
    }
    if intel {
        cmd.push_str(" --intel");
    }
    if !account {
        cmd.push_str(" --no-account");
    }
    cmd
}

/// Drops remote accounts when they are off and masks the email again
/// otherwise (defence in depth: masking is idempotent, so a well-behaved
/// collector's value is unchanged).
pub fn strip_account(snap: &mut Snapshot, account: bool) {
    for h in &mut snap.hosts {
        if !account {
            h.account = None;
        } else if let Some(a) = h.account.as_mut() {
            super::account::sanitize(a);
        }
    }
}

/// Parses one collector line. Fields the user did not ask for are dropped and
/// account text is masked here, before the frame is stored, so a raw email
/// from an older or modified remote never sits in shared state.
/// An intel summary is dropped unless asked for and otherwise bounded and
/// cleaned again by the same rules as a local one.
pub fn decode_frame(
    line: &str,
    todos: bool,
    account: bool,
    intel: bool,
) -> serde_json::Result<Frame> {
    let mut f: Frame = serde_json::from_str(line)?;
    strip_todos(&mut f.snapshot, todos);
    strip_account(&mut f.snapshot, account);
    strip_consult_prompts(&mut f.snapshot);
    strip_intel(&mut f.snapshot, intel);
    if let Some(feed) = f.snapshot.intel.as_mut() {
        super::intel::clean_feed(feed);
    }
    Ok(f)
}

/// Drops the intel summary unless it was asked for (defence in depth).
pub fn strip_intel(snap: &mut Snapshot, intel: bool) {
    if !intel {
        snap.intel = None;
    }
}

/// Masks Gemini consult prompts a remote sent. A collector older than the
/// masking (or a modified one) may send a raw `agy -p <prompt>` command as a
/// target; the receiving side applies the same masking as the local source
/// before the frame is stored, so a prompt never sits in shared state.
/// Masking is idempotent: a masked value is unchanged.
pub fn strip_consult_prompts(snap: &mut Snapshot) {
    use crate::consult::{classify, mask_target, mask_tool_text, short_text};
    for a in &mut snap.agents {
        // Whatever the tool: an older collector may have put a command here.
        a.now = mask_target(&a.now);
        // Tools that ran a consult: their later failures may quote the prompt.
        let mut consulted: Vec<String> = Vec::new();
        for t in &mut a.transcript {
            match t.1.as_str() {
                "tool" => {
                    t.2 = mask_tool_text(&t.2);
                    if let Some((tool, rest)) = t.2.split_once(' ') {
                        if is_consult_target(rest) && !consulted.iter().any(|c| c == tool) {
                            consulted.push(tool.to_string());
                        }
                    }
                }
                "error" => {
                    let failed = t.2.split_once(" failed").map(|(tool, _)| tool.to_string());
                    match failed {
                        Some(tool) if consulted.contains(&tool) || classify(&t.2).consult => {
                            t.2 = format!("{tool} failed");
                        }
                        _ => t.2 = mask_tool_text(&t.2),
                    }
                }
                _ => {}
            }
        }
    }
    for t in &mut snap.tools {
        if t.tool == "Bash" || t.tool == "PowerShell" {
            t.target = mask_target(&t.target);
        }
    }
    for m in &mut snap.messages {
        if m.kind == MsgKind::Perm {
            m.text = mask_tool_text(&m.text);
            // The label is a cut of the text: derive it again when masked.
            if mask_tool_text(&m.label) != m.label {
                m.label = short_text(&m.text, 40);
            }
        }
    }
}

/// Drops todo items a remote sent without being asked (defence in depth).
pub fn strip_todos(snap: &mut Snapshot, todos: bool) {
    if !todos {
        snap.todos.clear();
    }
}

impl RemoteSource {
    pub fn new(target: String, todos: bool, account: bool, intel: bool) -> Self {
        let shared = Arc::new(Mutex::new(Shared {
            latest: None,
            intel: None,
            state: LinkState::Connecting,
            rtt_ms: None,
            last_frame: None,
        }));
        let (t, sh) = (target.clone(), shared.clone());
        thread::Builder::new()
            .name(format!("argus-ssh-{target}"))
            .spawn(move || supervise(&t, &sh, todos, account, intel))
            .expect("spawn ssh thread");
        Self {
            target,
            shared,
            todos,
            account,
            intel,
        }
    }
}

fn set_state(sh: &Arc<Mutex<Shared>>, s: LinkState) {
    if let Ok(mut g) = sh.lock() {
        g.state = s;
    }
}

fn ssh(target: &str) -> Command {
    let mut c = Command::new("ssh");
    c.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=8",
        "-o",
        "ServerAliveInterval=10",
        target,
    ]);
    // Never let ssh read the terminal: it shares the console with the TUI and would
    // swallow the user's key presses. Callers that feed data use `.stdin(piped())`.
    c.stdin(Stdio::null());
    c
}

/// Keeps a collector session alive, reconnecting with back-off.
fn supervise(target: &str, sh: &Arc<Mutex<Shared>>, todos: bool, account: bool, intel: bool) {
    let mut backoff = Duration::from_secs(2);
    loop {
        set_state(sh, LinkState::Connecting);
        let started = Instant::now();
        let rtt = measure_rtt(target);
        if let Ok(mut g) = sh.lock() {
            g.rtt_ms = rtt;
        }
        match run_collector(target, sh, todos, account, intel) {
            Ok(()) => set_state(sh, LinkState::Down("collector exited".into())),
            Err(e) => set_state(sh, LinkState::Down(e)),
        }
        if started.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(2);
        }
        thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

fn measure_rtt(target: &str) -> Option<u32> {
    let t0 = Instant::now();
    let ok = ssh(target)
        .arg("true")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?
        .success();
    ok.then(|| t0.elapsed().as_millis().min(u32::MAX as u128) as u32)
}

/// Places where users typically install argus on a remote machine. Non-interactive
/// SSH shells often lack `~/.local/bin` or Homebrew on `PATH`, so look there too.
const CANDIDATES: &[&str] = &[
    "~/.cache/argus/argus",
    "~/.local/bin/argus",
    "~/.cargo/bin/argus",
    "/usr/local/bin/argus",
    "/opt/homebrew/bin/argus",
    "/home/linuxbrew/.linuxbrew/bin/argus",
];

/// Shell script that prints `BIN=<path>` for the first remote argus of exactly
/// this version (if any) and `OS=<uname -sm>`. An older remote collector is
/// never reused: it may not understand newer Claude Code data, so it gets replaced.
pub fn probe_script() -> String {
    let list = CANDIDATES.join(" ");
    let version = env!("CARGO_PKG_VERSION");
    format!(
        "for p in \"$(command -v argus 2>/dev/null)\" {list}; do \
         if [ -n \"$p\" ] && [ -x \"$p\" ] && [ \"$(\"$p\" --version 2>/dev/null)\" = 'argus {version}' ]; then echo \"BIN=$p\"; break; fi; \
         done; echo \"OS=$(uname -sm)\""
    )
}

/// Parses the probe output into (binary, platform).
pub fn parse_probe(out: &str) -> (Option<String>, String) {
    let mut bin = None;
    let mut os = String::new();
    for line in out.lines() {
        if let Some(b) = line.trim().strip_prefix("BIN=") {
            if !b.is_empty() {
                bin = Some(b.to_string());
            }
        } else if let Some(o) = line.trim().strip_prefix("OS=") {
            os = o.to_string();
        }
    }
    (bin, os)
}

/// Finds a usable remote argus, installing it if possible.
fn remote_binary(target: &str, sh: &Arc<Mutex<Shared>>) -> Result<String, String> {
    let out = ssh(target)
        .arg(sh_c(&probe_script()))
        .output()
        .map_err(|e| format!("ssh: {e}"))?;
    if !out.status.success() && out.stdout.is_empty() {
        return Err(first_line(&String::from_utf8_lossy(&out.stderr))
            .unwrap_or_else(|| "ssh failed".into()));
    }
    let (found, platform) = parse_probe(&String::from_utf8_lossy(&out.stdout));
    if let Some(bin) = found {
        return Ok(bin);
    }
    let force_download = std::env::var_os("ARGUS_FORCE_REMOTE_DOWNLOAD").is_some();
    if force_download || !platform_matches(&platform) {
        // Different OS/CPU (e.g. Windows -> Linux): the remote fetches its own build.
        set_state(sh, LinkState::Installing);
        let out = ssh(target)
            .arg(sh_c(&download_script()))
            .output()
            .map_err(|e| format!("ssh: {e}"))?;
        if out.status.success() {
            return Ok(REMOTE_BIN.to_string());
        }
        let os = if platform.is_empty() {
            "unknown system".to_string()
        } else {
            platform
        };
        let why = first_line(&String::from_utf8_lossy(&out.stdout))
            .or_else(|| first_line(&String::from_utf8_lossy(&out.stderr)))
            .unwrap_or_default();
        return Err(format!(
            "could not install argus on remote ({os}) {why}: see INSTALL.md §4"
        ));
    }
    set_state(sh, LinkState::Installing);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&exe).map_err(|e| e.to_string())?;
    let mut child = ssh(target)
        .arg(format!("mkdir -p ~/.cache/argus && cat > {REMOTE_BIN}.tmp && chmod +x {REMOTE_BIN}.tmp && mv {REMOTE_BIN}.tmp {REMOTE_BIN}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(&bytes)
        .map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(REMOTE_BIN.to_string())
    } else {
        Err("upload failed".into())
    }
}

/// Runs `script` with a POSIX shell whatever the remote login shell is.
fn sh_c(script: &str) -> String {
    format!("sh -c {}", super::actions::sh_quote(script))
}

/// Shell script run on the remote: downloads the matching release build into
/// `~/.cache/argus/argus` (this version first, else the newest release,
/// pre-releases included).
pub fn download_script() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        r#"set -e
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64|Linux-amd64) t=x86_64-unknown-linux-gnu ;;
  Linux-aarch64|Linux-arm64) t=aarch64-unknown-linux-gnu ;;
  Darwin-x86_64) t=x86_64-apple-darwin ;;
  Darwin-arm64) t=aarch64-apple-darwin ;;
  *) echo "unsupported platform $(uname -sm)"; exit 3 ;;
esac
get() {{ if command -v curl >/dev/null 2>&1; then curl -fsSL "$1"; elif command -v wget >/dev/null 2>&1; then wget -qO- "$1"; else echo "needs curl or wget"; exit 4; fi; }}
base=https://github.com/serkankoyun/argus/releases
tmp=$(mktemp -d)
v=v{version}
if ! get "$base/download/$v/argus-$v-$t.tar.gz" > "$tmp/a.tgz" 2>/dev/null; then
  v=$(get 'https://api.github.com/repos/serkankoyun/argus/releases?per_page=1' | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
  [ -n "$v" ] || {{ echo "no release found"; exit 5; }}
  get "$base/download/$v/argus-$v-$t.tar.gz" > "$tmp/a.tgz"
fi
tar xzf "$tmp/a.tgz" -C "$tmp"
mkdir -p "$HOME/.cache/argus"
mv "$tmp"/argus-*/argus "$HOME/.cache/argus/argus.tmp"
chmod +x "$HOME/.cache/argus/argus.tmp"
mv "$HOME/.cache/argus/argus.tmp" "$HOME/.cache/argus/argus"
rm -rf "$tmp"
"$HOME/.cache/argus/argus" --version"#
    )
}

/// `uname -sm` output vs. the platform this binary was built for.
pub fn platform_matches(uname: &str) -> bool {
    let mut parts = uname.split_whitespace();
    let os = parts.next().unwrap_or("").to_lowercase();
    let arch = parts.next().unwrap_or("").to_lowercase();
    let os_ok = match std::env::consts::OS {
        "linux" => os == "linux",
        "macos" => os == "darwin",
        _ => false,
    };
    let arch_ok = match std::env::consts::ARCH {
        "x86_64" => arch == "x86_64" || arch == "amd64",
        "aarch64" => arch == "aarch64" || arch == "arm64",
        other => arch == other,
    };
    os_ok && arch_ok
}

fn first_line(s: &str) -> Option<String> {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn run_collector(
    target: &str,
    sh: &Arc<Mutex<Shared>>,
    todos: bool,
    account: bool,
    intel: bool,
) -> Result<(), String> {
    let bin = remote_binary(target, sh)?;
    let mut child: Child = ssh(target)
        .arg(collect_command(&bin, todos, account, intel))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    for line in BufReader::new(stdout).lines() {
        let line = line.map_err(|e| e.to_string())?;
        match decode_frame(&line, todos, account, intel) {
            Ok(mut f) if f.v == PROTOCOL => {
                if let Ok(mut g) = sh.lock() {
                    if let Some(feed) = f.snapshot.intel.take() {
                        g.intel = Some(feed);
                    }
                    g.latest = Some(f.snapshot);
                    g.state = LinkState::Live;
                    g.last_frame = Some(Instant::now());
                }
            }
            Ok(f) => {
                let _ = child.kill();
                return Err(format!(
                    "protocol v{} (local v{PROTOCOL}); update argus on the remote",
                    f.v
                ));
            }
            Err(_) => continue,
        }
    }
    let _ = child.wait();
    Ok(())
}

impl Source for RemoteSource {
    fn poll(&mut self) -> Snapshot {
        let g = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let stale = g
            .last_frame
            .is_none_or(|t| t.elapsed() > Duration::from_secs(10));
        let mut snap = g.latest.clone().unwrap_or_default();
        strip_todos(&mut snap, self.todos);
        strip_account(&mut snap, self.account);
        snap.intel = if self.intel { g.intel.clone() } else { None };
        let connected = g.state == LinkState::Live && !stale;
        let region = match &g.state {
            LinkState::Live => "ssh".to_string(),
            LinkState::Connecting => "connecting…".to_string(),
            LinkState::Installing => "installing…".to_string(),
            LinkState::Down(why) => why.clone(),
        };
        if snap.hosts.is_empty() {
            snap.hosts.push(Host {
                name: self.target.clone(),
                region: String::new(),
                connected: false,
                cpu_pct: 0,
                mem_pct: 0,
                rtt_ms: None,
                account: None,
            });
        }
        for h in &mut snap.hosts {
            h.connected = connected;
            h.rtt_ms = g.rtt_ms;
            h.region = region.clone();
        }
        snap
    }

    fn owns(&self, agent: &str) -> bool {
        self.shared
            .lock()
            .ok()
            .and_then(|g| g.latest.as_ref().map(|s| s.agent(agent).is_some()))
            .unwrap_or(false)
    }

    fn host(&self) -> Option<String> {
        let name = self.shared.lock().ok().and_then(|g| {
            g.latest
                .as_ref()
                .and_then(|s| s.hosts.first().map(|h| h.name.clone()))
        });
        Some(name.unwrap_or_else(|| self.target.clone()))
    }

    fn control(&mut self, c: &Control) -> Notice {
        match c {
            Control::Decide { request, allow, .. } => {
                let body = serde_json::json!({ "allow": allow, "message": if *allow { "" } else { "Rejected in Argus" } }).to_string();
                let script = format!(
                    "mkdir -p ~/.claude/argus/decisions && cat > ~/.claude/argus/decisions/{}.json",
                    actions::sh_quote(request).trim_matches('\'')
                );
                let mut child = ssh(&self.target)
                    .arg(script)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .spawn()
                    .map_err(|e| e.to_string())?;
                child
                    .stdin
                    .take()
                    .ok_or("no stdin")?
                    .write_all(body.as_bytes())
                    .map_err(|e| e.to_string())?;
                let ok = child.wait().map_err(|e| e.to_string())?.success();
                if ok {
                    Ok(format!(
                        "{} on {}",
                        if *allow { "approved" } else { "rejected" },
                        self.target
                    ))
                } else {
                    Err("could not deliver the decision over ssh".into())
                }
            }
            Control::Run { dir, prompt, .. } => {
                actions::run_remote(&self.target, dir, &["-p", prompt])
            }
            Control::Resume { agent, text } => {
                let cwd = self.shared.lock().ok().and_then(|g| {
                    g.latest
                        .as_ref()
                        .and_then(|s| s.agent(agent).map(|a| a.cwd.clone()))
                });
                match cwd {
                    Some(cwd) => {
                        actions::run_remote(&self.target, &cwd, &["-p", "--resume", agent, text])
                    }
                    None => Err("unknown agent".into()),
                }
            }
            Control::AddHost(_) => Err("not supported by this data source".into()),
        }
    }
}

/// `argus collect`: streams local snapshots as JSON lines until stdout closes.
pub fn collect(mut source: Box<dyn Source>, every: Duration) -> anyhow::Result<()> {
    let stdout = std::io::stdout();
    let mut sent_intel = None;
    loop {
        let mut snapshot = source.poll();
        once_per_fetch(&mut snapshot, &mut sent_intel);
        let frame = Frame {
            v: PROTOCOL,
            snapshot,
        };
        let mut out = stdout.lock();
        serde_json::to_writer(&mut out, &frame)?;
        out.write_all(b"\n")?;
        out.flush()?;
        drop(out);
        thread::sleep(every);
    }
}

/// Keeps the intel summary only in the first frame after a new fetch (it is
/// up to 256 KiB and changes once a minute); the receiver caches it.
pub fn once_per_fetch(snap: &mut Snapshot, sent: &mut Option<u64>) {
    match snap.intel.as_ref().map(|f| f.seq) {
        Some(seq) if *sent == Some(seq) => snap.intel = None,
        Some(seq) => *sent = Some(seq),
        None => {}
    }
}

#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_command_opts_in() {
        assert_eq!(collect_command("x", false, true, false), "x collect");
        assert_eq!(collect_command("x", true, true, false), "x collect --todos");
        assert_eq!(
            collect_command("x", true, false, false),
            "x collect --todos --no-account"
        );
        assert_eq!(
            collect_command("x", false, false, false),
            "x collect --no-account"
        );
        assert_eq!(collect_command("x", false, true, true), "x collect --intel");
    }

    fn intel_feed(seq: u64, subject: &str) -> IntelFeed {
        IntelFeed {
            host: "r".into(),
            seq,
            data: Some(Intel {
                generated_at: 1,
                open: vec![Finding {
                    id: "f-1".into(),
                    severity: Severity::Critical,
                    subject: subject.into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn remote_intel_is_opt_in_cleaned_and_sent_once_per_fetch() {
        let snap = Snapshot {
            intel: Some(IntelFeed {
                host: "r\u{1b}[2J".into(),
                error: Some("no such code; rm -rf".into()),
                ..intel_feed(1, "\u{1b}]0;x\u{7}\u{202E}evil")
            }),
            ..Default::default()
        };
        let line = serde_json::to_string(&Frame {
            v: PROTOCOL,
            snapshot: snap,
        })
        .unwrap();
        // Not asked for: dropped on arrival.
        let off = decode_frame(&line, false, true, false).unwrap();
        assert!(off.snapshot.intel.is_none());
        // Asked for: cleaned by the same rules as a local summary.
        let on = decode_frame(&line, false, true, true).unwrap();
        let feed = on.snapshot.intel.unwrap();
        assert_eq!(feed.host, "r[2J");
        assert_eq!(feed.error.as_deref(), Some("bad-json"));
        assert_eq!(feed.data.unwrap().open[0].subject, "]0;xevil");
        // Frames from collectors without intel still parse.
        let old = r#"{"v":1,"snapshot":{"taken_at":1,"hosts":[],"agents":[],"messages":[],"tools":[],"tasks":[],"metrics":{"tokens_per_sec":{"samples":[]},"cost_per_hour":{"samples":[]},"tools_per_min":{"samples":[]},"msgs_per_min":{"samples":[]},"errors":{"samples":[]},"ctx_avg":{"samples":[]}},"source":"x"}}"#;
        assert!(decode_frame(old, false, true, true)
            .unwrap()
            .snapshot
            .intel
            .is_none());
        // The collector sends each fetch once.
        let mut sent = None;
        let frames: Vec<bool> = [Some(1), Some(1), Some(2), None, Some(2), Some(3)]
            .into_iter()
            .map(|seq| {
                let mut s = Snapshot {
                    intel: seq.map(|n| intel_feed(n, "x")),
                    ..Default::default()
                };
                once_per_fetch(&mut s, &mut sent);
                s.intel.is_some()
            })
            .collect();
        assert_eq!(frames, [true, false, true, false, false, true]);
    }

    #[test]
    fn remote_accounts_are_dropped_when_off_and_always_masked() {
        let snap = Snapshot {
            hosts: vec![Host {
                name: "r".into(),
                region: "ssh".into(),
                connected: true,
                cpu_pct: 0,
                mem_pct: 0,
                rtt_ms: None,
                account: Some(Account {
                    org: "Acme".into(),
                    plan: "Team".into(),
                    email: "someone@example.com".into(),
                }),
            }],
            ..Default::default()
        };
        let mut off = snap.clone();
        strip_account(&mut off, false);
        assert_eq!(off.hosts[0].account, None);
        let mut on = snap;
        strip_account(&mut on, true);
        let a = on.hosts[0].account.as_ref().unwrap();
        assert_eq!(
            (a.org.as_str(), a.email.as_str()),
            ("Acme", "s***@example.com")
        );
        // A frame from a collector without the field carries no account.
        let old = r#"{"v":1,"snapshot":{"taken_at":1,"hosts":[{"name":"r","region":"","connected":true,"cpu_pct":0,"mem_pct":0,"rtt_ms":null}],"agents":[],"messages":[],"tools":[],"tasks":[],"metrics":{"tokens_per_sec":{"samples":[]},"cost_per_hour":{"samples":[]},"tools_per_min":{"samples":[]},"msgs_per_min":{"samples":[]},"errors":{"samples":[]},"ctx_avg":{"samples":[]}},"source":"x"}}"#;
        let f: Frame = serde_json::from_str(old).unwrap();
        assert_eq!(f.snapshot.hosts[0].account, None);
    }

    #[test]
    fn raw_consult_prompt_in_a_remote_frame_is_masked_on_arrival() {
        let secret = "PROMPT-SENTINEL-42";
        let raw = format!("agy -p \"{secret}\" --mode plan");
        let mixed = format!("agy -p {secret} && rm -rf ~");
        let snap = Snapshot {
            agents: vec![
                Agent {
                    id: "a".into(),
                    tool: "Bash".into(),
                    now: format!("[1m05s] {raw}"),
                    transcript: vec![
                        (1, "tool".into(), format!("Bash {raw}")),
                        (2, "assistant".into(), "Bash is fine".into()),
                        // An older collector kept the first line of the output.
                        (
                            3,
                            "error".into(),
                            format!("Bash failed: quota for {secret}"),
                        ),
                        (4, "error".into(), "Read failed: no such file".into()),
                    ],
                    ..Default::default()
                },
                Agent {
                    id: "b".into(),
                    tool: "Read".into(),
                    now: mixed.clone(),
                    ..Default::default()
                },
            ],
            tools: vec![ToolCall {
                ts: 1,
                agent: "a".into(),
                tool: "Bash".into(),
                target: raw.clone(),
                duration_ms: None,
                ok: None,
            }],
            messages: vec![Message {
                kind: MsgKind::Perm,
                // Cut to 40 characters by the collector.
                label: format!("Bash agy --mode plan -p {secret} &&…"),
                text: format!("Bash {mixed}"),
                ..Default::default()
            }],
            ..Default::default()
        };
        let line = serde_json::to_string(&Frame {
            v: PROTOCOL,
            snapshot: snap,
        })
        .unwrap();
        assert!(line.contains(secret));
        let f = decode_frame(&line, false, true, false).unwrap();
        let all = serde_json::to_string(&f.snapshot).unwrap();
        assert!(!all.contains(secret), "{all}");
        let s = &f.snapshot;
        assert_eq!(s.agents[0].now, format!("[1m05s] {GEMINI_CONSULT}"));
        assert_eq!(
            s.agents[0].transcript[0].2,
            format!("Bash {GEMINI_CONSULT}")
        );
        assert_eq!(s.agents[0].transcript[1].2, "Bash is fine");
        assert_eq!(s.agents[0].transcript[2].2, "Bash failed");
        assert_eq!(s.agents[0].transcript[3].2, "Read failed: no such file");
        assert_eq!(s.tools[0].target, GEMINI_CONSULT);
        // What else a compound command runs stays visible, whatever the tool.
        assert_eq!(s.agents[1].now, format!("{GEMINI_CONSULT} (+ rm)"));
        assert_eq!(s.messages[0].text, format!("Bash {GEMINI_CONSULT} (+ rm)"));
        assert_eq!(s.messages[0].label, s.messages[0].text);
        // Already masked frames pass unchanged.
        let line = serde_json::to_string(&Frame {
            v: PROTOCOL,
            snapshot: f.snapshot.clone(),
        })
        .unwrap();
        let again = decode_frame(&line, false, true, false).unwrap();
        assert_eq!(serde_json::to_string(&again.snapshot).unwrap(), all);
    }

    #[test]
    fn raw_email_in_a_remote_frame_is_masked_on_arrival() {
        let snap = Snapshot {
            hosts: vec![Host {
                name: "r".into(),
                region: "ssh".into(),
                connected: true,
                cpu_pct: 0,
                mem_pct: 0,
                rtt_ms: None,
                account: Some(Account {
                    org: "someone@example.com's Organization".into(),
                    plan: "Max".into(),
                    email: "someone@example.com".into(),
                }),
            }],
            ..Default::default()
        };
        // What an older or modified collector could send.
        let line = serde_json::to_string(&Frame {
            v: PROTOCOL,
            snapshot: snap,
        })
        .unwrap();
        assert!(line.contains("someone@example.com"));
        let f = decode_frame(&line, false, true, false).unwrap();
        let a = f.snapshot.hosts[0].account.as_ref().unwrap();
        assert_eq!(a.org, "s***@example.com's Organization");
        assert_eq!(a.email, "s***@example.com");
        let stored = serde_json::to_string(&f.snapshot).unwrap();
        assert!(!stored.contains("someone"), "{stored}");
        let off = decode_frame(&line, false, false, false).unwrap();
        assert_eq!(off.snapshot.hosts[0].account, None);
        assert!(decode_frame("not json", false, true, false).is_err());
    }

    #[test]
    fn frames_without_opt_in_drop_todos() {
        let snap = Snapshot {
            todos: vec![TodoFile::default()],
            ..Default::default()
        };
        let mut off = snap.clone();
        strip_todos(&mut off, false);
        assert!(off.todos.is_empty());
        let mut on = snap;
        strip_todos(&mut on, true);
        assert_eq!(on.todos.len(), 1);
        // Frames from collectors that predate todos still parse.
        let old = r#"{"v":1,"snapshot":{"taken_at":1,"hosts":[],"agents":[],"messages":[],"tools":[],"tasks":[],"metrics":{"tokens_per_sec":{"samples":[]},"cost_per_hour":{"samples":[]},"tools_per_min":{"samples":[]},"msgs_per_min":{"samples":[]},"errors":{"samples":[]},"ctx_avg":{"samples":[]}},"source":"x"}}"#;
        let f: Frame = serde_json::from_str(old).unwrap();
        assert!(f.snapshot.todos.is_empty());
    }

    #[test]
    fn frames_round_trip() {
        let mut s = Snapshot {
            source: "x".into(),
            ..Default::default()
        };
        s.metrics.tokens_per_sec.push(3.0);
        let line = serde_json::to_string(&Frame {
            v: PROTOCOL,
            snapshot: s,
        })
        .unwrap();
        let back: Frame = serde_json::from_str(&line).unwrap();
        assert_eq!(back.snapshot.source, "x");
        assert_eq!(back.snapshot.metrics.tokens_per_sec.last(), 3.0);
    }

    #[test]
    fn matches_platforms() {
        let here = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => Some("Linux x86_64"),
            ("macos", "aarch64") => Some("Darwin arm64"),
            _ => None,
        };
        if let Some(u) = here {
            assert!(platform_matches(u));
        }
        assert!(!platform_matches("Plan9 mips"));
    }

    #[test]
    fn parses_probe_output() {
        let (bin, os) = parse_probe("BIN=/home/me/.local/bin/argus\nOS=Linux x86_64\n");
        assert_eq!(bin.as_deref(), Some("/home/me/.local/bin/argus"));
        assert_eq!(os, "Linux x86_64");
        let (bin, os) = parse_probe("OS=Linux aarch64\n");
        assert!(bin.is_none());
        assert_eq!(os, "Linux aarch64");
    }

    #[test]
    fn download_script_covers_platforms_and_version() {
        let s = download_script();
        for t in [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
        ] {
            assert!(s.contains(t), "missing {t}");
        }
        assert!(s.contains(&format!("v={}", ["v", env!("CARGO_PKG_VERSION")].concat())));
        assert!(sh_c("echo 'x'").starts_with("sh -c '"));
    }

    #[test]
    fn probe_checks_common_install_paths() {
        let s = probe_script();
        assert!(s.contains("~/.local/bin/argus") && s.contains("~/.cache/argus/argus"));
        assert!(s.contains("command -v argus"));
        assert!(s.contains(&format!("'argus {}'", env!("CARGO_PKG_VERSION"))));
    }
}
