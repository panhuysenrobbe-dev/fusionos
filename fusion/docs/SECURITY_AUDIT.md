# Security audit — PQC Privacy Shield, OTA verification, Local Sentinel

**Status:** static review only. No local build, `cargo test`, `make web`, or
`make rv64-sim` was run for this document. CI is the only execution environment;
every unexecuted check below is **UNVERIFIED**.

## Scope and method

Targets: (1) hybrid classical + post-quantum key-exchange handshake, (2) ML-DSA
(Dilithium) OTA image signature verification, (3) Local Sentinel filtering.

Method: read the supplied source files and the repository file listing; searched
for module and symbol names (`pqc`, `mlkem`, `kyber`, `x25519`, `ml_dsa`,
`dilithium`, `ota`, `update`, `signature`, `verify`, `sentinel`, `filter`).
No repository-wide grep or compiler run was possible here (no shell). The three
fragment files (`docs/audit/pqc-handshake.md`, `docs/audit/ota-mldsa.md`,
`docs/audit/local-sentinel.md`) were not present in the supplied file set, so no
teammate findings or patches could be merged. That is a statement about the
inputs available for this consolidation, not a claim about the final branch.

## Findings

No exploitable or theoretical code-level flaw was confirmed in the three target
modules because the modules are not present in the supplied tree. The table
records that coverage result; it is not a vulnerability finding. Severity is
code-level; a missing claimed control is an assurance gap, recorded below.

| ID | Module | Severity | Description | Exploitable vs theoretical | Patch (file + function) | Covering test | Status |
|---|---|---|---|---|---|---|---|
| SEC-A01 | PQC Privacy Shield — hybrid KEX | Info | No hybrid classical + PQ handshake, no ML-KEM-768/Kyber/X25519 code, no PQ crypto dependency. `Cargo.toml` declares only `smoltcp`. | N/A — no code path; the claimed control is UNVERIFIED | none — module absent | none | NOT PRESENT |
| SEC-A02 | OTA update verification — ML-DSA | Info | No OTA image parser, no ML-DSA/Dilithium verifier, no update manifest/version/counter logic. `src/fusionfs.rs` is a local block-device filesystem, not an update channel. | N/A — no code path; the claimed control is UNVERIFIED | none — module absent | none | NOT PRESENT |
| SEC-A03 | Local Sentinel — content filtering | Info | No content-filtering/rule engine. `src/agent/egress.rs` is a policy/mock indicator for HQ requests; it stores only payload class and byte count and does not inspect or filter content. | N/A — no code path; the claimed control is UNVERIFIED | none — module absent | none | NOT PRESENT |

## NOT PRESENT (explicit)

- **Hybrid (classical + post-quantum) key-exchange handshake: NOT PRESENT.**
  No `src/security/`, `src/crypto/`, or equivalent module appears in the
  supplied listing. No ML-KEM/ML-DSA/X25519 implementation or dependency.
- **ML-DSA (Dilithium) OTA update signature verification: NOT PRESENT.**
  No OTA/update module, image parser, signature verifier, freshness counter, or
  version rollback check exists in the supplied tree.
- **Local Sentinel filtering module: NOT PRESENT.**
  No rule engine, chunked content scanner, Unicode normalization layer, or
  fail-open/fail-closed parse path exists in the supplied tree.

## Gaps / not covered

- The three target modules and their tests do not exist here. Malformed,
  truncated, oversized, and zero-length input handling; invalid/all-zero/
  all-0xFF signatures; wrong-key and wrong-message signatures; replay,
  downgrade, and version rollback; and Sentinel rule bypass were therefore not
  tested. No test result is claimed.
- No `cargo test`, `make web`, or `make rv64-sim` was executed. Those checks are
  left to CI; all results are **UNVERIFIED** until CI logs are attached.
- The three fragment files and teammate patches were absent from this working
  set. Their findings are not merged, and their patches were not statically
  checked.
- The supplied file listing is partial. A module outside the supplied set would
  not have been seen; this audit does not certify the whole repository.
- No fuzzing, dynamic analysis, TLS/transport review, OTA-channel review, or
  hardware review was performed.
- No compliance conclusion (CRA/GDPR or otherwise) is made here.

## Cross-cutting static check (combined patches)

No patches were combined in this working set, so this check is vacuous:

- No new std-only API outside `#[cfg(test)]`: none added by this consolidation.
- No edits under `rtl/`, `sim/`, `tools/`, `site/`, or `web/`: none.
- `Cargo.toml`: unchanged.
- Duplicate test module names: none added.
- **Problem found:** the fragment files and teammate patches were unavailable,
  so their compliance with the wasm32/no_std constraints is **UNVERIFIED**, not
  passed.

If the fragments and patches are supplied later, this document must be
regenerated; it must not be cited as a review of that code.