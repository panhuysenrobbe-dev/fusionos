# Future-Phase Specification — Self-Improvement: Fix and Ship

## Status and boundary

This document records the FIX + SHIP half of the self-improvement loop.
`docs/telemetry.md` records DETECT + REPORT + TRIAGE. Nothing in this document
is implemented by this documentation-only change.

The full loop is:

**Detect → Report → Triage → Reproduce → Fix → Verify → Release → Monitor → Detect.**

Detect, Report, and Triage belong to `docs/telemetry.md`. Every triaged
signature, including its OS build ID, ranked severity, and reproduction steps,
enters the reproduction stage below before any fix is attempted.

## Reproduce: HQ test farm

HQ runs many fusionOS QEMU instances continuously. Test agents driven by
DeepSeek V4.1 Flash 1017 walk every application and flow using
`ui_tree::snapshot()` plus input injection.

Input injection **MUST reuse the existing Track B screen-action path**:
`screen_tap`, `screen_swipe`, and `screen_key`. There is no second input path.
No separate vision model is needed because fusionOS exposes its own UI tree.

An expected element that is missing, misplaced, or unresponsive is a bug.
Frames from `screen::capture()` are compared with golden screenshots to catch
visual regressions. Secure-surface and redaction rules remain in force.

Every triaged signature from telemetry receives an automated reproduction
script in the farm before any fix is attempted.

## Fix

DeepSeek proposes a patch as a pull request. The pull request includes the
reproduction script as a new regression test.

DeepSeek never commits directly to `main` and never merges its own pull
request.

## Verify: required release gates

All of the following gates are required:

1. Full QEMU CI passes.
2. The full regression suite passes.
3. The new reproduction test passes.
4. A security review of the diff is completed.
5. A named human engineer approves and signs the build.

A failed or incomplete gate blocks release. Neither an AI model nor an agent
may waive a gate.

## Signing

The release signing key is held offline by humans. No AI model, agent, or CI
job can access it.

## Release

Release uses a staged rollout: **1% → 10% → 100%**. A stage advances only
when crash, freeze, and lag signature rates are not worse than those of the
previous build.

## Monitor and automatic halt

Monitoring feeds back into detection. If a new signature spikes or existing
signature rates rise after a release, the rollout halts automatically and
affected devices are told to roll back.

## Device update mechanism

Devices use A/B system slots. The bootloader verifies the update signature
against HQ's public key before booting it.

A boot-success flag protects the active installation. If the new build fails
to boot or crash-loops N times, the device reverts to the previous slot on its
own.

Downloads happen on Wi-Fi while charging. The user can postpone installs.

## Hard rules

AI cannot:

- sign builds;
- push builds to devices;
- change release gates;
- change rollout thresholds; or
- disable redaction.

Humans own those switches.
