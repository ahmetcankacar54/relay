//! What the providers share to list the conversations an agent keeps on this computer that were
//! started outside Relay, and to read one back for `thread.import`.
//!
//! A folder named in an agent's record is text another program wrote: it is compared with the
//! project's folder only as a canonical path, and a record whose folder cannot be resolved belongs
//! to no project.

use std::path::Path;
use std::time::Duration;

use crate::delegate::{Listed, is_session_id};
use crate::model::MAX_TEXT;
use crate::provider::ExternalSession;

/// The most conversations `external.list` shows of one agent.
pub const EXTERNAL_PER_AGENT: usize = 50;
/// The most messages an imported thread shows: the last ones.
pub const IMPORT_MESSAGES: usize = 200;
/// How long `external.list` waits for an agent before naming it in `failed`.
pub const EXTERNAL_WAIT: Duration = Duration::from_secs(10);
/// A conversation written to this recently looks open in another program.
pub const LIVE_WINDOW_MS: i64 = 2 * 60 * 1000;
/// How many characters of one message the readers keep for an import: one more than an item
/// holds, so that a longer message still reaches the item's cap and is marked cut there.
pub(crate) const IMPORT_MESSAGE_CHARS: usize = MAX_TEXT + 1;

/// Whether the folder an agent's record names is `folder`, both resolved to canonical paths.
/// A relative path, or one that does not exist any more, is no folder.
pub(crate) fn same_folder(recorded: &str, folder: &Path) -> bool {
    let recorded = Path::new(recorded);
    if recorded.as_os_str().is_empty() || !recorded.is_absolute() {
        return false;
    }
    match (
        relay_core::fs_util::real_path(recorded),
        relay_core::fs_util::real_path(folder),
    ) {
        (Ok(recorded), Ok(folder)) => recorded == folder,
        _ => false,
    }
}

/// Whether a conversation last written at `updated_at` (Unix ms) looks open now.
pub(crate) fn looks_live(updated_at: i64, now: i64) -> bool {
    updated_at > 0 && now.saturating_sub(updated_at) <= LIVE_WINDOW_MS
}

/// An RFC 3339 time as the listings write it, in Unix ms; 0 when it is not one.
pub(crate) fn listed_ms(time: &str) -> i64 {
    crate::agy_acp::written_time(time)
        .map(|seconds| seconds.saturating_mul(1000))
        .unwrap_or(0)
}

/// The conversations of a listing that belong to `folder`, as the engine shows them. An id the
/// CLI could not be given back on its command line is left out.
pub(crate) fn of_folder(listed: Vec<Listed>, folder: &Path, now: i64) -> Vec<ExternalSession> {
    listed
        .into_iter()
        .filter(|row| is_session_id(&row.id) && same_folder(&row.folder, folder))
        .map(|row| {
            let updated_at = listed_ms(&row.updated_at);
            ExternalSession {
                native_id: row.id,
                title: row.title,
                updated_at,
                // The listings name no start; a reader that knows it fills it in.
                created_at: 0,
                account_id: None,
                account_name: None,
                live: looks_live(updated_at, now),
            }
        })
        .collect()
}

/// Newest first, at most `limit`.
pub(crate) fn newest_first(sessions: &mut Vec<ExternalSession>, limit: usize) {
    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
    sessions.truncate(limit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_compare_as_canonical_paths_and_a_missing_one_matches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("work");
        std::fs::create_dir_all(real.join("sub")).unwrap();
        let roundabout = format!("{}/sub/..", real.display());
        assert!(same_folder(&roundabout, &real));
        assert!(same_folder(&real.to_string_lossy(), &real));
        assert!(!same_folder(&real.join("sub").to_string_lossy(), &real));
        assert!(!same_folder("work", &real));
        assert!(!same_folder("", &real));
        assert!(!same_folder(
            &dir.path().join("gone").to_string_lossy(),
            &real
        ));
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(same_folder(&link.to_string_lossy(), &real));
        }
    }

    #[test]
    fn live_is_a_write_in_the_last_two_minutes() {
        let now = 10_000_000;
        assert!(looks_live(now - 1_000, now));
        assert!(looks_live(now - LIVE_WINDOW_MS, now));
        assert!(!looks_live(now - LIVE_WINDOW_MS - 1, now));
        assert!(!looks_live(0, now));
        assert_eq!(listed_ms("2026-12-09T10:00:00Z"), 1_796_810_400_000);
        assert_eq!(listed_ms(""), 0);
    }
}
