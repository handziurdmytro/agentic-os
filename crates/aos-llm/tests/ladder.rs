#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Checks every rung of `aos_router::LADDER` against the aos-llm validity rules, so an edit to
//! the ladder that the API would reject fails here instead of as a billed 400. Nothing is sent.

use std::sync::Arc;

use aos_core::{MicroUsd, ModelChoice, Rung};
use aos_llm::{
    AdvisorTool, AnthropicProvider, ApiKey, ClientConfig, GenerationConfig, Model, ThinkingMode,
};
use aos_model::{ModelProvider, SpendLedger, SpendLimit};
use aos_router::LADDER;

/// Every model rung of the ladder, in ladder order.
fn model_rungs() -> Vec<ModelChoice> {
    LADDER
        .iter()
        .filter_map(|rung| match rung {
            Rung::Model(choice) => Some(*choice),
            Rung::NoLlm => None,
        })
        .collect()
}

#[test]
fn every_ladder_advisor_pair_is_valid() {
    let with_advisor: Vec<ModelChoice> = model_rungs()
        .into_iter()
        .filter(|c| c.advisor.is_some())
        .collect();
    assert!(
        !with_advisor.is_empty(),
        "the ladder has no advisor rung, so this test would pass vacuously"
    );
    for choice in with_advisor {
        let advisor = choice.advisor.expect("filtered to Some");
        AdvisorTool::new(&Model::from(choice.tier), Model::from(advisor)).unwrap_or_else(|e| {
            panic!(
                "advisor pair {:?} -> {:?} rejected: {e}",
                choice.tier, advisor
            )
        });
    }
}

#[test]
fn every_ladder_rung_effort_is_accepted() {
    for choice in model_rungs() {
        GenerationConfig::new(
            &Model::from(choice.tier),
            choice.effort,
            ThinkingMode::Default,
        )
        .unwrap_or_else(|e| {
            panic!(
                "effort {:?} on {:?} rejected: {e}",
                choice.effort, choice.tier
            )
        });
    }
}

#[test]
fn every_ladder_model_is_served() {
    let config = ClientConfig {
        base_url: "http://127.0.0.1:1".to_owned(),
        ..ClientConfig::default()
    };
    let key = ApiKey::from_lookup(|_| Some("sk-test".to_owned())).expect("test key is set");
    let ledger = Arc::new(SpendLedger::new(SpendLimit {
        cap: MicroUsd(1_000_000_000),
        max_requests_per_minute: 1_000,
    }));
    let provider = AnthropicProvider::new(config, key, ledger).expect("provider builds offline");

    let mut models: Vec<Model> = Vec::new();
    for choice in model_rungs() {
        models.push(Model::from(choice.tier));
        if let Some(advisor) = choice.advisor {
            models.push(Model::from(advisor));
        }
    }
    for model in models {
        assert!(
            provider.capabilities(model.as_str()).is_some(),
            "model {} is not served by AnthropicProvider",
            model.as_str()
        );
    }
}
