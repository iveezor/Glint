#![allow(dead_code)] // Wave 1–3 domain scaffold; worker owns src/suite/widgets_v2/.
//! Glint 1.0 Widget Engine 2.0, Marketplace & Wallpaper domain (`#7`, `#24`, `#40`).

use crate::suite::{ActionOutcome, FeatureHealth, FeatureId, FeatureRuntime, SuiteAction};

#[derive(Default)]
pub struct WidgetsV2Domain;

impl FeatureRuntime for WidgetsV2Domain {
    fn domain_name(&self) -> &'static str {
        "widgets_v2"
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
