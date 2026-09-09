//! Action nodes: shell commands (gated), HTTP requests, state get/set.

use crate::error::{WorkflowError, WorkflowResult};
use crate::node::{
    param_string, required_param, NodeContext, NodeDescription, NodeOutcome, NodePayload,
    WorkflowNode,
};
use serde_json::{json, Value};

// ── shell_command ───────────────────────────────────────────────────────

pub struct ShellCommandNode;

/// Runs a host command through the injected [`crate::node::ShellGate`].
/// The gate is where allowlists, scope enforcement, approval prompts, and
/// audit records live — the node itself never spawns a process directly.
#[async_trait::async_trait]
impl WorkflowNode for ShellCommandNode {
    fn kind(&self) -> &'static str {
        "shell_command"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "shell_command",
            label: "Shell Command",
            summary: "Run a host command through the security gate.",
            inputs: &["input"],
            outputs: &["output", "stderr", "exit"],
            params: &[("command", "command line to run"), ("work_dir", "optional working directory")],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let command = required_param(context, "command")?;
        let work_dir = param_string(context, "work_dir").map(std::path::PathBuf::from);
        let gate = context.services.shell.clone();
        let command_line = command.to_string();
        let output = gate
            .execute(&command_line, work_dir.as_deref())
            .await
            .map_err(|policy| WorkflowError::BlockedByPolicy {
                node: context.node.id.clone(),
                policy,
            })?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let exit = output.status.code().unwrap_or(-1);
        Ok(NodeOutcome::Emit(vec![
            NodePayload::output(json!({
                "stdout": stdout,
                "exit_code": exit,
                "success": output.status.success(),
            })),
            NodePayload::on("stderr", Value::String(stderr)),
            NodePayload::on("exit", json!(exit)),
        ]))
    }
}

// ── http_request ────────────────────────────────────────────────────────

pub struct HttpRequestNode;

/// HTTP request via the host `http` service hook (keeps reqwest wiring in
/// the host crate; the engine stays transport-agnostic and testable).
#[async_trait::async_trait]
impl WorkflowNode for HttpRequestNode {
    fn kind(&self) -> &'static str {
        "http_request"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "http_request",
            label: "HTTP Request",
            summary: "Send an HTTP request via the host service hook.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[
                ("url", "request URL"),
                ("method", "GET (default) / POST / ..."),
                ("body", "request body"),
            ],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let url = required_param(context, "url")?;
        let method = param_string(context, "method").unwrap_or_else(|| "GET".into());
        let body = param_string(context, "body").unwrap_or_default();
        let http = context.services.http.clone();
        let (status, text) = http
            .request(&method, &url, &body)
            .await
            .map_err(|error| WorkflowError::NodeFailed {
                workflow: context.workflow_id.to_string(),
                node: context.node.id.clone(),
                message: error,
            })?;
        Ok(NodeOutcome::output(json!({
            "status": status,
            "body": text,
        })))
    }
}

// ── set_state / get_state ───────────────────────────────────────────────

pub struct SetStateNode;

#[async_trait::async_trait]
impl WorkflowNode for SetStateNode {
    fn kind(&self) -> &'static str {
        "set_state"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "set_state",
            label: "Set State",
            summary: "Write a value to the shared state bus.",
            inputs: &["input"],
            outputs: &["output"],
            params: &[("key", "state key"), ("scope", "run | workflow | global")],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let key = required_param(context, "key")?;
        let scope = parse_scope(param_string(context, "scope").as_deref());
        let value = context.inputs.get("input").cloned().unwrap_or(Value::Null);
        let target = pick_bus(&context.services.state, &context.run_state, scope);
        target.set(key, value.clone());
        Ok(NodeOutcome::output(value))
    }
}

pub struct GetStateNode;

#[async_trait::async_trait]
impl WorkflowNode for GetStateNode {
    fn kind(&self) -> &'static str {
        "get_state"
    }

    fn describe(&self) -> NodeDescription {
        NodeDescription {
            kind: "get_state",
            label: "Get State",
            summary: "Read a value from the shared state bus.",
            inputs: &[],
            outputs: &["output"],
            params: &[("key", "state key"), ("scope", "run | workflow | global")],
        }
    }

    async fn execute(&self, context: &mut NodeContext<'_>) -> WorkflowResult<NodeOutcome> {
        let key = required_param(context, "key")?;
        let scope = parse_scope(param_string(context, "scope").as_deref());
        let bus = pick_bus(&context.services.state, &context.run_state, scope);
        let value = bus.get(&key).unwrap_or(Value::Null);
        Ok(NodeOutcome::output(value))
    }
}

fn parse_scope(scope: Option<&str>) -> crate::state::StateScope {
    match scope {
        Some("workflow") => crate::state::StateScope::Workflow,
        Some("global") => crate::state::StateScope::Global,
        _ => crate::state::StateScope::Run,
    }
}

fn pick_bus(
    global: &crate::state::StateBus,
    run: &crate::state::StateBus,
    scope: crate::state::StateScope,
) -> crate::state::StateBus {
    match scope {
        crate::state::StateScope::Run => run.clone(),
        // Workflow scope shares the global bus today; a per-workflow bus can
        // be threaded through NodeServices later without node changes.
        crate::state::StateScope::Workflow | crate::state::StateScope::Global => global.clone(),
    }
}
