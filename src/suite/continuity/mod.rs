#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/continuity/.
//! Glint 1.0 Continuity, Sync & Smart Home domain (`#12`, `#29`, `#46`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct ContinuityDomain;

impl FeatureRuntime for ContinuityDomain {
    fn domain_name(&self) -> &'static str {
        "continuity"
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
