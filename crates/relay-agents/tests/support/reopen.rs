//! The store of an engine that was dropped without a shutdown, as a crash leaves it.

use std::path::Path;
use std::time::{Duration, Instant};

use relay_agents::store::{Store, StoreError};
use relay_core::process_lock::LockBy;

/// Opens the store at `dir` once the dropped engine let go of it: a thread of that engine that was
/// at work just then holds it, and so the store's lock, a moment longer.
pub fn store(dir: &Path) -> Store {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match Store::open(dir, LockBy::Cli) {
            Err(StoreError::Busy(_)) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            opened => return opened.unwrap(),
        }
    }
}
