//! Every paired device may act: for tests that are not about taking a device's right away. An
//! engine with no rights set lets no device act.

use std::sync::Arc;

use relay_agents::engine::{DeviceRights, Engine};

/// Lets every paired device act.
pub struct EveryDevice;

impl DeviceRights for EveryDevice {
    fn allowed(&self, _device_id: &str) -> bool {
        true
    }
}

/// `engine`, with every paired device allowed to act.
pub fn allowing(engine: Arc<Engine>) -> Arc<Engine> {
    engine.set_device_rights(Arc::new(EveryDevice));
    engine
}
