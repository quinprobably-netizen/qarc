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
        let text = text
            .replace("/usr/local/bin/qarc", &format!("{root}/bin/qarc"))
            .replace("/usr/lib/modules/", &format!("{root}/modules/"))
            .replace("/sys/", &format!("{root}/sys/"));
        self.put(script, &text);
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

#[test]
fn the_rollback_finishes_once_the_patched_kernel_is_gone() {
    let s = Sandbox::new("rollback");
    for cmd in ["rm", "limine-mkinitcpio"] {
        s.stub(&format!("bin/{cmd}"), &format!(r#"echo {cmd} >> "$ROOT/log""#));
    }
    s.stub("bin/depmod", r#"echo depmod >> "$ROOT/log"; [ -d "$ROOT/modules/$1" ]"#);
    let out = s.run("xe/rollback.sh", "");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(s.read("log"), "rm\nlimine-mkinitcpio\n");

    let text = s.read("xe/rollback.sh");
    let kernel = text.lines().find_map(|l| l.strip_prefix("K=")).unwrap();
    s.put(&format!("modules/{kernel}/modules.order"), "");
    let out = s.run("xe/rollback.sh", "");
    assert!(out.status.success(), "{out:?}");
    assert!(s.read("log").ends_with("rm\ndepmod\nlimine-mkinitcpio\n"));
}

/// A sandbox with a fake qarc, whose PL2 lives in a file and takes the same
/// 100..=190 W, and a fake xe hwmon directory.
fn ladder(name: &str, stock_w: u32) -> Sandbox {
    let s = Sandbox::new(name);
    s.stub("bin/id", "echo 0");
    s.stub("bin/sudo", "");
    s.stub("bin/sleep", "");
    s.stub(
        "target/release/qarc",
        r#"case "$1 $2" in
  "power ") echo "card     $ROOT/sys/bus/pci/drivers/xe/0000:03:00.0  8086:56a2"
            echo "PL1      150.0 W"; echo "PL2      $(cat "$ROOT/pl2").0 W" ;;
  "power "*) echo "t W MHz C limited-by"; for i in {1..8}; do echo "$i 150.0 2100 60 pl2"; done ;;
  pl2*) echo "$2" >> "$ROOT/log"
        [ "$2" -ge 100 ] && [ "$2" -le 190 ] && [ ! -e "$ROOT/stuck" ] || exit 1
        echo "$2" > "$ROOT/pl2" ;;
esac"#,
    );
    s.put("pl2", &stock_w.to_string());
    for (file, v) in [("power2_max", stock_w * 1_000_000), ("temp2_input", 60_000), ("temp3_input", 70_000), ("fan1_input", 1500)] {
        s.put(&format!("{HWMON}/{file}"), &v.to_string());
    }
    s
}

const HWMON: &str = "sys/bus/pci/drivers/xe/0000:03:00.0/hwmon/hwmon3";

fn climb(s: &Sandbox) -> (String, Vec<String>) {
    let out = s.run("scripts/pl2-ladder.sh", ":/usr/bin:/bin");
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (text, s.read("log").lines().map(String::from).collect())
}

#[test]
fn the_ladder_climbs_and_puts_both_limits_back() {
    let s = ladder("climb", 150);
    let (text, writes) = climb(&s);
    assert_eq!(writes, ["165", "175", "190", "150"], "{text}");
    assert_eq!(s.read(&format!("{HWMON}/power2_max")).trim(), "150000000");
    assert!(text.contains("== restored: PL2 150 W, PL1 150 W"), "{text}");
}

#[test]
fn the_ladder_refuses_a_card_whose_stock_pl2_it_could_not_write_back() {
    let s = ladder("lowstock", 75);
    let (text, writes) = climb(&s);
    assert!(writes.is_empty(), "wrote {writes:?} and left PL2 at {} W\n{text}", s.read("pl2").trim());
}

#[test]
fn the_ladder_stops_when_a_temperature_is_hot_or_cannot_be_read() {
    for temp in ["90000", ""] {
        let s = ladder("temps", 150);
        s.put(&format!("{HWMON}/temp3_input"), temp);
        let (text, writes) = climb(&s);
        assert_eq!(writes, ["165", "150"], "temp3 {temp:?}\n{text}");
    }
}

#[test]
fn the_ladder_says_so_when_it_cannot_restore() {
    let s = ladder("stuck", 150);
    s.put("stuck", "");
    let (text, _) = climb(&s);
    assert!(!text.contains("== restored") && text.contains("NOT RESTORED"), "{text}");
}

#[test]
fn the_ladder_moves_pl1_on_the_card_qarc_writes() {
    let s = ladder("other", 150);
    let other = "sys/bus/pci/drivers/xe/0000:0a:00.0/hwmon/hwmon5";
    s.put(&format!("{other}/power2_max"), "120000000");
    // qarc's card has no xe hwmon here; the other card's must stay alone.
    fs::remove_file(s.0.join(HWMON).join("power2_max")).unwrap();
    let (text, writes) = climb(&s);
    assert!(writes.is_empty(), "drove PL2 on one card and PL1 on another: {writes:?}\n{text}");
}
