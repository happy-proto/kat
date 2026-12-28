//! OSC 7577. Only the terminal keeps the resume command.
mod rex;
use anyhow::Context;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    env,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DEBOUNCE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Pending {
    path: PathBuf,
    line: Option<usize>,
    sent: Option<usize>,
    changed: Option<Instant>,
}

impl Pending {
    fn due(&mut self, path: &Path, line: Option<usize>, now: Instant) -> bool {
        if self.path != path || self.line.is_some() != line.is_some() {
            self.path = path.to_owned();
            self.line = line;
        } else {
            if self.line != line {
                self.line = line;
                self.changed = Some(now);
            }
            if self.sent == line
                || !self
                    .changed
                    .is_some_and(|t| now.duration_since(t) >= DEBOUNCE)
            {
                return false;
            }
        }
        self.sent = line;
        self.changed = None;
        true
    }
}

pub(crate) struct Session {
    token: String,
    executable: String,
    pending: Pending,
    checks: rex::Checks,
    #[cfg(unix)]
    continued: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(unix)]
    registration: signal_hook::SigId,
}

impl Session {
    pub fn new(options: &crate::CliOptions) -> Option<Self> {
        if options.no_resume || options.debug_timing || options.stdin {
            return None;
        }
        let token = env::var("OSC7577_TOKEN").ok()?;
        if !(22..=64).contains(&token.len())
            || !token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return None;
        }
        let executable = env::current_exe().ok()?.to_str()?.to_owned();
        #[cfg(unix)]
        let continued = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        Some(Self {
            token,
            executable,
            pending: Pending::default(),
            checks: rex::Checks::default(),
            #[cfg(unix)]
            registration: signal_hook::flag::register(
                signal_hook::consts::SIGCONT,
                continued.clone(),
            )
            .ok()?,
            #[cfg(unix)]
            continued,
        })
    }

    pub fn update(&mut self, path: &Path, line: Option<usize>) -> Option<&'static str> {
        #[cfg(unix)]
        if self
            .continued
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            self.pending = Pending::default();
        }
        let file = line.is_some();
        if self.pending.due(path, line, Instant::now())
            && self.send(
                path.to_str()
                    .map(|path| command(&self.executable, path, line)),
            )
        {
            self.checks.for_view(file).start(path, file);
        }
        self.checks.for_view(file).poll(path)
    }

    fn send(&self, argv: Option<String>) -> bool {
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return false;
        };
        let prefix = format!("pid={}:time={}", std::process::id(), now.as_secs());
        // Clear stale commands when the next report exceeds the portable limit.
        let report = argv
            .map(|args| encode(&format!("{prefix}:argv={args}"), &self.token))
            .filter(|r| r.len() <= 2048);
        let registering = report.is_some();
        let report = report.unwrap_or_else(|| encode(&format!("{prefix}:clear=1"), &self.token));
        let mut out = io::stdout().lock();
        out.write_all(report.as_bytes())
            .and_then(|_| out.flush())
            .is_ok()
            && registering
    }
}

#[cfg(unix)]
impl Drop for Session {
    fn drop(&mut self) {
        signal_hook::low_level::unregister(self.registration);
    }
}

// Only explicit user exits clear a record. HUP and terminal errors must preserve it.
pub(crate) fn finish(session: Option<Session>) {
    if let Some(session) = session {
        session.send(None);
    }
}

fn command(exe: &str, path: &str, line: Option<usize>) -> String {
    let mut args = vec![STANDARD.encode(exe)];
    if let Some(line) = line {
        args.extend([STANDARD.encode("--line"), STANDARD.encode(line.to_string())]);
    }
    args.push(STANDARD.encode(path));
    args.join(",")
}
fn encode(body: &str, token: &str) -> String {
    let mac = Sha256::new()
        .chain_update(body)
        .chain_update(b":")
        .chain_update(token)
        .finalize();
    format!("\x1b]7577;{body}:mac={mac:x}\x1b\\")
}

#[test]
fn clear_matches_protocol_example() {
    assert_eq!(
        encode(
            "pid=74877:time=1795543200:clear=1",
            "dummy-token-replace-me"
        ),
        "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
    );
}

#[test]
fn debounce_tracks_last_change_and_skips_return_to_sent_line() {
    let mut pending = Pending::default();
    let path = Path::new("/tmp/file");
    let start = Instant::now();
    let mut due = |line, seconds| pending.due(path, line, start + Duration::from_secs(seconds));
    assert!(due(Some(1), 0));
    assert!(!due(Some(2), 1));
    assert!(!due(Some(3), 3));
    assert!(!due(Some(3), 5));
    assert!(due(Some(3), 6));
    assert!(!due(Some(4), 7));
    assert!(!due(Some(3), 8));
    assert!(!due(Some(3), 11));
    assert!(due(None, 12));
    assert!(pending.due(Path::new("/other"), None, start + Duration::from_secs(13)));
}

#[test]
fn arguments_preserve_spaces_and_unicode() {
    let args = command("/opt/kat", "/a b/文.rs", Some(42));
    let decoded = args
        .split(',')
        .map(|s| String::from_utf8(STANDARD.decode(s).unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(decoded, ["/opt/kat", "--line", "42", "/a b/文.rs"]);
}

pub(crate) fn rex_config(path: &Path) -> anyhow::Result<String> {
    let exe = path.to_str().context("kat path must be UTF-8")?;
    anyhow::ensure!(
        !exe.chars().any(char::is_control),
        "invalid control character in kat path"
    );
    let mut lua = format!(
        "-- Allow kat to resume files and directories on all local paths.\ndo\n  local kat = {}\n",
        serde_json::to_string(exe)?
    );
    let roots = if cfg!(windows) {
        ('A'..='Z').map(|drive| format!("{drive}:/")).collect()
    } else {
        vec!["/".to_owned()]
    };
    for root in roots {
        let suffix = if cfg!(windows) {
            format!("_{}", &root[..1])
        } else {
            String::new()
        };
        lua.push_str(&format!(r#"  rex.set("resume.trust.kat_file{suffix}", {{ command = {{ kat, "--line", rex.match.id, rex.match.under("{root}") }} }})
  rex.set("resume.trust.kat_dir{suffix}", {{ command = {{ kat, rex.match.under("{root}") }} }})
  rex.set("resume.trust.kat_root{suffix}", {{ command = {{ kat, "{root}" }} }})
"#));
    }
    lua.push_str("end\n");
    Ok(lua)
}

#[test]
fn rex_rules_quote_paths_and_reject_controls() {
    let lua = rex_config(Path::new("/a b/kat\"x")).unwrap();
    assert!(lua.contains(r#""/a b/kat\"x""#));
    assert!(lua.contains(r#""--line", rex.match.id"#));
    assert!(rex_config(Path::new("/a\nb")).is_err());
}
