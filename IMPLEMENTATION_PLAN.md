# Complete Threadlane & Workflow Engine Production Polish

Fix all reported bugs, resolve compiler issues on Windows, and upgrade the workflow editor to a full n8n-style visual DAG experience.

## User Review Required

> [!IMPORTANT]
> - **Pen Logo Action**: In addition to the context menu, we are adding a direct Pen icon button (`IconName::Pencil`) onto assistant messages and reasoning blocks so the user can edit reasoning/output with a single click, as originally designed.
> - **Close/Quit Controls**: Adding two convenient exit points: (1) in the top-right toolbar next to the existing panels (`app-close-btn`), and (2) in the Settings navigation rail footer under "Back" (`quit-app-btn`).
> - **Replace vs Append in Transcripts**: The bug where "editing it changes it back" occurred because `read_transcript_page` ignored `SurfaceOperation::Replace` and loaded old `Append` entries. We are updating `crates/threadlane-runtime/src/harness/jsonl.rs` to track replaced ranges and return the edited message.

---

## Proposed Changes

### 1. Provider Connection Live Verification & UI Feedback

#### [MODIFY] [crates/threadlane-gpui/src/services/provider_auth.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-gpui/src/services/provider_auth.rs)
- Keep and finalize the live Google Antigravity test: fetches available models via `fetch_available_models(&token).await` and reports live status: `"Google Antigravity is live (email, N models)"`.
- Update `test_openai_connection` to also perform live verification when credentials are present (`try_fetch_available_models`) instead of only returning a static string.

#### [MODIFY] [crates/threadlane-gpui/src/screens/settings/view.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-gpui/src/screens/settings/view.rs)
- In `render_provider_connection`: When clicking "Test", immediately update `this.auth_message` to `"Testing Google Antigravity connection..."` (or OpenAI) with `AuthStatusKind::Info` and trigger `cx.notify()`, giving instantaneous visual feedback.
- In `render_navigation` footer: Add a "Quit Threadlane" / "Close App" button with `IconName::Close` that executes `cx.quit()`.

---

### 2. Close / Quit Button in Workspace Header

#### [MODIFY] [crates/threadlane-gpui/src/screens/workspace/view.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-gpui/src/screens/workspace/view.rs)
- In the top-right control cluster (lines 2117-2155), add a `quit-app-btn` button with `IconName::Close` and tooltip `"Close Threadlane"` positioned at the top right, which invokes `cx.quit()`.

---

### 3. Transcript Replacement Persistence ("editing it changes it back")

#### [MODIFY] [crates/threadlane-runtime/src/harness/jsonl.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-runtime/src/harness/jsonl.rs)
- In `read_transcript_page` and `transcript_items`:
  - When scanning backwards from the end of the JSONL session file, track `replaced_seq_ranges: Vec<(u64, u64)>`.
  - When an entry with `SurfaceOperation::Replace { start_seq, end_seq, .. }` is encountered:
    1. Record `(start_seq, end_seq)` in `replaced_seq_ranges`.
    2. Emit the replacement message as `TranscriptItem::Message(entry.message)`.
  - When any entry is encountered whose `seq` falls within any `replaced_seq_ranges`, skip it so the superseded unedited message is not emitted.
  - This ensures session projection and transcript hydration preserve the edited message across app restarts, session switches, and background re-projections.

---

### 4. Pen Logo & Message/Reasoning Editing ("can't click button" & direct pen logo)

#### [MODIFY] [crates/threadlane-gpui/src/screens/chat/view.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-gpui/src/screens/chat/view.rs)
- Fix `open_pen_edit`: Remove `if self.pen_edit.is_some() { return; }` lockout so opening a pen edit for another message or retrying always succeeds.
- Fix `apply_pen_edit`: If `edited.trim().is_empty() || edited == original`, dismiss the modal (`self.pen_edit = None; cx.notify(); return;`) so state is never stuck.
- Add visible **Pen Logo Button** (`IconName::Pencil`):
  - On the assistant message action bar (visible on hover / active).
  - On the reasoning block ("Thought process" header), allowing the user to edit either the AI's reasoning or the final output directly by clicking the pen logo.
- When opening pen edit for reasoning, pre-populate with `reasoning_content` and update the reasoning block upon save.

#### [MODIFY] [crates/threadlane-session/src/coding_agent/harness.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-session/src/coding_agent/harness.rs)
- In `rewrite_assistant_branch`: Harden the target search so it correctly finds the target assistant entry even if multiple turns or reasoning blocks are present.

---

### 5. Performance Optimization ("sometimes it slows down")

#### [MODIFY] [crates/threadlane-gpui/src/services/watcher.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-gpui/src/services/watcher.rs)
- Ensure the background workspace file watcher uses proper event debouncing without spinning CPU in sleep loops.

#### [MODIFY] [crates/threadlane-gpui/src/screens/workspace/view.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-gpui/src/screens/workspace/view.rs)
- Optimize the workspace event pump: avoid redundant `compute_full_session_projection` calls when only git status or superficial focus changes occur.

---

### 6. Fix Windows Benchmark Build

#### [MODIFY] [crates/threadlane-benchmarks/src/bin/mcp.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-benchmarks/src/bin/mcp.rs)
- Replace `#![cfg(unix)]` with `#[cfg(unix)]` around unix-specific items and add a fallback `#[cfg(not(unix))] fn main() {}` so `cargo check --workspace` and tests compile cleanly on Windows.

---

### 7. Rich n8n-Style Workflow Editor ("make it like n8n")

#### [MODIFY] [crates/threadlane-gpui/src/screens/workflows/view.rs](file:///c:/Users/quaxi/Desktop/projects/orchestron/crates/threadlane-gpui/src/screens/workflows/view.rs)
Transform `WorkflowsView` into a full n8n-style visual node graph:
1. **Canvas Grid**: Dot-grid background with pan and zoom controls (+, -, reset, fit).
2. **n8n Node Cards**:
   - Header with color-coded type badges and icons (Trigger, LLM Call, If/Else, Shell, HTTP, Pause Agent, Resume Agent, Security Gate).
   - Left input connection pin and right output connection pin.
   - Live execution status badge with glowing animation when running.
   - Node summary display (preview of prompt, command, or condition).
3. **Connecting Wires**:
   - Draw visual connection curves/lines connecting source node outputs to target node inputs based on the DAG dependencies.
4. **Interactive Node Inspector (Sidebar/Drawer)**:
   - Selecting a node opens its property inspector showing inputs, parameters, and settings.
5. **Node Palette / Catalog ("+ Add Node")**:
   - Modal/drawer to pick and insert nodes from the catalog into the workflow.
6. **Workflow Management Toolbar**:
   - Create new workflow, Duplicate, Delete, Run, and Super Mode toggle with security indicators.

---

### 8. Documentation: Full README.md Rewrite

#### [MODIFY] [README.md](file:///c:/Users/quaxi/Desktop/projects/orchestron/README.md)
- Complete rewrite representing Threadlane / Orchestron as the native GPUI desktop AI operating system:
  - Architecture: Rust + GPUI GPU-accelerated interface + Tokio concurrency engine.
  - Multi-provider support (Google Antigravity OAuth PKCE, OpenAI / ChatGPT Codex, ACP external agents).
  - n8n-Style Workflow Engine: DAG executor, text triggers, prompt/tool/output boundary interception, side AI editing.
  - Security Architecture: Super-mode guardrails, dangerous command classification, immutable SHA-256 audit ledger.
  - Pen-Edit & Cognition Modification: Mid-flight thought and output rewriting with durable harness branching.
  - Developer guide, test suite validation, build instructions.

---

## Verification Plan

### Automated Tests
1. `RUSTUP_TOOLCHAIN=stable cargo check --workspace` — ensure all crates compile with zero errors on Windows.
2. `RUSTUP_TOOLCHAIN=stable cargo nextest run -p threadlane-workflows` — verify 20/20 workflow engine tests pass.
3. `RUSTUP_TOOLCHAIN=stable cargo nextest run -p threadlane-runtime -E 'test(jsonl)'` — verify transcript replace and paging tests.
4. `RUSTUP_TOOLCHAIN=stable cargo check -p threadlane-gpui` — verify GPUI UI builds cleanly.
5. `git diff --check` — ensure clean whitespace.

### Manual Verification
1. Verify the Google Antigravity "Test" button displays live status and model counts.
2. Verify the Close button exits the application via `cx.quit()`.
3. Verify clicking the Pen logo opens the edit modal, saves edits, and edits persist without reverting.
4. Verify editing the second message works properly.
5. Inspect the n8n-style workflow canvas with nodes, pins, wires, and node palette.
