//! Optional diagnostics only. A failed check never changes OSC reporting.
use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use serde::Deserialize;

#[derive(Default)]
pub(super) struct Checks {
    file: Check,
    directory: Check,
}

#[derive(Default)]
pub(super) enum Check {
    #[default]
    New,
    Waiting(PathBuf, Receiver<&'static str>),
    Finished,
}

impl Checks {
    pub fn for_view(&mut self, file: bool) -> &mut Check {
        if file {
            &mut self.file
        } else {
            &mut self.directory
        }
    }
}

impl Check {
    pub fn start(&mut self, path: &Path, file: bool) {
        if !matches!(self, Self::New) {
            return;
        }
        *self = Self::Finished;
        let Some(mut command) = query_command() else {
            return;
        };
        let target = path.to_owned();
        let (tx, rx) = mpsc::channel();
        if thread::Builder::new()
            .name("rex-resume".into())
            .spawn(move || {
                if let Some(message) = query_warning(&mut command, &target, file) {
                    let _ = tx.send(message);
                }
            })
            .is_ok()
        {
            *self = Self::Waiting(path.to_owned(), rx);
        }
    }

    pub fn poll(&mut self, path: &Path) -> Option<&'static str> {
        let Self::Waiting(target, rx) = self else {
            return None;
        };
        let result = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) if target == path => return None,
            Ok(message) if target == path => Some(message),
            _ => None,
        };
        *self = Self::Finished;
        result
    }
}

fn query_command() -> Option<Command> {
    let block = env::var("REX_BLOCK").ok()?;
    let dir = PathBuf::from(env::var_os("REX_BIN_DIR")?);
    if block.is_empty() || !dir.is_absolute() {
        return None;
    }
    let mut query = Command::new(dir.join(if cfg!(windows) { "rex.exe" } else { "rex" }));
    query
        .args([
            "--autostart=false",
            "--timeout",
            "800ms",
            "block",
            "call",
            "-b",
            &block,
            "program_resume_records",
        ])
        .env_remove("OSC7577_TOKEN")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    Some(query)
}

fn query_warning(query: &mut Command, path: &Path, file: bool) -> Option<&'static str> {
    // The terminal consumes PTY output independently of control requests.
    for delay in [150, 350] {
        thread::sleep(Duration::from_millis(delay));
        let output = query.output().ok()?;
        if !output.status.success() {
            return None;
        }
        let records: Records = serde_json::from_slice(&output.stdout).ok()?;
        if let Some(record) = records.ours(path, file) {
            return record.warning();
        }
    }
    None
}

#[derive(Deserialize)]
struct Records {
    records: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    owner: Option<Owner>,
    command: Vec<String>,
    reported_command: Option<Vec<String>>,
    #[serde(default)]
    trusted: bool,
    untrusted_reason: Option<String>,
}

#[derive(Deserialize)]
struct Owner {
    pid: u32,
    name: String,
}

impl Records {
    fn ours(&self, path: &Path, file: bool) -> Option<&Record> {
        self.records.iter().find(|record| {
            let args = record.reported_command.as_ref().unwrap_or(&record.command);
            record.owner.as_ref().is_some_and(|owner| {
                owner.pid == std::process::id() && matches!(owner.name.as_str(), "kat" | "kat.exe")
            }) && args.last().is_some_and(|arg| Path::new(arg) == path)
                && if file {
                    args.len() == 4 && args[1] == "--line"
                } else {
                    args.len() == 2
                }
        })
    }
}

impl Record {
    fn warning(&self) -> Option<&'static str> {
        if self.trusted {
            return None;
        }
        Some(match self.untrusted_reason.as_deref()? {
            "no_rule" => "Rex: run kat --rex-config",
            "dir_not_allowed" => "Rex resume: directory denied",
            "config_incomplete" => "Rex resume: check init.lua",
            "program_differs" | "program_not_found" | "program_in_dir" => {
                "Rex resume: check kat path"
            }
            "flags_differ" | "flag_not_listed" | "flag_value" | "extra_argument" => {
                "Rex resume: check rule arguments"
            }
            _ => "Rex resume: command not trusted",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chosen_does_not_mean_trusted_and_other_processes_are_ignored() {
        let pid = std::process::id();
        let mut record = json!({
            "owner":{"pid":pid,"name":"kat"},
            "chosen":true,
            "command":["kat","--line","42","/src/file"],
            "untrusted_reason":"no_rule"
        });
        let warning = |record: &serde_json::Value| {
            let records: Records = serde_json::from_value(json!({"records":[record]})).unwrap();
            records
                .ours(Path::new("/src/file"), true)
                .and_then(Record::warning)
        };
        assert_eq!(warning(&record), Some("Rex: run kat --rex-config"));
        record["trusted"] = json!(true);
        assert_eq!(warning(&record), None);
        record["trusted"] = json!(false);
        record["owner"]["pid"] = json!(pid + 1);
        assert_eq!(warning(&record), None);
        record["owner"] = json!({"pid":pid,"name":"other"});
        assert_eq!(warning(&record), None);
        record["owner"]["name"] = json!("kat");
        record["reported_command"] = json!(["kat", "--line", "42", "/other"]);
        assert_eq!(warning(&record), None);
        record["reported_command"] = json!(["kat", "/src/file"]);
        assert_eq!(warning(&record), None);
    }

    #[test]
    fn warnings_are_transient_and_specific_to_one_target() {
        let mut checks = Checks::default();
        let (tx, rx) = mpsc::channel();
        let dir = Path::new("/src");
        checks.directory = Check::Waiting(dir.into(), rx);
        assert_eq!(checks.directory.poll(dir), None);
        tx.send("warning").unwrap();
        assert_eq!(checks.directory.poll(dir), Some("warning"));
        assert_eq!(checks.directory.poll(dir), None);
        let (tx, rx) = mpsc::channel();
        checks.file = Check::Waiting("/src/old".into(), rx);
        tx.send("warning").unwrap();
        assert_eq!(checks.file.poll(Path::new("/src/new")), None);
    }
}
