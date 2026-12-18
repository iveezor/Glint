#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/productivity/.
//! Glint 1.0 Productivity & Deep Work domain (`#22`, `#23`, `#25`, `#27`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct ProductivityDomain;

impl FeatureRuntime for ProductivityDomain {
    fn domain_name(&self) -> &'static str {
        "productivity"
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
