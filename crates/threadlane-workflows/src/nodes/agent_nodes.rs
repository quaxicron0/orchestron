//! Agent-interaction nodes: pause/resume, side-model calls, approval gates,
//! and sub-agent spawning.

use crate::error::{WorkflowError, WorkflowResult};
use crate::node::{
    param_bool, param_string, required_param, NodeContext, NodeDescription, NodeOutcome,
    NodePayload, WorkflowNode,
};
use serde_json::{json, Value};

// ── pause_agent / resume_agent ──────────────────────────────────────────

pub struct PauseAgentNode;

#[async_trait::async_trait]
impl WorkflowNode for PauseAgentNode {
    fn kind(&self) -> &'static str {
        "pause_agent"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "pause_agent",
            label: "Pause Agent",
            summary: "Halt the main agent until a resume_agent runs or the user resumes.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[("reason", "why the agent is paused (shown in the UI)")],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let reason = param_string(context, "reason")
            .unwrap_or_else(|| format!("paused by workflow '{}'", context.workflow_id));
        context
            .services
            .agent
            .pause(&reason)
            .await
            .map_err(|error| WorkflowError::NodeFailed {
                workflow: context.workflow_id.to_string(),
                node: context.node.id.clone(),
                message: error,
            })?;
        Ok(NodeOutcome::output(json!({ "paused": true, "reason": reason })))
    }
}

pub struct ResumeAgentNode;

#[async_trait::async_trait]
impl WorkflowNode for ResumeAgentNode {
    fn kind(&self) -> &'static str {
        "resume_agent"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "resume_agent",
            label: "Resume Agent",
            summary: "Release a paused main agent and continue its run.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        context
            .services
            .agent
            .resume()
            .await
            .map_err(|error| WorkflowError::NodeFailed {
                workflow: context.workflow_id.to_string(),
                node: context.node.id.clone(),
                message: error,
            })?;
        Ok(NodeOutcome::output(json!({ "resumed": true })))
    }
}

// ── llm_call ────────────────────────────────────────────────────────────

pub struct LlmCallNode;

/// Calls the injected LLM invoker (host wires this to the provider router,
/// so workflow nodes can use the fast/side model without owning credentials).
#[async_trait::async_trait]
impl WorkflowNode for LlmCallNode {
    fn kind(&self) -> &'static str {
        "llm_call"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "llm_call",
            label: "LLM Call",
            summary: "Invoke a model with a system and user prompt.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[
                ("model", "model id (host default when omitted)"),
                ("system", "system prompt"),
                ("prompt", "user prompt; {{placeholders}} resolve from inputs/state"),
            ],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let system = param_string(context, "system").unwrap_or_default();
        let prompt_template = required_param(context, "prompt")?;
        let prompt = substitute(&prompt_template, context);
        let model = param_string(context, "model").unwrap_or_default();
        let llm = context.services.llm.clone();
        let result = llm
            .invoke(&model, &system, &prompt)
            .await
            .map_err(|error| WorkflowError::NodeFailed {
                workflow: context.workflow_id.to_string(),
                node: context.node.id.clone(),
                message: error,
            })?;
        Ok(NodeOutcome::output(Value::String(result)))
    }
}

// ── human_approval ──────────────────────────────────────────────────────

pub struct HumanApprovalNode;

/// Pauses the workflow (and optionally the agent) until the user approves or
/// rejects. Rejection fails the run with `ApprovalRejected`.
#[async_trait::async_trait]
impl WorkflowNode for HumanApprovalNode {
    fn kind(&self) -> &'static str {
        "human_approval"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "human_approval",
            label: "Human Approval",
            summary: "Wait for explicit user approval before continuing.",
            inputs: &["input"],
            outputs: &["output", "rejected"],
            params: &[
                ("message", "what the user is approving"),
                ("pause_agent", "also pause the main agent (default false)"),
            ],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let message = param_string(context, "message")
            .unwrap_or_else(|| format!("workflow '{}' requests approval", context.workflow_id));
        let pause_agent = param_bool(context, "pause_agent", false);
        if pause_agent {
            let _ = context.services.agent.pause(&message).await;
        }
        let approval = context.services.approval.clone();
        let decision = approval.request(&message).await;
        if pause_agent {
            let _ = context.services.agent.resume().await;
        }
        match decision {
            crate::security::ApprovalDecision::Approved => Ok(NodeOutcome::output(
                context.inputs.get("input").cloned().unwrap_or(Value::Null),
            )),
            crate::security::ApprovalDecision::Rejected(reason) => {
                Err(WorkflowError::ApprovalRejected(reason))
            }
            crate::security::ApprovalDecision::SuperMode => Ok(NodeOutcome::Emit(vec![
                NodePayload::output(context.inputs.get("input").cloned().unwrap_or(Value::Null)),
                NodePayload::on("rejected", Value::String("auto-approved (super mode)".into())),
            ])),
        }
    }
}

// ── agent_spawn ─────────────────────────────────────────────────────────

pub struct AgentSpawnNode;

/// Spawns an isolated sub-agent through the host-injected spawner (which
/// routes through Threadlane's canonical child-lane path) and returns its
/// final text.
#[async_trait::async_trait]
impl WorkflowNode for AgentSpawnNode {
    fn kind(&self) -> &'static str {
        "agent_spawn"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "agent_spawn",
            label: "Agent Spawn",
            summary: "Run an isolated sub-agent on a focused task.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[
                ("task", "task prompt for the sub-agent"),
                ("model", "optional model override"),
                ("tools", "restricted toolset (comma-separated, empty = default)"),
            ],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let task_template = required_param(context, "task")?;
        let task = substitute(&task_template, context);
        let model = param_string(context, "model").unwrap_or_default();
        let tools = param_string(context, "tools").unwrap_or_default();
        let spawner = context.services.agent_spawner.clone();
        let result = spawner
            .spawn(&task, &model, &tools)
            .await
            .map_err(|error| WorkflowError::NodeFailed {
                workflow: context.workflow_id.to_string(),
                node: context.node.id.clone(),
                message: error,
            })?;
        Ok(NodeOutcome::output(Value::String(result)))
    }
}

fn substitute(template: &str, context: &NodeContext<'_>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let (before, after) = rest.split_at(start);
        out.push_str(before);
        let Some(end) = after.find("}}") else {
            out.push_str(after);
            rest = "";
            break;
        };
        let key = after[2..end].trim();
        let resolved = context
            .inputs
            .get(key)
            .cloned()
            .or_else(|| context.run_state.get(key))
            .or_else(|| context.services.state.get(key));
        match resolved {
            Some(Value::String(text)) => out.push_str(&text),
            Some(other) => out.push_str(&other.to_string()),
            None => out.push_str("{{"),
        }
        rest = &after[(end + 2).min(after.len())..];
    }
    out.push_str(rest);
    out
}
