use super::SandboxRoot;
use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const REQUEST_TTL: Duration = Duration::from_secs(300);
const MAX_PENDING_APPROVALS: usize = 128;
const REQUEST_ID_RETRY_LIMIT: usize = 8;

/// A pending two-phase removal approval. It binds the removal target (the
/// normalized path and the recursive flag) AND the removal root: the
/// canonical path of the issuing request's directory plus the pinned root
/// handle the dry run resolved it to (rm-mcp/README.md "Mandatory two-phase
/// request ID protocol" section). Execute validates the execute request's
/// canonical directory against the pinned canonical path and runs against the
/// pinned handle, so a token can never be replayed against a different
/// directory — even one that later sits at the same relative position.
#[derive(Debug, Clone)]
struct PendingRemovalApproval {
    request_id: String,
    root: SandboxRoot,
    root_path: String,
    normalized_path: String,
    recursive: bool,
    expires_at: Instant,
}

impl PendingRemovalApproval {
    fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at
    }
}

#[derive(Debug)]
pub(crate) struct ApprovalStore {
    pending: VecDeque<PendingRemovalApproval>,
    max_pending: usize,
    ttl: Duration,
}

#[derive(Debug)]
pub(crate) struct ApprovalToken {
    pub(crate) request_id: String,
    pub(crate) expires_at_unix_ms: u64,
    pub(crate) ttl_seconds: u64,
}

pub(crate) fn approval_store_lock_error(operation: &str) -> String {
    format!("internal error: approval store lock poisoned during {operation}; request denied")
}

impl ApprovalStore {
    pub(crate) fn new() -> Self {
        Self::with_limits(MAX_PENDING_APPROVALS, REQUEST_TTL)
    }

    fn with_limits(max_pending: usize, ttl: Duration) -> Self {
        Self {
            pending: VecDeque::new(),
            max_pending,
            ttl,
        }
    }

    fn prune_expired(&mut self, now: Instant) {
        self.pending.retain(|approval| !approval.is_expired(now));
    }

    pub(crate) fn issue(
        &mut self,
        root: SandboxRoot,
        root_path: String,
        normalized_path: String,
        recursive: bool,
        now: Instant,
    ) -> Result<ApprovalToken, String> {
        self.issue_with_request_id(
            root,
            root_path,
            normalized_path,
            recursive,
            now,
            generate_request_id,
        )
    }

    fn issue_with_request_id<F>(
        &mut self,
        root: SandboxRoot,
        root_path: String,
        normalized_path: String,
        recursive: bool,
        now: Instant,
        mut next_request_id: F,
    ) -> Result<ApprovalToken, String>
    where
        F: FnMut() -> Result<String, String>,
    {
        self.prune_expired(now);

        if self.pending.len() >= self.max_pending {
            return Err("too many pending removal approvals; retry after existing approvals expire or are used".to_string());
        }

        let expires_at = now + self.ttl;
        let request_id = self.allocate_unique_request_id(&mut next_request_id)?;

        self.pending.push_back(PendingRemovalApproval {
            request_id: request_id.clone(),
            root,
            root_path,
            normalized_path,
            recursive,
            expires_at,
        });

        Ok(ApprovalToken {
            request_id,
            // Informational wall-clock timestamp only; approval expiry is enforced with Instant.
            expires_at_unix_ms: unix_ms_after(self.ttl),
            ttl_seconds: self.ttl.as_secs(),
        })
    }

    fn allocate_unique_request_id<F>(&self, next_request_id: &mut F) -> Result<String, String>
    where
        F: FnMut() -> Result<String, String>,
    {
        for _attempt in 0..REQUEST_ID_RETRY_LIMIT {
            let request_id = next_request_id()?;
            if self
                .pending
                .iter()
                .all(|approval| approval.request_id != request_id)
            {
                return Ok(request_id);
            }
        }

        Err(format!(
            "failed to allocate a unique request ID after {REQUEST_ID_RETRY_LIMIT} attempts; request denied"
        ))
    }

    /// Consumes the approval for `request_id` and returns its pinned root
    /// handle. The execute request's canonical directory (`root_path`) must
    /// match the directory the dry run issued the approval for; a mismatch
    /// rejects the execute WITHOUT consuming the token, so the legitimate
    /// approval stays usable. The path and recursive flag must also match the
    /// dry run.
    pub(crate) fn consume(
        &mut self,
        request_id: &str,
        root_path: &str,
        normalized_path: &str,
        recursive: bool,
        now: Instant,
    ) -> Result<SandboxRoot, String> {
        self.prune_expired(now);

        let Some(pos) = self
            .pending
            .iter()
            .position(|approval| approval.request_id == request_id)
        else {
            return Err(
                "missing or expired removal approval; perform a fresh dry run first".to_string(),
            );
        };

        let approval = &self.pending[pos];
        if approval.root_path != root_path {
            return Err(
                "request_id does not match the request directory from the dry run".to_string(),
            );
        }
        if approval.normalized_path != normalized_path || approval.recursive != recursive {
            return Err(
                "request_id does not match the normalized path and recursive flag from the dry run"
                    .to_string(),
            );
        }

        let root = approval.root.clone();
        self.pending.remove(pos);
        Ok(root)
    }
}

fn unix_ms_after(ttl: Duration) -> u64 {
    SystemTime::now()
        .checked_add(ttl)
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(u64::MAX)
}

fn generate_request_id() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("failed to generate request ID: {e}"))?;
    Ok(hex_encode(&bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}
