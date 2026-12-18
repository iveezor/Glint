#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/hardware/.
//! Glint 1.0 Hardware & System Studio domain (`#3`, `#9`, `#28`, `#32`, `#34`, `#39`, `#43`, `#45`, `#48`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct HardwareDomain;

impl FeatureRuntime for HardwareDomain {
    fn domain_name(&self) -> &'static str {
        "hardware"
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
