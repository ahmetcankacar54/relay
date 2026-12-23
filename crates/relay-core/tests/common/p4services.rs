//! Helpers for the P4Services ports: polling waits and shell-script CLI stand-ins.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// Polls `check` every 20 ms for up to 10 s; panics when it never holds.
pub fn until(mut check: impl FnMut() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("Timed out");
}

/// Writes an executable `/bin/sh` script named `name` in `dir`.
///
/// On Unix a process of its own writes it. Open for writing in this one, the file would be so in a
/// process that another test starts at that moment too, until that one runs its own program, and
/// Linux runs no file that is open for writing ("text file busy").
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let file = dir.join(name);
    let text = format!("#!/bin/sh\n{body}\n");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut writer = Command::new("/bin/sh")
            .args(["-c", r#"cat > "$1" && chmod 700 "$1""#, "sh"])
            .arg(&file)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = writer.stdin.take().unwrap();
        input.write_all(text.as_bytes()).unwrap();
        drop(input);
        assert!(writer.wait().unwrap().success());
    }
    #[cfg(not(unix))]
    std::fs::write(&file, text).unwrap();
    file
}

pub fn sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}
