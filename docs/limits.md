# Rust behavior register

| Scope | Unit and rule | Basis | Observable boundary and test |
|---|---|---|---|
| Hosted shared H1 input | Caller-supplied concurrent lease in bytes, extra storage charged to Core | Approved active resource accounting, no cumulative cap | True exhaustion may fail. tests/manifest.rs covers 20,000,000 B binding with greater cumulative input, terminal hit and sibling release |
| Hosted scope | Authorized snapshot and reachable Cargo paths only | H1 authorization | No reads after revoke or of unlinked modules. tests/manifest.rs |
| Trusted Ready | No unrelated whole-workspace work on stable revision | Approved architecture requirement | Explicit host generation and Core scope for definition and completion only. Global operations still need separate proof |
| Rust scope-v1 | No query count cap. Windows SQLite, one binding | H1 and Core candidate coverage | Unknown paths remain unconditional. Incomplete topology keeps full resolution. Stale scope cannot deliver. tests/manifest.rs prepared_scope_excludes_unrelated_siblings |

This initial register covers the hosted access gate. Legacy standalone and transport
limits remain under review and are not approvals. New rules require an explicit
decision or safety rationale and executable boundary coverage before merge.
