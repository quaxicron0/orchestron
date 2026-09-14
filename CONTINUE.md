# CONTINUE.md — handoff for the next agent

> **Status update (latest):** the previous agent session completed most of the
> work below. `threadlane-git`, `threadlane-tools`, `threadlane-runtime`,
> `threadlane-session`, and `threadlane-workflows` are all green; most GPUI
> failures were fixed in source. The remaining work is now tracked in
> **[IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md)** — read that file for the
> current production-polish plan (provider live verification, quit buttons,
> transcript Replace persistence, pen-logo editing, performance, and the full
> n8n-style visual workflow editor). Items already applied from that plan:
> `crates/threadlane-benchmarks/src/bin/mcp.rs` (Windows benchmark build) and
> `crates/threadlane-gpui/src/services/provider_auth.rs` (live OpenAI and
> Antigravity connection tests).

---

## Task (user request, verbatim intent)
1. **Fix all test failures** across the workspace (the ~20 pre-existing Windows-environment failures).
2. **Fully rewrite README.md** (not just patch it — a full rewrite reflecting the current project: Threadlane/Orchestron, GPUI desktop AI agent app with the new n8n-style workflow engine).
3. **Execute IMPLEMENTATION_PLAN.md** — production polish + n8n-style visual workflow editor.

## Current state (verified before this handoff)

### Test status
| Crate | Status |
|---|---|
| threadlane-workflows | ✅ 20/20 |
| threadlane-git | ✅ 46/46 (fixed this session) |
| threadlane-tools | ✅ 54 pass, 1 ignored (fixed) |
| threadlane-runtime | ✅ 163/163 (fixed) |
| threadlane-session | ✅ 154/154 (fixed) |
| **threadlane-gpui** | ⚠️ 2 of 9 failures fixed in **source**, but **not yet re-verified** — see below |

### Fixes already made (all on disk, uncommitted)
1. `threadlane-git/src/github.rs` — `validate_review_path` uses `has_root()` instead of `is_absolute()` so rooted paths like `/absolute.rs` are rejected on Windows.
2. `threadlane-git/src/tests.rs` — repos set `core.autocrlf=false` for byte-exact round-trips; pipe-branch test skipped on Windows (NTFS forbids `|` in ref files); added `canonicalized_no_prefix()` helper stripping the `\\?\` extended-length prefix.
3. `threadlane-tools/src/repo_map.rs` — repo-map paths normalized to forward slashes.
4. `threadlane-tools/src/workspace.rs` — fuzzy-resolve notices/suggestions normalized to forward slashes; `validate_cwd_in_workspace` uses `has_root()` and denies unresolvable rooted paths (`/tmp` on Windows) with "Access denied".
5. `threadlane-tools/src/dispatch.rs` — added `exit_status_text()` + `exit_status_text_format()` (platform-stable "exit status: N" instead of Windows' "exit code: N"); read_file snapshot paths use forward slashes.
6. `threadlane-tools/src/lib.rs` — re-exports the new helpers.
7. `threadlane-runtime/src/tool_executor.rs` — test asserts via `exit_status_text_format(9)`.
8. `threadlane-runtime/src/tool_dispatcher.rs` — `sequential_tool_panic_records_completion` test sets `tool_execution_mode = Sequential` explicitly (dispatcher defaults to Parallel after upstream refactor); **real bug fixed**: the sequential panic-recovery path now invokes the completion recorder (a panic is a completion).
9. `threadlane-runtime/src/turn_driver.rs` — workflow-denial `AgentToolResult` initializer gains `images: Vec::new()` (upstream added the field).
10. `threadlane-session/src/coding_agent/harness.rs` — context-snapshot relative paths use forward slashes.
11. `threadlane-session/src/browser.rs`, `computer.rs`, `coding_agent/runtime.rs` — test `CodingAgentOptions` initializers gain `workflow_host: None`.
12. `threadlane-gpui/src/screens/chat/markdown.rs` — `classify_chat_link` normalizes `ProjectFile` paths to forward slashes (**fixes 2 of the 9 GPUI failures: `chat_link_*` tests**).

### ⚠️ IMMEDIATE NEXT STEP — verify GPUI fixes
`cargo test -p threadlane-gpui --lib` **times out at 600s during build** (linking the huge test binary on Windows is slow; the cargo process got killed by the timeout each time — no hang in tests themselves; the previously built test exe ran 187 tests in 31s).

Workaround that worked: build once with a long enough timeout, or run the already-built test binary directly:
```
./target/debug/deps/threadlane_gpui-fff84d8a6b1e867a.exe
```
**But that exe is STALE** (built 18:47, before the markdown.rs fix). Rebuild required. Options:
- Run `cargo test -p threadlane-gpui --lib --no-run` with `timeout_seconds: -1` (wait indefinitely) or a very generous budget, then run the fresh exe directly with a name filter.
- The remaining 7 GPUI failures (not yet fixed, pre-existing Windows issues):
  - `screens::right_panel::view::tests::project_scan_is_bounded_and_skips_generated_roots` — expects `src/main.rs` child path; likely a forward-slash/path-separator assertion (view.rs:4934).
  - 6 in `state/app_state.rs` tests (`github_issue_survives_worktree_transcript_discovery`, `opening_a_file_targets_the_active_session_checkout`, `issue_work_session_persists_link_and_uses_isolated_worktree`, `issue_work_prompt_failure_rolls_back_artifacts_and_selection`, `startup_hydration_targets_existing_worktree_transcript`, `worktree_session_discovery_keeps_stub_until_local_transcript_exists`) — all assertion `left == right` failures around worktree/session paths; inspect each; likely `canonicalize()` adds `\\?\` prefix on Windows or path-separator mismatches. Test code lives in `crates/threadlane-gpui/src/state/tests/` (app_state.rs line ~4601, 5222, 5297, 5402, 5488, 5521).
  - Debug pattern that worked before: run the test exe with a name filter and `--nocapture`, read the `left`/`right` values, fix the **source** (not the test) when it's a real cross-platform path bug, otherwise make the test platform-aware.

### After tests are green
- `git diff --check` (whitespace), then **commit** (user has approved commits/pushes to this repo throughout): Conventional Commit, e.g. `fix: make test suite green on Windows` + footer `🤖 Generated with Codebuff / Co-Authored-By: Codebuff <noreply@codebuff.com>`. Push to `orchestron` remote (github.com/quaxicron0/orchestron, branch main). Do NOT push to `origin` (wheregmis/threadlane).
- Untracked `.freebuff/` dir exists — do not commit it.

### README rewrite (DONE — committed as 01a3b4f, updated as ad3869b)
The baseline rewrite is complete and pushed. Future plan work goes through
[IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md); update the README's
Workflows/Security sections when the visual node editor lands. Original fact
list (for the next README pass):
- Project: Threadlane (repo now also mirrored as quaxicron0/orchestron); native GPUI desktop AI coding agent; Rust 1.95+ (pinned in rust-toolchain.toml); macos-first but builds on Windows/Linux.
- Workspace crates (from upstream merge v0.1.16 + our additions): threadlane-gpui, threadlane-session, threadlane-runtime, threadlane-provider, threadlane-protocol, threadlane-tools, threadlane-hashline, threadlane-mcp, threadlane-acp, threadlane-project, threadlane-prompt, threadlane-skills, threadlane-wasi, threadlane-git, threadlane-auth, threadlane-computer, threadlane-updater, **threadlane-workflows** (ours).
- The **workflow engine** section (ours): parallel DAG workflows, global state bus, triggers (button / chat events / mid-stream text detection), agent interception via `TurnBoundaryGate` (pause/rewrite/resume at provider/tool/message boundaries, `AgentEvent::AgentPausedByWorkflow`), `create_workflow`/`run_workflow`/`agent_spawn` model tools, Side-AI pen-edit with durable fork-and-truncate, security: approval gate (deny-by-default), super-mode toggle, SHA-256 hash-chained audit ledger at `<project>/.threadlane/audit/ledger.jsonl`, dangerous-command classification.
- Multi-provider routing: `antigravity/`, `opencode-go/`, `acp/` prefixes, OpenAI/Codex PKCE.
- Slash commands table, Workflows tab controls, pen icon.
- Build/run: `cargo check -p threadlane-gpui`, `cargo run -p threadlane-gpui`, `cargo nextest run --workspace`, `./scripts/build_extensions.sh`.
- Keep the old README's Quick Start/Architecture sections' spirit but restructure: this is a full rewrite, not an append.

### Env notes
- Windows, Git Bash; use `RUSTUP_TOOLCHAIN=stable` env prefix on every cargo command (rust-toolchain.toml pins 1.95 which may not be installed).
- CRLF warnings from git are normal; `git diff --check` must stay clean.
- cargo test on gpui times out at the default 600s budget — use `timeout_seconds: -1` or run built exes directly.
