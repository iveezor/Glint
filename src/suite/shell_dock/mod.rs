#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/shell_dock/.
//! Glint 1.0 Shell & Dock domain (`#6`, `#13`, `#14`, `#18`, `#31`, `#33`, `#47`, `#50`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct ShellDockDomain;

impl FeatureRuntime for ShellDockDomain {
    fn domain_name(&self) -> &'static str {
        "shell_dock"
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
