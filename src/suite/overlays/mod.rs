#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/overlays/.
//! Glint 1.0 Overlays domain (`#15`, `#21`, `#42`, `#44`, `#49`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct OverlaysDomain;

impl FeatureRuntime for OverlaysDomain {
    fn domain_name(&self) -> &'static str {
        "overlays"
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
