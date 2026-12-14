## [Unreleased]

## [0.25.2]

### Added

- MCP clients can request later web results with `page` on `kagi_search` using a subscriber session.

### Fixed

- MCP integration tests no longer hang when the CLI fills its output pipe while the test sends input.

## [0.25.1]

### Added

- The Homebrew formula installs bash, zsh, and fish completions.

### Changed

- Building or testing the CLI from source now requires Rust 1.95 or later.

## [0.25.0]

### Added

- Fetch later web search results with `kagi search --page 2` and a subscriber session.
- Assistant thread exports include saved thinking and tool calls in Markdown and JSON.

## [0.24.3]

### Fixed

- `kagi assistant` and `kagi ask-page` send the browser's `assistant_session` cookie when `KAGI_ASSISTANT_SESSION` is set, fixing HTTP 401 on Assistant sessions that require both cookies.

## [0.24.2]

### Fixed

- Documentation previews and browser checks now serve the static export, and demo images load without a Next.js image-optimization server.
- `kagi usage` works when the Kagi interface language is not English or Norwegian. AI cost, account balance, renewal date and the daily usage table are read from the billing page's markup when their translated labels are not recognized, instead of failing with "did not contain recognized usage details".

## [0.24.1]

### Fixed

- Read and export Assistant conversations through the current v2 turns API, preserving branch selection, pagination, citations and usage. HTML examples inside valid conversation JSON no longer produce a false expired-session error; request errors retain their HTTP status with bounded, session-redacted diagnostics.

### Changed

- Assistant JSON error output now classifies 403 responses as `configuration`, unexpected HTML in successful responses as `parse`, and server-error HTML as retryable `network` errors. Recognized signed-out pages remain `auth` errors. Scripts branching on `--error-format json` categories or retryability should account for these distinctions.

## [0.24.0]

### Added

- `kagi mail send` submits plain-text email through Kagi Mail's SMTP endpoint, with separate environment-only credentials and verified implicit TLS on port 465. `kagi mail smtp-check` verifies authentication without submitting mail.

## [0.23.0]

### Added

- Subscriber-only `search --images` and the read-only `kagi_image_search` MCP tool, returning original image URLs, source links, thumbnails, and dimensions with all existing output formats. Includes explicit filter validation and no paid API fallback.

### Fixed

- Patch the documentation site's Next.js and Zod dependencies to resolve newly reported critical/high audit findings without weakening the audit gate.

## [0.22.2]

### Fixed

- Updated documentation transitive dependencies and the Next.js PostCSS override to resolve high/moderate audit findings without upgrading the documentation framework.
- Updated certificate verification and root bundles to address RUSTSEC-2026-0382 and RUSTSEC-2026-0381; patched the event-listener thread-safety advisory RUSTSEC-2026-0221.
- Consolidated eight Rust dependency updates, the Next.js 15.5.27 documentation update, and three GitHub Actions updates (#213).

## [0.22.1]

### Fixed

- Documentation builds now apply the Fumadocs configuration correctly; all 40 documentation routes have deterministic browser coverage (#211).
- Updated quinn-proto and rustls to patched dependency versions (#211).

## [0.22.0]

### Added

- `kagi mcp --tools` and `--exclude-tools` select which tools are exposed; `KAGI_MCP_TOOLS` provides an environment allowlist. Hidden tools cannot be called, and mutating tools still require explicit opt-in (#201).
- Static Linux release binaries for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, with archives, bare binaries, and SHA-256 checksums (#200).

## [0.21.1]

### Fixed

- `kagi search` now extracts published dates from result cards instead of leaving them in snippets (#199).

## [0.21.0]

### Breaking

- `kagi assistant` and `kagi ask-page` JSON output no longer has `meta.version`, `meta.trace`, `message.reply_html`, or `message.trace_id`, because Kagi's v2 Assistant API returns markdown only. `message.id` is now the assistant turn id.
- `kagi assistant --assistant <built-in> --model <model>` is now an error, because built-in assistants always use their own model.
- `kagi search --format csv` and `kagi batch --format csv` gain a fourth column: the header is now `title,url,snippet,published`.

### Fixed

- `kagi assistant` and `kagi ask-page` work again after Kagi moved Assistant to its v2 API; prompts no longer fail with `HTTP 405 Method Not Allowed`.
- `kagi assistant --assistant` with a built-in assistant such as `Code` now selects it as a model, as the web app does.
- Assistant citation markers are rewritten to `[^1]`, `[^2]`, ... to match `references_markdown`.
- `kagi search` snippets no longer include Kagi's "Summarize" link text, and whitespace in snippets is collapsed.
- `kagi search` with a session token fills `published` with the result's date as `YYYY-MM-DDT00:00:00Z` and removes the date from the snippet. Relative dates such as "Yesterday" stay in the snippet and leave `published` as `null`.
- `pretty` and `markdown` output print `published` under the URL, `csv` adds the column, and `--template` accepts `{{published}}`, for API-key searches too.

## [0.20.1]

### Fixed

- `kagi lens list` and related lens commands now parse the current edit links in every account language (#185).
- `kagi usage` now supports plans without AI cost tracking and reads balance and renewal details from Norwegian billing pages (#186).

## [0.20.0]

### Added

- Search and read Kagi Mail with `kagi mail`: list mailboxes, search literal text or meaning, and read messages or full threads
- Sign in with `kagi mail login`, refresh saved credentials automatically, and keep mail accounts in separate profiles
- Choose JSON, compact JSON, TOON, or readable terminal output for mail commands

## [0.19.0]

### Added

- `summarize --filter` now streams one compact JSON record per input line (`{"input", "ok", ...}`) and reports an aggregate failure count instead of stopping at the first error, matching `extract --filter` (#178).
- Local history, site preferences, and response cache files are now protected by advisory file locks, and site preference updates run read-modify-write under one exclusive lock, so concurrent CLI processes can no longer interleave writes or lose updates (#176, #177).

### Fixed

- `fastgpt --web-search false` is now rejected client-side with an explanatory error because the upstream FastGPT API only supports web search grounding (#179).
- `--generate-completion <SHELL>` combined with a subcommand now exits with standard clap usage error code `2` instead of `1` (#180).
- Updated dependencies: clap 4.6.6, clap_complete 4.6.9, cliclack 0.5.6, futures-util 0.3.34, jsonc-parser 0.33.1, serde_json 1.0.151, thiserror 2.0.20, toml 1.1.5, actions/checkout 7.0.1.

## [0.18.1]

### Fixed

- `kagi usage` no longer rejects valid sessions with an authentication error and parses Kagi's current billing page layout, including the new "AI usage (USD)" cost box (#173).

## [0.18.0]

### Added

- `kagi mcp` now auto-negotiates the wire protocol per request: draft `2026-07-28` requests with `params._meta` metadata keep `server/discover` and cache hints, while requests without it — including `initialize`, `ping`, `tools/list`, and `tools/call` — are answered per the stable MCP specification.
- Added `kagi usage` (`kagi billing`) to report plan, AI cost used and limit, balance, renewal date, and daily calendar-month usage with session-token auth.

## [0.17.2]
