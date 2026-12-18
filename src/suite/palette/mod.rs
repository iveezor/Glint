#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/palette/.
//! Glint 1.0 Command Palette & Automation domain (`#1`, `#35`, `#36`, `#38`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct PaletteDomain;

impl FeatureRuntime for PaletteDomain {
    fn domain_name(&self) -> &'static str {
        "palette"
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
