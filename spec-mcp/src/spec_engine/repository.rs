use crate::validation_contract::RuleId;

use super::diagnostics::{
    error_issue_with_snapshot, has_errors, mark_rule_if_ok, sort_issues, validation_response,
};
use super::evidence::{index_scenarios, scan_test_annotations};
use super::io::{RepositoryIo, SpecScanError};
use super::model::{
    CapabilityView, EvaluationTracker, EvidenceState, Issue, OperationResponse, RepositoryView,
    RoadmapView, Totals,
};
use super::rendering::{prepare_capability_specs, prepare_overview, prepare_roadmap};
use super::roadmap::parse_roadmap;
use super::spec_parser::parse_spec_file;

pub(crate) fn validate(io: &RepositoryIo) -> OperationResponse {
    let mut tracker = EvaluationTracker::new();
    // Phase 1: AGENTS policy - independent, evaluated first so evidence snapshots can include prior successes
    let mut issues = Vec::new();
    validate_agents_policy(io, &mut tracker, &mut issues);
    // Phase 2: build repository (spec parsing, evidence, roadmap parsing) - collects independent categories
    let (repository, build_issues) = build_repository(io, &mut tracker);
    issues.extend(build_issues);
    // Phase 3: prepare capability specs - independent but depends on repository existence
    let mut generated_capability_specs = Vec::new();
    if let Some(repo) = repository.as_ref() {
        generated_capability_specs = prepare_capability_specs(io, repo, &mut tracker, &mut issues);
    }

    // Phase 4: roadmap read and generation (independent, optional)
    let (old_roadmap, generated_roadmap) =
        prepare_roadmap(io, repository.as_ref(), &mut tracker, &mut issues);

    // Phase 5: overview read and generation
    let (old_overview_str, generated_overview) =
        prepare_overview(io, repository.as_ref(), &mut tracker, &mut issues);

    // No post-hoc fill: marks already performed inline during each phase.
    // Failed/not-evaluated/not-applicable rules remain absent.
    // Roadmap absent case is not-applicable, so those rules stay unmarked.

    // Sort issues by dependency rank/path/line/rule
    sort_issues(&mut issues);

    // Only perform generated writes after all phases if no errors
    let has_err = has_errors(&issues);
    let mut repaired = false;
    if !has_err {
        if let Some(repo) = repository.as_ref() {
            // capability specs
            for spec in &generated_capability_specs {
                if spec.generated != spec.old {
                    if let Err(error) =
                        io.write_atomically(&spec.relative, spec.generated.as_bytes())
                    {
                        issues.push(error_issue_with_snapshot(
                            RuleId::OverviewCapabilityOverviewMarkers,
                            &spec.relative,
                            None,
                            format!("write generated capability overview atomically: {error}"),
                            tracker.snapshot(),
                        ));
                        let mut resp = validation_response(false, repaired, issues, repository);
                        resp.tracker = Some(tracker);
                        return resp;
                    }
                    repaired = true;
                }
            }
            // roadmap
            if let (Some(gen_roadmap), Some(old)) =
                (generated_roadmap.as_deref(), old_roadmap.as_deref())
                && gen_roadmap != old
            {
                if let Err(error) = io.write_atomically(super::ROADMAP_PATH, gen_roadmap.as_bytes())
                {
                    issues.push(error_issue_with_snapshot(
                        RuleId::RoadmapTitleAndBlock,
                        super::ROADMAP_PATH,
                        None,
                        format!("write generated roadmap table atomically: {error}"),
                        tracker.snapshot(),
                    ));
                    let mut resp = validation_response(false, repaired, issues, Some(repo.clone()));
                    resp.tracker = Some(tracker);
                    return resp;
                }
                repaired = true;
            }
            // overview
            if let Some(gen_overview) = generated_overview.as_ref()
                && *gen_overview != old_overview_str
            {
                if let Err(error) = io.write_atomically(&repo.overview, gen_overview.as_bytes()) {
                    issues.push(error_issue_with_snapshot(
                        RuleId::OverviewDashboardGeneration,
                        &repo.overview,
                        None,
                        format!("write generated overview atomically: {error}"),
                        tracker.snapshot(),
                    ));
                    let mut resp = validation_response(false, repaired, issues, Some(repo.clone()));
                    resp.tracker = Some(tracker);
                    return resp;
                }
                repaired = true;
            }
        }
    } else {
        // Ensure no writes happened - atomic no-write already guaranteed by deferral
    }

    let valid = !has_err;
    let mut resp = validation_response(valid, repaired && valid, issues, repository);
    resp.tracker = Some(tracker);
    resp
}

pub(super) fn build_repository(
    io: &RepositoryIo,
    tracker: &mut EvaluationTracker,
) -> (Option<RepositoryView>, Vec<Issue>) {
    let mut issues = Vec::new();
    let spec_paths = match io.collect_spec_files() {
        Ok(paths) => paths,
        Err(SpecScanError::MissingDirectory) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RepositorySpecsDirectory,
                "specs",
                None,
                "missing top-level specs directory".to_string(),
                tracker.snapshot(),
            ));
            return (None, issues);
        }
        Err(SpecScanError::Io(error)) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RepositoryReadError,
                "specs",
                None,
                format!("scan specs: {error}"),
                tracker.snapshot(),
            ));
            Vec::new()
        }
    };
    let roadmap = parse_roadmap(io, tracker, &mut issues);

    let mut capabilities =
        parse_capabilities(io, &spec_paths, roadmap.as_ref(), tracker, &mut issues);
    let scenario_index = index_scenarios(&capabilities, tracker, &mut issues);

    scan_test_annotations(io, &scenario_index, &mut capabilities, tracker, &mut issues);
    if !issues
        .iter()
        .any(|i| i.rule_id == RuleId::ScenarioSlugUniqueness.as_str())
    {
        tracker.mark(RuleId::ScenarioSlugUniqueness);
    }
    for rule in [
        RuleId::EvidencePairAdjacency,
        RuleId::EvidenceRequirementIdAndTarget,
        RuleId::EvidenceScenarioTitleExact,
        RuleId::EvidenceTestAttachment,
        RuleId::EvidenceLegacyMarkersRejected,
        RuleId::EvidenceCanonicalDocs,
        RuleId::ImplementationRoadmapReference,
    ] {
        if !issues.iter().any(|i| i.rule_id == rule.as_str()) {
            tracker.mark(rule);
        }
    }
    let totals = finalize_metrics(&mut capabilities);
    (
        Some(RepositoryView {
            specs_root: "specs".to_string(),
            overview: "specs/README.md".to_string(),
            roadmap,
            capabilities,
            totals,
        }),
        issues,
    )
}

fn parse_capabilities(
    io: &RepositoryIo,
    paths: &[String],
    roadmap: Option<&RoadmapView>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> Vec<CapabilityView> {
    if paths.is_empty() {
        issues.push(error_issue_with_snapshot(
            RuleId::RepositorySpecsDirectory,
            "specs",
            None,
            "no capability spec.md files found",
            tracker.snapshot(),
        ));
    } else {
        mark_rule_if_ok(tracker, issues, RuleId::RepositorySpecsDirectory);
    }

    let mut capabilities = Vec::new();
    for path in paths {
        let relative = path.clone();
        if let Some(capability) = parse_spec_file(io, path, &relative, roadmap, tracker, issues) {
            capabilities.push(capability);
        }
    }
    capabilities.sort_by(|left, right| left.path.cmp(&right.path));
    for rule in [
        RuleId::CapabilityHeading,
        RuleId::CapabilityPurpose,
        RuleId::CapabilityRequirementsSection,
        RuleId::RequirementIdentifierTitle,
        RuleId::ScenarioHeading,
        RuleId::ScenarioBulletsWhenThen,
        RuleId::ScenarioBulletsImplementationTests,
    ] {
        mark_rule_if_ok(tracker, issues, rule);
    }
    capabilities
}

fn validate_agents_policy(
    io: &RepositoryIo,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    let content = match io.read_optional_text("AGENTS.md") {
        Ok(Some(content)) => content,
        Ok(None) => {
            issues.push(error_issue_with_snapshot(
                RuleId::AgentsActivationMarker,
                "AGENTS.md",
                None,
                "missing exact spec-mcp activation marker; run setup",
                tracker.snapshot(),
            ));
            return;
        }
        Err(error) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RepositoryReadError,
                "AGENTS.md",
                None,
                format!("read AGENTS.md: {error}"),
                tracker.snapshot(),
            ));
            return;
        }
    };
    if crate::validation_contract::has_activation_marker(&content) {
        tracker.mark(RuleId::AgentsActivationMarker);
    } else {
        issues.push(error_issue_with_snapshot(
            RuleId::AgentsActivationMarker,
            "AGENTS.md",
            None,
            "missing exact spec-mcp activation marker; run setup, then use help --section spec-auth",
            tracker.snapshot(),
        ));
    }
}

fn finalize_metrics(capabilities: &mut [CapabilityView]) -> Totals {
    let mut totals = Totals {
        requirement_count: 0,
        scenario_count: 0,
        covered_count: 0,
        uncovered_count: 0,
        coverage: 0,
    };
    for capability in capabilities {
        capability.requirement_count = capability.requirements.len();
        capability.scenario_count = capability
            .requirements
            .iter()
            .map(|requirement| requirement.scenarios.len())
            .sum();
        capability.covered_count = 0;
        capability.uncovered_count = 0;
        for requirement in &mut capability.requirements {
            for scenario in &mut requirement.scenarios {
                scenario.direct_tests.sort();
                scenario.state = if !scenario.direct_tests.is_empty() {
                    EvidenceState::Direct
                } else {
                    EvidenceState::Uncovered
                };
                match scenario.state {
                    EvidenceState::Direct => capability.covered_count += 1,
                    EvidenceState::Uncovered => capability.uncovered_count += 1,
                }
            }
        }
        capability.coverage = percentage(capability.covered_count, capability.scenario_count);
        totals.requirement_count += capability.requirement_count;
        totals.scenario_count += capability.scenario_count;
        totals.covered_count += capability.covered_count;
        totals.uncovered_count += capability.uncovered_count;
    }
    totals.coverage = percentage(totals.covered_count, totals.scenario_count);
    totals
}

pub(super) fn percentage(numerator: usize, denominator: usize) -> u32 {
    ((numerator * 100 + denominator / 2)
        .checked_div(denominator)
        .unwrap_or_default()) as u32
}
