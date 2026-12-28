# Rust behavior register

| Scope | Unit and rule | Basis | Observable boundary and test |
|---|---|---|---|
| Hosted shared H1 input | Caller-supplied concurrent lease in bytes, extra storage charged to Core | Approved active resource accounting, no cumulative cap | True exhaustion may fail. tests/manifest.rs covers 20,000,000 B binding with greater cumulative input, terminal hit and sibling release |
| Hosted scope | Authorized snapshot and reachable Cargo paths only | H1 authorization | No reads after revoke or of unlinked modules. tests/manifest.rs |
| Trusted Ready | No unrelated whole-workspace work on stable revision | Approved architecture requirement | Needs host and Core generation proof. Uncalibrated callback metrics are a baseline only |

This initial register covers the hosted access gate. Legacy standalone and transport
limits remain under review and are not approvals. New rules require an explicit
decision or safety rationale and executable boundary coverage before merge.
