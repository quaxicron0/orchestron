//! Node trait and execution context for workflow nodes.

use crate::dag::NodeSpec;
use crate::error::WorkflowResult;
use crate::state::StateBus;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

/// Payload carried on wires between nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct NodePayload {
    pub port: String,
    pub value: Value,
}

impl NodePayload {
    pub fn output(value: Value) -> Self {
        Self {
            port: "output".into(),
            value,
        }
    }

    pub fn on(port: impl Into<String>, value: Value) -> Self {
        Self {
            port: port.into(),
            value,
        }
    }
}

/// What happened when a node ran.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeOutcome {
    /// Emits these payloads to downstream nodes.
    Emit(Vec<NodePayload>),
    /// Emits nothing; downstream nodes waiting on this node still release.
    Complete,
}

impl NodeOutcome {
    pub fn output(value: Value) -> Self {
        NodeOutcome::Emit(vec![NodePayload::output(value)])
    }
}

/// Services a node can reach while running.
#[derive(Clone)]
pub struct NodeServices {
    /// Cross-workflow / cross-agent state bus.
    pub state: StateBus,
    /// Low-latency side model hook (implementation injected by the host).
    pub llm: Arc<dyn LlmInvoker>,
    /// Agent control surface: pause, resume, query state.
    pub agent: Arc<dyn AgentControl>,
    /// Host command gate: returns Err when the policy blocks execution.
    pub shell: Arc<dyn ShellGate>,
    /// Host HTTP invoker (keeps transport wiring in the host crate).
    pub http: Arc<dyn HttpInvoker>,
    /// Approval gate for human-in-the-loop decisions.
    pub approval: Arc<dyn ApprovalService>,
    /// Spawns isolated sub-agents via the canonical child-lane path.
    pub agent_spawner: Arc<dyn AgentSpawner>,
}

impl std::fmt::Debug for NodeServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeServices").finish_non_exhaustive()
    }
}

/// Minimal LLM invocation surface so `llm_call` nodes work against any provider.
#[async_trait]
pub trait LlmInvoker: Send + Sync {
    async fn invoke(&self, model: &str, system: &str, user: &str) -> Result<String, String>;
}

/// Pause / resume the main agent (interception surface).
#[async_trait]
pub trait AgentControl: Send + Sync {
    async fn pause(&self, reason: &str) -> Result<(), String>;
    async fn resume(&self) -> Result<(), String>;
    async fn is_paused(&self) -> bool;
}

/// Gate for host command execution (security policy lives behind this).
#[async_trait]
pub trait ShellGate: Send + Sync {
    async fn execute(
        &self,
        command: &str,
        work_dir: Option<&std::path::Path>,
    ) -> Result<std::process::Output, String>;
}

/// HTTP invoker implemented by the host (reqwest lives there).
#[async_trait]
pub trait HttpInvoker: Send + Sync {
    async fn request(&self, method: &str, url: &str, body: &str)
        -> Result<(u16, String), String>;
}

/// Approval surface implemented by the security layer / permission manager.
#[async_trait]
pub trait ApprovalService: Send + Sync {
    async fn request(&self, message: &str) -> crate::security::ApprovalDecision;
}

/// Sub-agent surface implemented by the session crate (child lanes).
#[async_trait]
pub trait AgentSpawner: Send + Sync {
    async fn spawn(&self, task: &str, model: &str, tools: &str) -> Result<String, String>;
}

/// Per-node execution context.
pub struct NodeContext<'a> {
    pub workflow_id: &'a str,
    pub run_id: u64,
    pub node: &'a NodeSpec,
    /// Values received on input ports this activation.
    pub inputs: HashMap<String, Value>,
    pub services: NodeServices,
    /// Scratch state scoped to this run.
    pub run_state: Arc<StateBus>,
}

pub type InputMap = HashMap<String, Value>;

use std::collections::HashMap;

#[async_trait]
pub trait WorkflowNode: Send + Sync {
    /// Registry key matched against `NodeSpec.kind`.
    fn kind(&self) -> &'static str;

    /// Human-readable summary for the palette and editor UI.
    fn describe(&self) -> NodeDescription;

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome>;
}

#[derive(Debug, Clone)]
pub struct NodeDescription {
    pub kind: &'static str,
    pub label: &'static str,
    pub summary: &'static str,
    pub inputs: &'static [&'static str],
    pub outputs: &'static [&'static str],
    pub params: &'static [(&'static str, &'static str)],
}

/// Helper for pulling typed params out of a node spec.
pub fn param_str<'a>(context: &'a NodeContext<'_>, key: &str) -> Option<&'a str> {
    context.node.params.get(key).and_then(Value::as_str)
}

pub fn param_string(context: &NodeContext<'_>, key: &str) -> Option<String> {
    context
        .node
        .params
        .get(key)
        .map(|value| match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
}

pub fn param_bool(context: &NodeContext<'_>, key: &str, default: bool) -> bool {
    context
        .node
        .params
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

pub fn param_usize(context: &NodeContext<'_>, key: &str) -> Option<usize> {
    context.node.params.get(key).and_then(Value::as_u64).map(|v| v as usize)
}

pub fn required_param(context: &NodeContext<'_>, key: &str) -> crate::error::WorkflowResult<String> {
    param_string(context, key).ok_or_else(|| {
        crate::error::WorkflowError::NodeFailed {
            workflow: context.workflow_id.to_string(),
            node: context.node.id.clone(),
            message: format!("missing required param '{key}'"),
        }
    })
}
