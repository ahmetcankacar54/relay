//! The panic hook in a process of its own: the test binary runs itself with only the ignored
//! `child` test, which installs the hook and panics on a spawned thread as `RELAY_PANIC_CHILD`
//! says. An uncontained panic ends the child by abort; a contained one lets it go on.

use std::process::{Command, Output};

use relay_core::panic_containment::{Contained, contain, install_abort_on_uncontained_panic};

const MODE: &str = "RELAY_PANIC_CHILD";
const SURVIVED: &str = "child survived the panic";

#[test]
#[ignore = "runs only as the child process of the tests below"]
fn child() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    install_abort_on_uncontained_panic();
    let worker = std::thread::spawn(move || match mode.as_str() {
        "uncontained" => panic!("an uncontained panic"),
        "contained" => {
            let caught = contain(|| panic!("a contained panic"));
            assert!(caught.is_err());
        }
        "guarded" => {
            // Contained by a guard that a `Drop` leaves while the thread unwinds.
            let _scope = Contained::enter();
            panic!("a panic inside a guarded scope");
        }
        other => unreachable!("unknown mode {other}"),
    });
    let _ = worker.join();
    println!("{SURVIVED}");
}

fn run_child(mode: &str) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(MODE, mode)
        .output()
        .unwrap()
}

fn survived(output: &Output) -> bool {
    String::from_utf8_lossy(&output.stdout).contains(SURVIVED)
}

#[test]
fn an_uncontained_panic_on_a_spawned_thread_aborts_the_process() {
    let output = run_child("uncontained");
    assert!(!output.status.success(), "{output:?}");
    assert!(!survived(&output), "{output:?}");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{output:?}");
    }
    // The hook that was there before still ran first.
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("an uncontained panic"),
        "{output:?}"
    );
}

#[test]
fn a_contained_panic_on_a_spawned_thread_does_not_end_the_process() {
    let output = run_child("contained");
    assert!(output.status.success(), "{output:?}");
    assert!(survived(&output), "{output:?}");
}

#[test]
fn a_panic_in_a_guarded_scope_unwinds_only_its_thread() {
    let output = run_child("guarded");
    assert!(output.status.success(), "{output:?}");
    assert!(survived(&output), "{output:?}");
}
