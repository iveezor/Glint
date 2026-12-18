#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/window_mgr/.
//! Glint 1.0 Window Manager domain (`#4`, `#16`, `#17`, `#30`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct WindowMgrDomain;

impl FeatureRuntime for WindowMgrDomain {
    fn domain_name(&self) -> &'static str {
        "window_mgr"
    }

    fn owned_features(&self) -> &'static [FeatureId] {
        &[]
    }

    fn handle_action(&mut self, _action: &SuiteAction) -> ActionOutcome {
        ActionOutcome::Unhandled
    }

    fn health_report(&self) -> Vec<FeatureHealth> {
        Vec::new()
    }
}
