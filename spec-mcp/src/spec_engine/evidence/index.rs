use std::collections::BTreeMap;

use crate::validation_contract::RuleId;

use super::super::diagnostics::error_issue_with_snapshot;
use super::super::model::{CapabilityView, EvaluationTracker, Issue};

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct EvidenceKey {
    pub(super) requirement_id: String,
    pub(super) target_path: String,
    pub(super) target_anchor: String,
}

pub(super) struct EvidenceMaps {
    pub(super) requirement_map: BTreeMap<String, Vec<(String, String)>>,
    pub(super) scenario_code_map: BTreeMap<String, Vec<(String, String, String)>>,
}

pub(crate) fn index_scenarios(
    capabilities: &[CapabilityView],
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> BTreeMap<EvidenceKey, Vec<(usize, usize, usize)>> {
    let mut anchor_index = BTreeMap::new();
    let mut scenario_index = BTreeMap::new();
    for (capability_index, capability) in capabilities.iter().enumerate() {
        for (requirement_index, requirement) in capability.requirements.iter().enumerate() {
            for (scenario_position, scenario) in requirement.scenarios.iter().enumerate() {
                let location = (capability_index, requirement_index, scenario_position);
                if anchor_index
                    .insert(scenario.key.clone(), location)
                    .is_some()
                {
                    issues.push(error_issue_with_snapshot(
                        RuleId::ScenarioSlugUniqueness,
                        &capability.path,
                        None,
                        format!("duplicate scenario anchor {}", scenario.anchor),
                        tracker.snapshot(),
                    ));
                }
                scenario_index
                    .entry(EvidenceKey {
                        requirement_id: requirement.id.clone(),
                        target_path: format!("specs/{}/spec.md", capability.path),
                        target_anchor: scenario.anchor.clone(),
                    })
                    .or_insert_with(Vec::new)
                    .push(location);
            }
        }
    }
    scenario_index
}

pub(super) fn build_evidence_maps(capabilities: &[CapabilityView]) -> EvidenceMaps {
    let mut requirement_map: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut scenario_code_map: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
    for cap in capabilities.iter() {
        let cap_spec_path = format!("specs/{}/spec.md", cap.path);
        for req in &cap.requirements {
            requirement_map
                .entry(req.id.clone())
                .or_default()
                .push((cap_spec_path.clone(), req.anchor.clone()));
            for scen in &req.scenarios {
                scenario_code_map
                    .entry(scen.code.clone())
                    .or_default()
                    .push((req.id.clone(), cap_spec_path.clone(), scen.anchor.clone()));
            }
        }
    }
    EvidenceMaps {
        requirement_map,
        scenario_code_map,
    }
}
