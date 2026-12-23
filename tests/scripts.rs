//! The shell scripts, run on copies in a temp dir where every command that
//! could change the system is a stub that only logs. Paths under /sys and the
//! installed binary are rewritten to point into the temp dir.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard};

/// One sandbox at a time: a fork in another test could hold a stub open for
/// writing just when bash runs it ("text file busy").
static ONE: Mutex<()> = Mutex::new(());

struct Sandbox(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Sandbox {
    fn new(name: &str) -> Self {
        let guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("qarc-{name}-{}", std::process::id()));
        fs::create_dir_all(root.join("bin")).unwrap();
        Sandbox(root, guard)
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A bash stub that sees the sandbox as $ROOT.
    fn stub(&self, path: &str, body: &str) {
        self.put(path, &format!("#!/bin/bash\n{body}\n"));
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap_or_default()
    }

    fn run(&self, script: &str, path: &str) -> Output {
        let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(script)).unwrap();
        let root = self.0.display();
        self.put(script, &text.replace("/usr/local/bin/qarc", &format!("{root}/bin/qarc")).replace("/sys/", &format!("{root}/sys/")));
        Command::new("/bin/bash")
            .arg(self.0.join(script))
            .env_clear()
            .envs([("PATH", format!("{root}/bin{path}")), ("ROOT", root.to_string()), ("SUDO_USER", "nobody".into())])
            .output()
            .unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `install.sh` with nothing but stubs on PATH; returns what it asked for.
fn install(name: &str, sudo: &str) -> (Output, Vec<String>) {
    let s = Sandbox::new(name);
    s.stub("bin/dirname", r#"echo "${1%/*}""#);
    s.stub("bin/sudo", &format!("echo \"$*\" >> \"$ROOT/log\"\n{sudo}"));
    for cmd in ["cargo", "sleep", "qarc"] {
        s.stub(&format!("bin/{cmd}"), "");
    }
    let out = s.run("install.sh", "");
    (out, s.read("log").lines().map(String::from).collect())
}

#[test]
fn an_upgrade_restarts_the_running_daemon() {
    let (out, log) = install("upgrade", "");
    assert!(out.status.success(), "{out:?}");
    let at = |what: &str| log.iter().position(|l| l == what).unwrap_or_else(|| panic!("no {what:?} in {log:#?}"));
    assert!(at("systemctl daemon-reload") < at("systemctl restart qarc-fan.service"));
    assert!(at("systemctl disable --now arc-fan.service") < at("systemctl restart qarc-fan.service"));
    at("systemctl enable qarc-fan.service");
}

#[test]
fn a_failed_card_check_leaves_the_system_as_it_was() {
    let (out, log) = install("nocard", r#"[[ "$*" != *"fan check"* ]]"#);
    assert!(!out.status.success());
    assert_eq!(log.len(), 1, "changed the system before the check: {log:#?}");
}
