# chrono → jiff: finish the migration in asteria (RUSTSEC-2026-0543)

Issue: sapphire-turtle/asteria#79. Date: 2026-12-14. Status: design, no implementation yet.

## Background

RUSTSEC-2026-0543 declares chrono unmaintained. It is not a vulnerability and no
version fixes it, so the only remedy is migrating off chrono. The advisory
recommends jiff or time; asteria already standardised on jiff
(`jiff = "1"` in the workspace, used by common-core, common-client and
common-server).

Issue #79 was written when asteria's own crates still used chrono for the
evaluation queue's `at` timestamp. That is no longer true:

- `at` is a plain `String` on the wire (RFC 3339, UTC, milliseconds) in
  `asteria-common-api` (`ops.rs`, `organize.rs`), and the server parses it
  with `jiff::ZonedDateTime` (`writer.rs`).
- Upstream migrations are done: corundum-framework#152 and alumina#44 are both
  closed.
- Remaining chrono in the dependency graph: the first-party crates still
  depend on it directly (`asteria-common-core`, `-server`, `-client` and
  `music-server`, via the workspace `chrono` dependency), plus **rawler 0.8**,
  pulled in transitively by `corundum-framework-image` (feature `raw`, RAW
  photo decoding), which asteria's root `Cargo.toml` depends on.

So the issue's third bullet — "when only external crates remain, rewrite the
deny.toml reason to say so" — is the whole remaining job, plus one decision.

## Current state of the deny entry

`deny.toml`:

```toml
{ id = "RUSTSEC-2026-0543", reason = "chrono is unmaintained, with no vulnerability. asteria-common-core, -server, -client and music-server use it for timestamps; moving to jiff is its own change. Drop when that lands." },
```

The reason is now stale: it names four first-party crates that no longer use
chrono. The ignore itself is still load-bearing — `cargo deny check` fails on
an unused ignore only when the advisory is no longer detected, and chrono is
still detected via rawler.

## Design decisions

### D1. Keep the ignore, rewrite the reason

The ignore stays (rawler still pulls chrono), but the reason is rewritten to
name the real remaining source:

```toml
{ id = "RUSTSEC-2026-0543", reason = "chrono is unmaintained, with no vulnerability. All first-party crates moved to jiff (issue #79); the only remaining source is rawler 0.8 via corundum-framework-image's `raw` feature. Drop when rawler moves off chrono." },
```

Rationale: an ignore whose reason lies is worse than none — the next reader
will look for chrono in the first-party crates, find none, and wonder. The
reason must point at the one crate that still pulls it.

### D2. Do not bump corundum-framework-image yet

`corundum-framework-image` 0.13.2 still carries `raw` → rawler 0.8 → chrono.
Whether its next release drops chrono depends on corundum-framework's own
image crate moving off rawler, which is outside this repo's control and
outside this issue. Bumping the dependency now would either be a no-op or drag
an unrelated upgrade into a chore PR. Instead: the deny reason names the
condition for dropping the ignore ("when rawler moves off chrono"), so the
entry stays honest until then.

### D3. No code change, no lock change

There is nothing to migrate in first-party code (D-background) and nothing to
bump (D2). The change is one `deny.toml` line. This keeps the PR reviewable
in one sitting and matches the issue's own fall-through branch.

### D4. Verification

- `cargo deny check` passes with the rewritten reason (the advisory is still
  detected, so the ignore remains used — no `unused-ignored-advisories`
  failure).
- `cargo build --workspace` and `cargo test --workspace` unchanged (no code
  moved).
- Grep sweep: no `chrono` in any first-party `Cargo.toml` or `.rs` (already
  true; the spec records it as a check, not a change).

## Open questions for Fumito

1. **Should the ignore be dropped proactively?** If corundum-framework's image
   crate is about to release a chrono-free version, the cleaner end state is
   to bump and drop the ignore in one PR. If not, D1/D2 stand. (Judgment call;
   default is D1/D2.)
2. **Issue closure**: when this lands, #79's remaining bullets are done. Close
   it with a pointer to the deny reason, or leave it open until rawler moves?
   (Default: close with a pointer.)

## Deliverable

This spec only. Implementation (the one-line deny.toml rewrite, plus optional
bump per D1's open question) proceeds after approval, on branch
`maintain/asteria-chrono-jiff`.