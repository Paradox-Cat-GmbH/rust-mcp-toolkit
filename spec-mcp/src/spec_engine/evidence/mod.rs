use std::collections::BTreeMap;

use self::index::{EvidenceKey, EvidenceMaps};
use self::records::{PendingAnnotation, RawAnnotation};
use super::model::CapabilityView;

mod apply;
mod code_state;
mod comment_state;
mod index;
mod records;
mod scan;
mod source;

pub(super) use index::index_scenarios;
pub(super) use scan::scan_test_annotations;

struct ScanFileContext<'a> {
    relative: &'a str,
    extension: &'a str,
    is_test_boundary: bool,
    scenario_index: &'a BTreeMap<EvidenceKey, Vec<(usize, usize, usize)>>,
    maps: &'a EvidenceMaps,
    capabilities: &'a mut [CapabilityView],
}

#[derive(Default)]
struct ScanState {
    pending: Vec<RawAnnotation>,
    pending_spec: Option<PendingAnnotation>,
    requirement_used: bool,
    test_attribute: bool,
    docs_state: u8,
    docs_started: bool,
    docs_valid: bool,
    skip_next_title: Option<usize>,
}

struct ScanLine<'a> {
    lines: &'a [&'a str],
    index: usize,
    raw: &'a str,
    code: std::borrow::Cow<'a, str>,
    was_code: bool,
}
