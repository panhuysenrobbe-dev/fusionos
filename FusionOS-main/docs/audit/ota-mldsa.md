# OTA ML-DSA verification and replay-defence audit

## Scope and result

Audit target: the FusionOS OTA image-signature verification path, including
ML-DSA/Dilithium verification, image parsing, unsigned-image handling, and
rollback/freshness checks.

**The OTA verification implementation is NOT PRESENT in the supplied source
tree.** No OTA updater, ML-DSA/Dilithium verifier, public-key store, signed
image header/parser, version counter, or monotonic anti-rollback state was
located. No existing tests for those mechanisms were located either.

This conclusion is based on the supplied tree, including:

- `src/platform/mod.rs`, which exposes only `png`, `sdm845`, and `ui`;
- `src/net/mod.rs`, which contains networking support but no update client or
  image verifier;
- `src/agent/mod.rs`, whose module list contains no OTA or signature component;
- `Cargo.toml`, whose only third-party dependency is `smoltcp` and which has no
  ML-DSA/Dilithium implementation dependency.

No implementation or test double has been invented to fill this gap. In
particular, this audit does **not** claim that ML-DSA verification, hybrid key
exchange, secure key storage, or anti-rollback protection exists.

## Findings

| ID | Module | Severity | Description | Status | Patch file + function | Test name + expected result |
|---|---|---|---|---|---|---|
| OTA-01 | OTA image authentication | Critical | **NOT PRESENT:** no ML-DSA/Dilithium signature-verification path, trusted public-key input, or verification call site was found. Image authenticity and integrity therefore cannot be established by this tree. No unsigned-image acceptance path was found either, so an actual verification bypass is not confirmed. | Absence confirmed; exploitability **UNVERIFIED** because no OTA entry point is present | None; there is no existing verifier to patch minimally | None; no real verifier exists against which valid/forged signatures could be tested |
| OTA-02 | OTA replay and rollback defence | High | **NOT PRESENT:** no image version/security-counter field, persisted highest-installed counter, freshness check, or monotonic update enforcement was found. Consequently, resistance to replaying an older validly signed image cannot be established. | Absence confirmed; replay exploitability **UNVERIFIED** | None; no existing version-selection or installation path was found | None; stale-image acceptance/rejection cannot be exercised |
| OTA-03 | Signed-image parsing | High | **NOT PRESENT:** no OTA image header/parser was found. Bounds handling for truncated, oversized, zero-length, and inconsistent-length inputs is therefore absent rather than demonstrated safe or vulnerable. | Absence confirmed; malformed-input exploitability **UNVERIFIED** | None | None; no parser input surface exists to test |
| OTA-04 | Signature message construction | High | **NOT PRESENT:** no signed-message encoding or domain-separation construction was found. Length-prefixing, separation of header fields, algorithm/version identifiers, and signature-length checks are all unverified. | Absence confirmed; substitution exploitability **UNVERIFIED** | None | None; no message encoder exists for domain-separation tests |
| OTA-05 | OTA regression tests | Medium | **NOT PRESENT:** no OTA signature, malformed-image, unsigned-image, replay, or rollback tests were found. There is no passing-test evidence for any OTA security property. | Confirmed from the supplied tree | None; documentation only | No test names exist to report |

## Required adversarial cases

The following requested cases remain **UNVERIFIED / NOT PRESENT**, not passed:

- invalid signature and valid signature over the wrong message;
- wrong public key and empty public key;
- all-zero and all-`0xFF` signatures;
- signature length mismatch;
- missing length prefixes or message domain separation;
- duplicate/reused nonce or key material, where applicable to the selected
  signature construction;
- an unsigned image bypassing verification;
- replay of an older but validly signed image;
- version rollback and downgrade;
- missing freshness or persistent monotonic-counter enforcement;
- truncated, oversized, zero-length, and inconsistent-length image headers;
- fail-closed behaviour on every parse and verification error.

Adding tests backed only by a mock signature function would test newly invented
scaffolding, not ML-DSA or a pre-existing FusionOS OTA path. Such tests would
not provide evidence for the missing implementation and were therefore not
substituted for the requested accepted/rejected signature tests.

## Gaps / not covered

- No real ML-DSA implementation, parameter set, public-key encoding, signature
  encoding, or known-answer vectors were available to review.
- No update installation entry point was available to determine whether unsigned
  images are reachable through another mechanism.
- No persistent storage format or boot-flow integration was available to assess
  rollback-counter atomicity, reset behaviour, or downgrade recovery.
- No third-party updater, bootloader, or external verification component outside
  the supplied tree was assessed. Its existence or absence is **UNVERIFIED**.
- No source code was changed and no Rust unit tests were added; the only change
  is this audit report.
- No shell or local Rust build/test environment was available. `cargo test`,
  `make web`, and `make rv64-sim` were **not run** as part of this audit, and no
  local or CI pass is claimed. CI results remain **UNVERIFIED**.

A future implementation needs review and executable tests before any OTA
security property can be claimed. At minimum it must use a real ML-DSA
construction with explicit domain separation, reject every parse/verification
error, require signatures on every installation path, bind the image version and
metadata into the signed message, and enforce a persistently monotonic
anti-rollback counter before installation.