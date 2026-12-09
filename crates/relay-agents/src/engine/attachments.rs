//! Images in a message: adding one (checked by its own bytes, within the thread's agent's limit
//! and the budgets of unsent images), reading and removing one, and sweeping the unsent ones that
//! were left behind.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use crate::images::{self, MAX_IMAGE_BYTES};
use crate::model::{Attachment, Caller, new_id};
use crate::store::{AttachmentBudgets, Budget, Leftover, NewAttachment, Store, StoreError};

use super::threads::load_visible_thread;
use super::{Engine, EngineError, map_store_err};

/// The most images one message carries.
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 5;
/// The most unsent images one thread holds.
pub const MAX_UNSENT_PER_THREAD: usize = 40;
/// The most bytes of unsent images in the whole store.
pub const MAX_UNSENT_BYTES: u64 = 200 * 1024 * 1024;
/// The most bytes of unsent images one paired device has added.
pub const MAX_UNSENT_BYTES_PER_DEVICE: u64 = 50 * 1024 * 1024;
/// How old an unsent image grows before it is swept.
pub const UNSENT_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// How often the engine sweeps old unsent images while it runs.
pub const ATTACHMENT_SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);

const BUDGETS: AttachmentBudgets = AttachmentBudgets {
    per_thread: MAX_UNSENT_PER_THREAD as i64,
    total_bytes: MAX_UNSENT_BYTES as i64,
    per_device_bytes: MAX_UNSENT_BYTES_PER_DEVICE as i64,
};

const OWNED_TEXT: &str = "This image belongs to a sent message, so it cannot be removed.";
const CHANGED_ON_DISK_TEXT: &str =
    "This image's file was changed after it was added, so it is not read.";

fn budget_text(budget: Budget) -> String {
    match budget {
        Budget::Thread => format!(
            "This thread already holds {MAX_UNSENT_PER_THREAD} images that are not sent. Send or remove some first."
        ),
        Budget::Store => format!(
            "Relay already holds {} MB of images that are not sent. Send or remove some first.",
            MAX_UNSENT_BYTES / (1024 * 1024)
        ),
        Budget::Device => format!(
            "This device already added {} MB of images that are not sent. Send or remove some first.",
            MAX_UNSENT_BYTES_PER_DEVICE / (1024 * 1024)
        ),
    }
}

/// Removes files whose rows are gone; one already gone is fine. Called outside the engine's lock.
pub(super) fn remove_files(paths: &[PathBuf]) {
    for path in paths {
        // A file that cannot be removed now is an orphan the sweep at start removes.
        let _ = fs::remove_file(path);
    }
}

/// Says which folders of images a removal left behind ([`Leftover`]): the removal stands, and the
/// sweep at the next start removes what they hold. Called outside the engine's lock.
pub(super) fn report_leftovers(leftovers: &[Leftover]) {
    for leftover in leftovers {
        eprintln!(
            "Relay removed a session but not its folder of images {}: {}. The sweep at the next start removes what it holds.",
            leftover.path.display(),
            leftover.error
        );
    }
}

/// Sweeps a store as the engine starts, before it serves anyone: unsent images older than
/// [`UNSENT_MAX_AGE`], then rows without a file and files without a row. Best effort: a store that
/// cannot be swept still opens.
pub(super) fn sweep_at_start(store: &Store) {
    if let Ok(paths) = store.sweep_unsent(unsent_cutoff(store)) {
        remove_files(&paths);
    }
    let _ = store.sweep_orphans();
}

/// The store time before which an unsent image is old.
pub(super) fn unsent_cutoff(store: &Store) -> i64 {
    let age = i64::try_from(UNSENT_MAX_AGE.as_millis()).unwrap_or(i64::MAX);
    store.now().saturating_sub(age)
}

/// An image a message carries is its thread's; one not sent yet is only its adder's. A device
/// reads, removes or sends another caller's unsent image as one that does not exist.
pub(super) fn device_may_touch(
    store: &Store,
    caller: &Caller,
    id: &str,
) -> Result<(), EngineError> {
    let Caller::Device { id: device_id } = caller else {
        return Ok(());
    };
    let (added_by, carried) = store
        .attachment_owner(id)
        .map_err(map_store_err)?
        .ok_or(EngineError::NotFound)?;
    if carried || added_by.as_deref() == Some(device_id.as_str()) {
        Ok(())
    } else {
        Err(EngineError::NotFound)
    }
}

impl Engine {
    /// The largest image `caller` may add to `thread_id`: its agent's own limit, never above
    /// [`MAX_IMAGE_BYTES`]. Refused like the add itself: `NotFound` for a thread the caller may not
    /// see, `Invalid` when its agent takes no images.
    pub fn attachment_limit_for(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<u64, EngineError> {
        let core = self.lock_core();
        let thread = load_visible_thread(&core, caller, thread_id)?;
        let caps = core
            .providers
            .get(&thread.agent)
            .ok_or(EngineError::NoProvider)?
            .capabilities();
        if !caps.images || caps.image_max_bytes == 0 {
            return Err(EngineError::Invalid(images::no_images_text(thread.agent)));
        }
        Ok(caps.image_max_bytes.min(MAX_IMAGE_BYTES))
    }

    /// The sentence for an image of `len` bytes over `limit` (from
    /// [`Engine::attachment_limit_for`]) for `thread_id`'s agent.
    pub fn attachment_size_text(&self, thread_id: &str, len: u64, limit: u64) -> String {
        if len > MAX_IMAGE_BYTES || limit >= MAX_IMAGE_BYTES {
            return images::ImageRefusal::Size.text();
        }
        let agent = {
            let core = self.lock_core();
            core.store()
                .ok()
                .and_then(|store| store.thread(thread_id).ok().flatten())
                .map(|thread| thread.agent)
        };
        match agent {
            Some(agent) => images::agent_size_text(agent, limit),
            None => images::ImageRefusal::Size.text(),
        }
    }

    /// Adds an image to a thread from the desktop, unsent until a message carries it.
    pub fn add_attachment(
        &self,
        thread_id: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<Attachment, EngineError> {
        self.add_attachment_for(&Caller::Desktop, thread_id, name, bytes)
    }

    /// Adds an image to a thread `caller` may see, unsent until a message carries it. The type is
    /// decided by the first bytes, the size read from the file's own header; `name` is only a
    /// label. The file is written outside the engine's lock and named by the attachment's id.
    pub fn add_attachment_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<Attachment, EngineError> {
        let len = bytes.len() as u64;
        let limit = self.attachment_limit_for(caller, thread_id)?;
        if len > limit {
            return Err(EngineError::Invalid(
                self.attachment_size_text(thread_id, len, limit),
            ));
        }
        let info = images::check(bytes).map_err(|refusal| EngineError::Invalid(refusal.text()))?;
        let label = images::label(name, info.kind);
        let id = new_id();
        let path = {
            let core = self.lock_core();
            core.store()?.attachment_file(thread_id, &id)
        };

        Store::write_attachment_file(&path, bytes).map_err(map_store_err)?;

        let device = match caller {
            Caller::Desktop => None,
            Caller::Device { id } => Some(id.as_str()),
        };
        let saved = {
            let core = self.lock_core();
            // The thread may have gone, or been closed to the caller, while the file was written.
            load_visible_thread(&core, caller, thread_id).and_then(|_| {
                core.store()?
                    .insert_attachment(
                        &NewAttachment {
                            id: &id,
                            thread_id,
                            name: &label,
                            mime: info.kind.mime(),
                            bytes: i64::try_from(len).unwrap_or(i64::MAX),
                            device,
                        },
                        &BUDGETS,
                    )
                    .map_err(|err| match err {
                        StoreError::OverBudget(budget) => EngineError::Invalid(budget_text(budget)),
                        other => map_store_err(other),
                    })
            })
        };
        if saved.is_err() {
            remove_files(std::slice::from_ref(&path));
            // A thread folder made for nothing is left to the sweep at start.
        }
        saved
    }

    /// An image and its bytes, for a caller that may see its thread; `NotFound` otherwise. The file
    /// is read outside the engine's lock.
    pub fn attachment_for(
        &self,
        caller: &Caller,
        id: &str,
    ) -> Result<(Attachment, Vec<u8>), EngineError> {
        let (attachment, path) = {
            let core = self.lock_core();
            let store = core.store()?;
            let attachment = store
                .attachment(id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;
            load_visible_thread(&core, caller, &attachment.thread_id)?;
            device_may_touch(store, caller, id)?;
            let path = core
                .store()?
                .attachment_file(&attachment.thread_id, &attachment.id);
            (attachment, path)
        };
        // Read at most the image limit: a file replaced on disk since it was added (larger, or
        // of another size than was stored) is refused, never loaded whole.
        let read = images::read_stored(&path, MAX_IMAGE_BYTES);
        // A device asks again before any answer goes out: one that lost its right, or the thread,
        // meanwhile gets what it would have got before the read.
        self.fence_thread_answer(caller, &attachment.thread_id)?;
        match read {
            Ok(bytes) if i64::try_from(bytes.len()).ok() == Some(attachment.bytes) => {
                Ok((attachment, bytes))
            }
            Ok(_) => Err(EngineError::Invalid(CHANGED_ON_DISK_TEXT.to_owned())),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Err(EngineError::NotFound),
            Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                Err(EngineError::Invalid(CHANGED_ON_DISK_TEXT.to_owned()))
            }
            Err(err) => Err(EngineError::Io(err)),
        }
    }

    /// Removes an image no message carries, row and file, for a caller that may see its thread.
    pub fn remove_attachment_for(&self, caller: &Caller, id: &str) -> Result<(), EngineError> {
        let path = {
            let core = self.lock_core();
            let store = core.store()?;
            let attachment = store
                .attachment(id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;
            load_visible_thread(&core, caller, &attachment.thread_id)?;
            device_may_touch(store, caller, id)?;
            core.store()?
                .remove_attachment(id)
                .map_err(|err| match err {
                    StoreError::Owned => EngineError::Invalid(OWNED_TEXT.to_owned()),
                    other => map_store_err(other),
                })?
        };
        remove_files(std::slice::from_ref(&path));
        Ok(())
    }

    /// Overrides how often old unsent images are swept while the engine runs (defaults to
    /// [`ATTACHMENT_SWEEP_EVERY`]); the next sweep is that long from now. Intended for tests.
    pub fn set_attachment_sweep_every(&self, every: Duration) {
        {
            let mut core = self.lock_core();
            core.sweep_every = every;
            core.next_sweep = std::time::Instant::now() + every;
        }
        self.wake_timer();
    }
}
