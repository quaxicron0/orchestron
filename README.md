# Threadlane

A native desktop AI operating system built with GPUI — GPU-accelerated streaming chat, durable agent sessions, multi-provider model routing, and an n8n-style visual workflow engine that can watch, gate, and rewrite agent execution in real time.

Threadlane runs entirely on your machine: your code never leaves the workspace except through model API calls you configure, and every action the agent takes is durably journaled to a canonical JSONL transcript you own.

---

## Highlights

| Capability | What it gives you |
| --- | --- |
| **Native GPUI desktop app** | GPU-rendered streaming markdown, syntax-highlighted diffs, tool-activity widgets, reasoning dropdowns, image attachments, split panes, and keyboard-first navigation. |
| **Durable agent harness** | Every turn persists as intent-first records (`OperationStarted` → `StepAttempt` → tool lifecycle → results) in a canonical session JSONL, so crashes, restarts, and branch edits recover safely. |
| **n8n-style visual workflow editor** | Pan/zoom dot-grid canvas, color-coded node cards with input/output pins and orthogonal wires, a node palette, a property inspector, and a management toolbar (new / duplicate / delete / run / super mode). |
| **Multi-provider routing** | Google Antigravity (`antigravity/`), OpenAI / Codex subscription (`/model` + PKCE device login), OpenCode (`opencode-go/`), and external ACP agents (`acp/`) behind one picker. |
| **Live provider verification** | One-click connection tests that hit the real provider APIs and report live model counts — not just local credential checks. |
| **External ACP agents** | Run third-party Agent Client Protocol agents (Claude Code, Gemini CLI, …) as subprocesses with full streaming, permission, and config-option support. |
| **Pen-edit & cognition modification** | Click the pen icon on any assistant message or reasoning block to rewrite output or thought mid-flight; edits durably fork the conversation and survive restarts. |
| **Model-managed plans** | Session-scoped todo plans persisted as `session_plan` records and rendered above the composer. |
| **Subagents & background tasks** | Parallel sibling lanes with peer messaging (`hub send`/`read`/`revive`/`wait`), plus `/task` background supervisor jobs. |
| **Integrated git & GitHub** | Status/diff/commit, worktree sessions, PR review tracking, and issue-to-worktree automation with isolated checkouts. |
| **Sandboxed WASI extensions** | Web search, DAP debugging, LSP, and custom tools compiled to `wasm32-wasip1` behind a capability broker. |
| **MCP support** | Long-lived Model Context Protocol connections with per-session locks and automatic reconnection. |
| **Precision editing** | Drift-proof `line:hash` anchor edits (`threadlane-hashline`) so concurrent multi-turn refactors never apply to the wrong line. |
| **Security layer** | Permission gates, workflow approval flow, dangerous-command classification, and a tamper-evident hash-chained audit ledger. |

---

## The Workflow Engine

`crates/threadlane-workflows` is a parallel DAG engine for automating and policing agent sessions, exposed through the **Workflows** tab.

### What workflows can do

- **Run in parallel.** Multiple user workflows execute concurrently on tokio tasks over a shared DAG executor with a global state bus (`DashMap`) for cross-run data exchange.
- **Trigger automatically.** Fire from a button in the Workflows tab, on chat/session events, or on text patterns detected **mid-stream** while the model is still generating.
- **Intercept the main agent.** The runtime stays workflow-agnostic: `TurnBoundaryGate` hooks in `threadlane-runtime` let a workflow pause execution (`AgentPausedByWorkflow`), inspect or rewrite pending reasoning/output, and resume the run. Gates run before each provider request, on each streamed chunk, and at assistant-message/tool boundaries.
- **Spawn their own AI steps.** Workflow nodes include agent steps with specific tasks, `if` conditions, and command execution — full n8n-style node graphs. The main agent itself can create and run workflows through the `create_workflow`, `run_workflow`, and `agent_spawn` tools.
- **Edit messages via the Side AI.** Click the pen icon on any chat message or reasoning block to have a side AI rewrite it (or edit it yourself). Edits durably fork the conversation: a `Replace` record truncates the branch at the edit point and the rewrite becomes the new continuation — and the transcript projection preserves the edit across restarts, session switches, and background re-projection.

### The visual editor

The Workflows tab is a full visual DAG experience:

- **Canvas grid** — dot-grid background with pan buttons and zoom controls (+, −, 1:1 reset, fit).
- **Node cards** — color-coded type badges and icons per category (AI, Gate, Action, Data, State, Input), input/output connection pins, a live spinner + glow while executing, and a one-line preview of the node's prompt, command, URL, or condition.
- **Wires** — orthogonal connection segments from source outputs to target inputs, with branch labels (e.g. `true`/`false`) where a node fans out.
- **Inspector** — click any node to open its property panel: parameters, incoming/outgoing wires, and node deletion.
- **Palette** — "+ Add Node" opens the catalog (16 built-in kinds); inserts wire themselves after the inspected node with working default parameters.
- **Toolbar** — create, duplicate, delete, and run workflows, plus the super-mode toggle. The JSON editor remains for raw definition authoring.

### Security model

Everything runs unsandboxed on the host, so workflow actions are gated:

- **Approval gate** — node executions touching the host require an explicit decision through the session permission flow; unattended callers default to denial.
- **Super mode** — an explicit opt-in bypass in the Workflows toolbar. Every bypassed decision is still recorded with `super_mode: true`.
- **Audit ledger** — all agent and workflow actions append to `<project>/.threadlane/audit/ledger.jsonl`, a SHA-256 `seq`/`prev`/`hash` chain. `AuditLedger::verify` reports the first tampered record.
- **Dangerous-command classification** — high-risk shell commands are flagged before execution and always require approval.

---

## Providers & Connection Health

The Providers settings page covers ChatGPT/OpenAI, Google Antigravity, OpenCode, GitHub, and GitLab:

- **Live verification** — the "Test" button immediately shows a *"Testing … connection…"* status, then performs a real API round-trip (resolving a fresh Antigravity token when needed) and reports `"… is live (account, N models)"` with the actual advertised model count. Failures say what to do next (re-sign-in, key permissions, Code Assist access).
- **Model catalog** — curated registry seeds merged additively with live provider listings (5-minute TTL, stale-served on failure; an empty fetch never wipes the picker). Unsupported reasoning efforts normalize to the model default.
- **Quit controls** — close the app from the workspace header (`Close Threadlane`) or the Settings rail footer (`Quit Threadlane`).

---

## Performance Notes

- **Workspace watcher** — the background file watcher parks on a blocking receive with event debouncing (no CPU spin while idle) and coalesces bursts into single notifications, classifying git-only vs. file changes.
- **Workspace event pump** — git, updater, session, and model signals are batched per cycle; superficial wakes (focus changes, bare notifies) skip the model round-trip entirely, so no session re-projection or redraw churn happens for git-only traffic.
- **Incremental durability** — JSONL appends run a pure guard + commit against live reduction state (no history clone, no full re-reduce). Transcript pages scan backward in bounded turn-aligned chunks with cursor pagination.
- **Loop guardrails** — identical pure-read calls are served from a per-turn repetition cache; `LoopDetector` ends runs trapped in identical-call, ping-pong, or same-error cycles with a terminal message and a trajectory badge.

---

## Quick Start

### Prerequisites

- **Rust 1.95+** (pinned via `rust-toolchain.toml`; `rustup toolchain install 1.95.0`).
- WebAssembly target: `rustup target add wasm32-wasip1`.
- Native C toolchain: Xcode Command Line Tools (macOS), `build-essential` (Ubuntu), or Visual Studio Build Tools (Windows).

### Build & run

```bash
# Fast desktop-app check
cargo check -p threadlane-gpui

# Run the native GPUI desktop application
cargo run -p threadlane-gpui

# Build and deploy bundled WASI extensions into .threadlane/
./scripts/build_extensions.sh
```

### Tests

```bash
# Focused crate tests (cargo-nextest; install with `cargo install cargo-nextest`)
cargo nextest run -p threadlane-workflows

# Full workspace unit + integration suites
cargo nextest run --workspace

# Doctests (nextest does not run them)
cargo test --workspace --doc
```

### Logging & diagnostics

```bash
# Default info logging
RUST_LOG=info cargo run -p threadlane-gpui

# Harness events, revision bumps, UI state
RUST_LOG=threadlane=debug cargo run -p threadlane-gpui

# Deep trace of agent execution loops & harness records
RUST_LOG=threadlane=trace cargo run -p threadlane-gpui

# GPUI frame-time overlay (current, slowest 1%/10%, max, frame count)
THREADLANE_GPUI_PROFILE=1 cargo run -p threadlane-gpui

# Open the computer-use mirror on the main display at launch
THREADLANE_MIRROR_DEBUG=1 cargo run -p threadlane-gpui
```

> Updating is intentionally restricted to a packaged `.app` bundle; `cargo run` can check and download but not install.

---

## Slash Commands

| Command | Description |
| --- | --- |
| `/model` | Inspect or switch the active model / ACP agent. |
| `/compact` | Compact the active context window while preserving session summaries. |
| `/session` | View active session details, token usage, and lane stats. |
| `/name` | Rename the current session. |
| `/tree` | Navigate branching conversation history. |
| `/fork` | Fork the conversation into a new independent branch. |
| `/clone` | Clone the current session tree. |
| `/skill` | Manually load and activate a discovered skill. |
| `/task` | Launch an autonomous background supervisor task. |
| `/quit` | Exit the application. |

Workflow controls (new / duplicate / delete / run, super-mode toggle, run history, node palette, inspector) live in the **Workflows** tab; message rewriting lives behind the pen icon on chat messages and reasoning blocks. Discovered skills and WASI extension commands are indexed into slash completion automatically.

---

## Repository Map

| Crate | Responsibility |
| --- | --- |
| `threadlane-gpui` | Native GPUI desktop application, views, PTY terminal, UI event loops. |
| `threadlane-session` | Coding-agent orchestration, `CodingSessionHarness`, supervisor, subagents, ACP engine, workflow host binding. |
| `threadlane-runtime` | Agent loop, `AgentHarness` V2 state machine, multi-lane reducer, tool dispatch, workflow boundary gates. |
| `threadlane-workflows` | Parallel DAG workflow engine, trigger hub, approval gate, hash-chained audit ledger. |
| `threadlane-provider` | Multi-provider routing (Antigravity, OpenAI/Codex, OpenCode) and streaming translation. |
| `threadlane-protocol` | Shared wire contract types (daemon schemas, browser bridge, live-frame feed). |
| `threadlane-tools` | Workspace-contained file tools, search, process execution, workspace path guards. |
| `threadlane-hashline` | `line:hash` anchor calculation and drift-proof text editing. |
| `threadlane-mcp` | Long-lived MCP JSON-RPC client and tool executor. |
| `threadlane-acp` | Standalone Agent Client Protocol (framing, connection, sandboxed probe client). |
| `threadlane-project` | Canonical attached-project registry (`~/.threadlane/projects.json`). |
| `threadlane-prompt` | System-prompt construction shared across surfaces. |
| `threadlane-skills` | SKILL.md discovery, YAML frontmatter parsing, per-project enable/disable. |
| `threadlane-computer` | Native computer-use tools (macOS window listing, screenshots, input) behind an approval trait. |
| `threadlane-wasi` | WebAssembly runtime and `threadlane_host` capability broker. |
| `threadlane-git` | Git status/branch/diff, worktrees, PR review feedback, GitHub issue automation. |
| `threadlane-auth` | Trait-based credential storage and OAuth PKCE device flows. |
| `threadlane-updater` | Signed update discovery, verified bundle downloads, packaged-app relaunch. |

---

## Architecture in Brief

- **One canonical transcript per session.** Harness V2 records and legacy chat records coexist in a single JSONL; incremental appends run a pure guard then a commit against live state (no full re-reduce per append). Pen-edit `Replace` records prune the superseded range in both the model projection and the transcript view.
- **Provider-neutral core.** Provider clients translate requests and streams into the shared `StreamEvent`/`ToolCall`/`ProviderUsage` contract, so tool execution, hooks, compaction, persistence, and rendering are written once.
- **Model availability is data-driven.** Models ship via `resources/models.json`, `THREADLANE_MODELS_JSON`, or per-project overrides, merged additively with live provider catalogs (5-minute TTL, stale-on-error, never wiped by an empty fetch).
- **Loop guardrails are enforcement, not guidelines.** Identical pure-read calls are served from a per-turn repetition cache with steering notes; `LoopDetector` ends runs trapped in identical-call, ping-pong, or same-error cycles with a terminal assistant message and a trajectory badge.
- **Everything is journaled.** Prompts, provider attempts, permissions, subagent lanes, and compaction checkpoints land in the canonical file before provider/tool work starts, and the UI reconciles from that file — never from in-memory state.

---

## Packaging & Releases

```bash
# Install packaging toolchain (macOS)
cargo install tauri-cli  # or follow packaging/README

# Package release binary
cargo build --release -p threadlane-gpui
```

Releases are automated with Release Please: use Conventional Commit subjects (`feat`, `fix`, `perf`, `refactor`, `build`, `ci`, `chore`, `revert`) so versions and changelogs generate correctly. Release builds use `--locked`, so any `Cargo.toml` version change must include its `Cargo.lock` entry.

---

## License

See [LICENSE](LICENSE).
