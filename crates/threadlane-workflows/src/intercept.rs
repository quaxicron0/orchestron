//! Agent interception surface: the boundary gates the main agent's turn
//! driver consults at each phase.
//!
//! Interception model ("boundaries + instant triggers"):
//! - **Text triggers** fire instantly mid-stream via [`TriggerHub`], but
//!   *enforcement* lands at boundaries: the next provider request, tool
//!   call, or message finalization.
//! - **Prompt boundary** ([`AgentInterceptor::before_provider_request`]):
//!   a workflow may pause the agent or mutate the request.
//! - **Tool boundary** ([`AgentInterceptor::before_tool`]): gate or deny a
//!   tool call (firewall / approval / scope).
//! - **Output boundary** ([`AgentInterceptor::finalize_output`]): a
//!   workflow may rewrite the assistant message before it is shown or
//!   persisted.

use crate::engine::WorkflowEngine;
use crate::security::gate::ApprovalMode;
use crate::state::StateBus;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock;

/// Why the agent is paused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseReason {
    pub workflow: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentGateState {
    Running,
    PausedByWorkflow(PauseReason),
}

/// What the turn driver should do at a boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum BoundaryDecision {
    /// Continue unchanged.
    Proceed,
    /// Continue with a mutated payload (prompt rewritten, output rewritten).
    Mutate(Value),
    /// Halt this turn; the agent is paused by a workflow.
    Pause(PauseReason),
    /// Deny a tool call with a model-visible message.
    DenyTool(String),
}

/// Shared interception state: implemented by the host agent so workflow
/// nodes can pause/resume the main agent.
pub struct AgentInterceptor {
    gate: RwLock<AgentGateState>,
    /// When true, the next `before_provider_request` returns `Pause`.
    pause_requested: AtomicBool,
    pending_pause: RwLock<Option<PauseReason>>,
    engine: Arc<WorkflowEngine>,
    state: StateBus,
}

impl AgentInterceptor {
    pub fn new(engine: Arc<WorkflowEngine>) -> Self {
        Self {
            gate: RwLock::new(AgentGateState::Running),
            pause_requested: AtomicBool::new(false),
            pending_pause: RwLock::new(None),
            engine,
            state: StateBus::new(),
        }
    }

    pub fn state_bus(&self) -> &StateBus {
        &self.state
    }

    pub async fn gate_state(&self) -> AgentGateState {
        self.gate.read().await.clone()
    }

    /// Called by the `pause_agent` workflow node.
    pub async fn request_pause(&self, workflow: &str, reason: &str) {
        *self.pending_pause.write().await = Some(PauseReason {
            workflow: workflow.to_string(),
            reason: reason.to_string(),
        });
        self.pause_requested.store(true, Ordering::SeqCst);
    }

    /// Called by the `resume_agent` node or a user resume action.
    pub async fn resume(&self) {
        self.pause_requested.store(false, Ordering::SeqCst);
        *self.pending_pause.write().await = None;
        *self.gate.write().await = AgentGateState::Running;
    }

    /// PROMPT BOUNDARY: consulted just before the provider request is sent.
    pub async fn before_provider_request(&self, prompt: &str) -> BoundaryDecision {
        if self.pause_requested.swap(false, Ordering::SeqCst) {
            let reason = self
                .pending_pause
                .read()
                .await
                .clone()
                .unwrap_or(PauseReason {
                    workflow: "unknown".into(),
                    reason: "paused by workflow".into(),
                });
            *self.gate.write().await = AgentGateState::PausedByWorkflow(reason.clone());
            return BoundaryDecision::Pause(reason);
        }
        // Workflows may rewrite the prompt via the state bus contract:
        // `__intercept_prompt` set by a set_state node in a triggered run.
        if let Some(rewrite) = self.state.get("__intercept_prompt") {
            self.state.remove("__intercept_prompt");
            if let Value::String(text) = rewrite {
                if !text.is_empty() && text != prompt {
                    return BoundaryDecision::Mutate(Value::String(text));
                }
            }
        }
        BoundaryDecision::Proceed
    }

    /// TOOL BOUNDARY: consulted before each tool execution.
    pub async fn before_tool(&self, tool: &str, arguments: &Value) -> BoundaryDecision {
        // Workflow tool firewall: a tool_call-triggered workflow that set
        // `__intercept_deny` denies matching tool calls with a message.
        if let Some(deny) = self.state.get("__intercept_deny") {
            if let Value::String(message) = deny {
                let _ = arguments;
                return BoundaryDecision::DenyTool(message.clone());
            }
        }
        // Fire tool_call-triggered workflows; their effects (pause, state)
        // apply at this or the next boundary.
        self.engine
            .trigger_hub()
            .fire_tool_call(tool, arguments.clone())
            .await;
        if self.pause_requested.load(Ordering::SeqCst) {
            let reason = self
                .pending_pause
                .read()
                .await
                .clone()
                .unwrap_or(PauseReason {
                    workflow: "unknown".into(),
                    reason: "paused by workflow".into(),
                });
            *self.gate.write().await = AgentGateState::PausedByWorkflow(reason.clone());
            return BoundaryDecision::Pause(reason);
        }
        BoundaryDecision::Proceed
    }

    /// OUTPUT BOUNDARY: consulted when the assistant message is complete.
    pub async fn finalize_output(&self, text: &str) -> BoundaryDecision {
        if let Some(rewrite) = self.state.get("__intercept_output") {
            self.state.remove("__intercept_output");
            if let Value::String(new_text) = rewrite {
                if !new_text.is_empty() && new_text != text {
                    return BoundaryDecision::Mutate(Value::String(new_text));
                }
            }
        }
        BoundaryDecision::Proceed
    }

    /// Manual workflow launch (button on the canvas).
    pub fn run_workflow(&self, id: &str, input: Value) {
        self.engine.trigger_hub().fire_manual(id, input);
    }

    /// Mid-stream feed from the token stream (instant triggers).
    pub async fn feed_stream_chunk(&self, chunk: &str) {
        self.engine.trigger_hub().feed_stream_chunk(chunk).await;
    }

    pub fn approval_mode(&self) -> ApprovalMode {
        self.engine.approval_mode()
    }

    /// Inject an interception instruction (used by the Side AI rewrite flow
    /// and by workflow set_state nodes through the bus contract).
    pub fn set_prompt_rewrite(&self, text: &str) {
        self.state
            .set("__intercept_prompt", json!(text));
    }

    pub fn set_output_rewrite(&self, text: &str) {
        self.state.set("__intercept_output", json!(text));
    }

    pub fn set_tool_deny(&self, message: &str) {
        self.state.set("__intercept_deny", json!(message));
    }

    pub fn clear_rewrites(&self) {
        self.state.remove("__intercept_prompt");
        self.state.remove("__intercept_output");
        self.state.remove("__intercept_deny");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::NodeServices;
    use crate::test_support::*;

    fn services() -> NodeServices {
        NodeServices {
            state: StateBus::new(),
            llm: Arc::new(NullLlm),
            agent: Arc::new(NullAgent),
            shell: Arc::new(NullShell),
            http: Arc::new(NullHttp),
            approval: Arc::new(NullApproval),
            agent_spawner: Arc::new(NullSpawner),
        }
    }

    #[tokio::test]
    async fn pause_request_halts_at_next_boundary() {
        let engine = Arc::new(WorkflowEngine::new(services()));
        let interceptor = AgentInterceptor::new(engine.clone());
        assert_eq!(
            interceptor.before_provider_request("hi").await,
            BoundaryDecision::Proceed
        );
        interceptor
            .request_pause("guard", "dangerous target detected")
            .await;
        match interceptor.before_provider_request("hi").await {
            BoundaryDecision::Pause(reason) => {
                assert_eq!(reason.workflow, "guard");
                assert_eq!(interceptor.gate_state().await, AgentGateState::PausedByWorkflow(reason));
            }
            other => panic!("expected pause, got {other:?}"),
        }
        interceptor.resume().await;
        assert_eq!(interceptor.gate_state().await, AgentGateState::Running);
    }

    #[tokio::test]
    async fn prompt_rewrite_mutates_once() {
        let engine = Arc::new(WorkflowEngine::new(services()));
        let interceptor = AgentInterceptor::new(engine);
        interceptor.set_prompt_rewrite("rewritten prompt");
        match interceptor.before_provider_request("original").await {
            BoundaryDecision::Mutate(value) => assert_eq!(value, json!("rewritten prompt")),
            other => panic!("expected mutate, got {other:?}"),
        }
        // Consumed exactly once.
        assert_eq!(
            interceptor.before_provider_request("original").await,
            BoundaryDecision::Proceed
        );
    }

    #[tokio::test]
    async fn tool_deny_blocks_tool_calls() {
        let engine = Arc::new(WorkflowEngine::new(services()));
        let interceptor = AgentInterceptor::new(engine);
        interceptor.set_tool_deny("blocked by security policy");
        match interceptor.before_tool("run_command", &json!({})).await {
            BoundaryDecision::DenyTool(message) => {
                assert_eq!(message, "blocked by security policy")
            }
            other => panic!("expected deny, got {other:?}"),
        }
    }
}
