#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/capture/.
//! Glint 1.0 Capture, Color & QR domain (`#5`, `#26`, `#41`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct CaptureDomain;

impl FeatureRuntime for CaptureDomain {
    fn domain_name(&self) -> &'static str {
        "capture"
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
