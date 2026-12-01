use super::persist;
use super::record::record_operation;
use super::{DiagnosticSettings, is_debug_enabled};

pub(crate) fn settings() -> DiagnosticSettings {
    DiagnosticSettings {
        debug_enabled: is_debug_enabled(),
    }
}

pub(crate) fn set_debug_enabled(enabled: bool) -> Result<(), String> {
    let state = persist::state();
    {
        let _guard = zenith_relay_core::poison::mutex(&state.write_lock);
        persist::write_debug_marker(&persist::root_path(), enabled)?;
        super::collection::set_debug_enabled(enabled);
    }
    if enabled {
        record_operation("diagnostics", "debug_enabled", &[]);
    }
    Ok(())
}
