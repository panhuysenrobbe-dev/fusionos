# Hybrid PQC handshake audit

## Result

**Hybrid classical + post-quantum key-exchange handshake: NOT PRESENT.**

No handshake implementation, associated key schedule, or handshake-specific tests were found in this tree. No implementation or tests were invented for this audit, and no source patch is possible without first defining and implementing the missing protocol.

## Code references checked

| Reference | Observed boundary |
|---|---|
| `src/net/mod.rs` | Exposes only `provider` and `virtio_net`; contains the executor and network error types, not a cryptographic handshake. |
| `src/net/provider.rs` | Implements static QEMU IPv4, DNS, TCP, and bounded plain-HTTP retrieval. `NetworkProvider::fetch_http` explicitly rejects HTTPS. There is no key exchange, nonce processing, shared-secret validation, or cryptographic verification. |
| `src/net/virtio_net.rs` | VirtIO Ethernet transport and smoltcp device integration only. |
| `src/agent/cloud_provider.rs` | Uses the `mock://local-intent` endpoint and deterministic local parsing; its documentation explicitly states that it performs no I/O. |
| `src/agent/egress.rs` | Models a bounded server-side mock request lifecycle and explicitly does not open sockets. |
| `Cargo.toml` | The sole dependency is smoltcp; no classical or post-quantum cryptography implementation is declared. |

## Findings

| ID | Module | Severity | Description | Confirmed status | Patch file + function | Test name + expected result |
|---|---|---|---|---|---|---|
| PQ-01 | Hybrid classical + post-quantum key-exchange handshake | Info — missing security component | **NOT PRESENT.** There is no handshake to review for hostile-input handling, nonce/key reuse, domain separation, PQ-downgrade resistance, or shared-secret acceptance. This is an assurance gap, not a confirmed exploitable flaw in existing handshake code. | NOT PRESENT; not EXPLOITABLE-confirmed | None; no handshake function exists to patch | None; no handshake behavior exists to test |

## Adversarial review disposition

The following requested checks cannot be applied because the relevant messages, keys, nonces, and shared secrets do not exist in this tree:

- Zero-length, truncated, oversized, and malformed handshake messages: **NOT APPLICABLE / NOT PRESENT**.
- Hostile slice indexing and panic resistance: **NOT APPLICABLE / NOT PRESENT**.
- Empty keys and duplicate or reused nonce/key material: **NOT APPLICABLE / NOT PRESENT**.
- Length-prefix and domain separation between classical and PQ halves: **NOT APPLICABLE / NOT PRESENT**.
- Silent downgrade that strips the PQ half: **NOT APPLICABLE / NOT PRESENT**.
- Acceptance of an all-zero or all-`0xFF` shared secret: **NOT APPLICABLE / NOT PRESENT**.
- Fail-closed parsing and verification: **UNVERIFIED**; there is no parser or verifier to exercise.

The plain-HTTP path in `src/net/provider.rs` must not be described as a hybrid, PQC, or otherwise secure handshake.

## Tests and verification

- Existing handshake tests: **NOT PRESENT**.
- Tests added: none.
- `cargo test` was **not run** in this environment; there is no shell or local build.
- No claim is made that CI is green. A later CI test run cannot establish handshake security while the implementation remains absent.

## Gaps / not covered

- The entire hybrid-handshake attack surface remains **UNVERIFIED** because the component is **NOT PRESENT**.
- No protocol transcript, algorithm identifiers, message formats, key sizes, nonce requirements, downgrade policy, or shared-secret acceptance rules were available for review.
- This report does not assess OTA signature verification or Local Sentinel; those are separate audit scopes.
- A future implementation needs a separate adversarial review with valid/invalid transcript tests before any handshake-security claim can be made.