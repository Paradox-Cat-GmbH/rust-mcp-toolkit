# git-support

`git-support` is a shared Rust library providing host-aware Git repository
identity parsing shared by `git-mcp`, `github-mcp` and `rm-mcp`; its allow-list
startup normalizer is also used by `spec-mcp`. This crate is intentionally
small: it contains only the demonstrated shared
repository-identity domain — the canonical `(host, owner, repo)` identity, the
two input parsers, and the allow-list startup normalizer — with no third-party
dependencies.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| Not applicable | None | This library provides no server-argument interface; consuming applications define their own arguments. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| Not applicable | None | No standalone server, CLI, or MCP tools are shipped; this crate provides Rust library APIs and has no external runtime prerequisite. Consuming applications own their native executables and other runtime requirements. |

The authoritative contract for the identity model and the accepted input
forms is the normal capability spec at
[`specs/git-support/spec.md`](../specs/git-support/spec.md);
this README is a crate-level summary of the same model for developers working
in this crate. Representative behavior is verified only through
production-boundary black-box/integration E2E tests in consuming MCP servers,
including [`git-mcp/tests/e2e_stash_apply.rs`](../git-mcp/tests/e2e_stash_apply.rs)
and [`rm-mcp/tests/e2e.rs`](../rm-mcp/tests/e2e.rs); these tests do not claim
direct coverage for every identity-parsing scenario.

## Repository identity

A repository identity is the triple `(host, owner, repo)`:

- `host` is the Git host (for example `github.com` or `gitlab.example.com`).
- `owner` is the single owner segment (a user or organization).
- `repo` is the repository name.

All three parts are normalized to ASCII lowercase and compared with
structural equality (`Eq`), so identities from different hosts can never
collide. The stable canonical representation is `host/owner/repo`; that is
the form used in error messages, tool arguments, and ambiguity reporting.

## Allow-list inputs

`parse_allow_list` parses CLI `--allow-repo` values:

- `OWNER/REPO` defaults to the `github.com` host.
- `HOST/OWNER/REPO` and common Git URL forms (`git@HOST:...`, `ssh://`,
  `https://`, `http://`) preserve the host. A URL may contain one nonempty
  `userinfo@` before the authority host; userinfo after the first path separator
  is never treated as authority.
- One trailing `/` and an optional `.git` suffix are accepted.
- Query/fragment syntax, raw `@` in a path, percent escapes, backslashes, dot
  segments, and empty or repeated path segments are rejected instead of being
  normalized into another identity. The parser does not silently percent-decode
  or resolve path segments.
- Host, owner, and repo are compared ASCII case-insensitively.

Invalid values parse to `None` and fail startup in the consuming server.
`normalize_allowed_repos` is the shared startup normalizer used by
`git-mcp`, `github-mcp`, `rm-mcp`, and `spec-mcp` for `--allow-repo` values. It
maps each value through `parse_allow_list` and fails startup with
`invalid --allow-repo value: <value>` on the first malformed value, so all four
consumers report the same exact error.

## Configured remote or origin inputs

`parse_origin` parses configured remote or origin URLs (for example the
configured `remote.origin.url`):

- The URL must carry explicit host identity in a supported URL form
  (`git@HOST:...`, `ssh://`, `https://`, `http://`). URL authority userinfo
  such as `https://synthetic-user:synthetic-password@host/owner/repo.git` is
  permitted for parsing, but identity is derived only from `host` and the path.
- Hostless or local paths (`owner/repo`, `/path/repo`, `../repo`) and
  `file://` URLs are rejected, so an allow-list shorthand can never authorize
  a hostless remote.
- A raw path `@`, query, fragment, percent escape, backslash, dot segment, or
  empty path component is rejected; these forms are not normalized before
  identity comparison. One trailing `/` and an optional `.git` suffix are
  accepted.

An `--allow-repo` shorthand therefore always expands to an explicit host
(`github.com` by default) and can never match a hostless remote wherever the
configured remote is parsed with `parse_origin` — the git-mcp write gate and
the rm-mcp startup repository authorization. github-mcp
intentionally parses its inferred remote (`git remote get-url origin`) with
`parse_allow_list` instead of `parse_origin`, so a hostless configured value
there defaults to `github.com` like any allow-list input; that legacy
inferred-remote behavior is github-mcp's choice, not a property of
`parse_origin`.

## Single-owner limitation

Exactly one owner segment is supported: `HOST/OWNER/REPO` (and the equivalent
URL forms) name a single-owner repository. Nested subgroup paths such as
`HOST/GROUP/SUBGROUP/REPO` are not supported and are rejected. A three-segment
non-URL value is always interpreted as `HOST/OWNER/REPO`, never as a nested
owner path.
