//! Turn boundary gate: optional interception at agent turn boundaries.
//!
//! The host (session crate) installs an implementation that consults the
//! workflow engine's [`AgentInterceptor`](threadlane_workflows) equivalent.
//! The runtime only knows this trait — no dependency inversion problems.

use serde_json::Value;

/// What a boundary gate decides at a turn boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum GateDecision {
    /// Continue unchanged.
    Proceed,
    /// Replace the prompt (before the provider request) or the assistant
    /// text (before persistence/display) with this text.
    Rewrite(String),
    /// Stop the turn loop with a model-visible user message (pause reason).
    Pause(String),
    /// Replace a tool result with this error text (tool denied).
    DenyTool(String),
}

/// Hook points on the agent turn loop. All default to `Proceed`.
#[async_trait::async_trait]
pub trait TurnBoundaryGate: Send + Sync {
    /// Called before each provider request with the last user message.
    async fn before_provider_request(&self, _prompt: &str) -> GateDecision {
        GateDecision::Proceed
    }

    /// Called with each streamed content chunk (instant text triggers).
    async fn on_stream_chunk(&self, _chunk: &str) {}

    /// Called when the assistant message is complete, before persistence.
    async fn on_assistant_message(&self, _text: &str) -> GateDecision {
        GateDecision::Proceed
    }

    /// Called before each tool executes; a deny replaces the tool result.
    async fn before_tool(&self, _tool: &str, _arguments: &Value) -> GateDecision {
        GateDecision::Proceed
    }

    /// Called when the turn loop ends normally.
    async fn on_turn_end(&self) {}
}
