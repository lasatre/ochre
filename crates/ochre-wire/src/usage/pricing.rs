//! Price table shapes the Usage page shows.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostSource {
    ProviderReported,
    ModelPriced,
    #[default]
    Unpriced,
}

/// How fresh the table is (T3's `UsagePricing`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingInfo {
    pub status: PricingStatus,
    pub source: String,
    pub fetched_at: Option<i64>,
    pub known_models: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PricingStatus {
    Fresh,
    Cached,
    #[default]
    Unavailable,
}
