## Summary

- `kagi usage` only recognized English and Norwegian billing labels (`AI usage (USD)`, `Next renewal is`, `Date`/`Searches`/`AI Cost`). With the Kagi interface set to another language (here Simplified Chinese) every field came back empty and the command failed with "Kagi billing page did not contain recognized usage details; the page layout may have changed", even though the page layout had not changed.
- When no known label matches, parsing now falls back to the page's language-independent markup:
  - AI cost from the `.billing_box_count_num` box that holds `$used/limit` (Starter count boxes like `3/300` and a bare `$0.07` balance are not mistaken for it)
  - renewal date from the date inside `.billing_box_footer`
  - the daily usage table, read in Kagi's fixed date / searches / AI cost column order when its titles are translated
- Label-based parsing is unchanged and still takes precedence, so English and Norwegian output is identical.

## Verification

- [x] `cargo fmt --check`
- [x] `cargo clippy --all-targets --all-features -- -D warnings`
- [x] `cargo test -q` (374 tests pass; 3 new regression tests in `src/usage.rs`, one mirroring the live Simplified Chinese billing page)
- [x] Live check with a Simplified Chinese account: before, `kagi usage` exited with the parse error above; after, `kagi usage --format pretty` prints plan, AI cost and next renewal.

## Docs

- [ ] README updated if user-facing behavior changed (not needed: documented behavior is unchanged, the command simply works in more languages)
- [x] CHANGELOG updated for notable user-facing changes

## Auth / Secrets

- [x] No tokens, cookies, or local config secrets were committed
- [x] Any live verification steps are documented without exposing credentials

## AI assistance disclosure

- agent_name: Claude Code
- agent_version: 2.1.332
- model_used: claude-opus-5-5 (Claude Opus 5.5)
- human_testing: Ran `cargo test -q` (374 passed) and `./target/release/kagi usage --format pretty` against my own zh-CN account; the command printed plan, AI cost and next renewal instead of the previous parse error. Also confirmed `cargo fmt --check` and `cargo clippy -D warnings` are clean on this branch.
- contribution_summary: Fall back to language-independent billing markup so `kagi usage` works for non-English Kagi accounts, with regression tests.
