//! Shared table-driven catalog request, decimal validation, and pagination helpers.

use serde_json::{Value, json};

/// Shared catalog query parameters for progressive offline endpoint discovery.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogQuery {
    /// Case-insensitive substring over path, category and summary (max 256 bytes).
    pub search: Option<String>,
    /// Exact category returned by overview.
    pub category: Option<String>,
    /// Exact endpoint template including placeholders, alone.
    pub path: Option<String>,
    /// Zero-based offset into matching summaries.
    pub offset: Option<usize>,
    /// Default 20, range 1..=50.
    pub limit: Option<usize>,
}

impl CatalogQuery {
    pub fn is_overview(&self) -> bool {
        self.path.is_none()
            && self.search.is_none()
            && self.category.is_none()
            && self.offset.is_none()
            && self.limit.is_none()
    }

    pub fn has_list_filters(&self) -> bool {
        self.search.is_some()
            || self.category.is_some()
            || self.offset.is_some()
            || self.limit.is_some()
    }
}

/// Summary row projected from a curated endpoint table.
pub struct CatalogSummaryRow<'a> {
    pub path: &'a str,
    pub category: &'a str,
    pub summary: &'a str,
}

/// Check that `value` is an unsigned ASCII decimal integer within `min..=max`.
pub fn decimal_in_range(value: &str, min: u64, max: u64) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|n| (min..=max).contains(&n))
}

/// Filter and paginate curated catalog summary rows using the shared bounds.
pub fn filter_and_paginate_catalog(
    rows: &[CatalogSummaryRow<'_>],
    request: &CatalogQuery,
    allowed_categories: Option<&[&str]>,
    lowercase_category: bool,
    source: Option<&str>,
    invalid_message: &str,
) -> Result<Value, String> {
    let limit = request.limit.unwrap_or(20);
    let category = request.category.as_deref().map(|value| {
        if lowercase_category {
            value.to_ascii_lowercase()
        } else {
            value.to_owned()
        }
    });
    let bad_category = match (allowed_categories, category.as_deref()) {
        (Some(allowed), Some(value)) => !allowed.contains(&value),
        (None, Some(value)) => value.len() > 256,
        _ => false,
    };
    if !(1..=50).contains(&limit)
        || request.search.as_ref().is_some_and(|s| s.len() > 256)
        || bad_category
    {
        return Err(invalid_message.into());
    }
    let search = request.search.as_deref().unwrap_or("").to_lowercase();
    let filtered: Vec<_> = rows
        .iter()
        .filter(|row| {
            category.as_deref().is_none_or(|c| c == row.category)
                && (search.is_empty()
                    || [row.path, row.category, row.summary]
                        .iter()
                        .any(|field| field.to_lowercase().contains(&search)))
        })
        .collect();
    let offset = request.offset.unwrap_or(0);
    if offset > filtered.len() {
        return Err("offset exceeds matching endpoint count".into());
    }
    let page: Vec<_> = filtered
        .iter()
        .skip(offset)
        .take(limit)
        .map(|row| json!({"path": row.path, "category": row.category, "summary": row.summary}))
        .collect();
    let next = offset + page.len();
    let mut response = json!({
        "total": filtered.len(),
        "offset": offset,
        "next_offset": (next < filtered.len()).then_some(next),
        "endpoints": page,
    });
    if let Some(source) = source {
        response["source"] = json!(source);
    }
    Ok(response)
}
