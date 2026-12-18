#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/vaults/.
//! Glint 1.0 Productivity Vaults & Files domain (`#2`, `#8`, `#10`, `#19`, `#37`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct VaultsDomain;

impl FeatureRuntime for VaultsDomain {
    fn domain_name(&self) -> &'static str {
        "vaults"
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
