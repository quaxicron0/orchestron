//! Workflow capability: exposes workflow management tools to the main agent
//! (`create_workflow`, `list_workflows`, `run_workflow`) and installs the
//! workflow boundary gate into the agent runtime.

use crate::workflows::WorkflowHost;
use async_trait::async_trait;
use std::sync::Arc;
use threadlane_runtime::capability::Capability;
use threadlane_runtime::tool_executor::ToolExecutor;
use threadlane_runtime::AgentToolDefinition;

/// Executor for the meta-workflow tools the main agent can call.
pub struct WorkflowToolExecutor {
    pub host: Arc<WorkflowHost>,
}

fn schema(name: &str, description: &str, properties: serde_json::Value, required: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": {
                "type": "object",
                "properties": properties,
                "required": required,
            }
        }
    })
}

#[async_trait]
impl ToolExecutor for WorkflowToolExecutor {
    fn executor_id(&self) -> &str {
        "threadlane.workflow_tools"
    }

    fn tool_definitions(&self) -> Arc<[AgentToolDefinition]> {
        let schemas = vec![
            schema(
                "create_workflow",
                "Create and register an n8n-style workflow (DAG of nodes). Nodes connect via edges; a workflow has one trigger (manual, text_detected with a regex pattern, chat_event, tool_call, or session_start). Available node types: manual_input, regex_match, json_parse, template, if_else, noop, join, shell_command (params: command), http_request (params: url, method, body), set_state / get_state (params: key, scope), llm_call (params: prompt, system, model), pause_agent (params: reason), resume_agent, human_approval (params: message), agent_spawn (params: task). Example: {\"id\":\"scan\",\"name\":\"Scan\",\"trigger\":{\"type\":\"text_detected\",\"pattern\":\"CRITICAL\"},\"nodes\":[{\"id\":\"a\",\"type\":\"manual_input\"},{\"id\":\"b\",\"type\":\"set_state\",\"params\":{\"key\":\"finding\",\"scope\":\"global\"}}],\"edges\":[{\"from\":\"a\",\"to\":\"b\"}]}. The workflow is validated (no cycles, known node types) before registration.",
                serde_json::json!({
                    "workflow": { "type": "string", "description": "The workflow definition as a JSON object string" }
                }),
                &["workflow"],
            ),
            schema(
                "list_workflows",
                "List all registered workflows with their triggers and node counts.",
                serde_json::json!({}),
                &[],
            ),
            schema(
                "run_workflow",
                "Manually start a workflow run with an optional JSON input payload. The workflow runs in the background; completion is visible in the Workflows tab.",
                serde_json::json!({
                    "id": { "type": "string", "description": "Workflow id" },
                    "input": { "type": "string", "description": "Optional JSON input payload" }
                }),
                &["id"],
            ),
        ];
        schemas
            .iter()
            .filter_map(|schema| AgentToolDefinition::from_provider_schema(schema).ok())
            .collect::<Vec<_>>()
            .into()
    }

    async fn execute_tool(&self, name: &str, args: &str) -> Option<Result<String, String>> {
        match name {
            "create_workflow" => {
                let arguments: serde_json::Value = match serde_json::from_str(args) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(format!("invalid arguments: {error}"))),
                };
                let workflow_text = arguments
                    .get("workflow")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let definition: threadlane_workflows::WorkflowDefinition =
                    match serde_json::from_str(workflow_text) {
                        Ok(value) => value,
                        Err(error) => {
                            return Some(Err(format!(
                                "invalid workflow JSON: {error}. Provide the full definition object."
                            )))
                        }
                    };
                match self.host.install_workflow(definition).await {
                    Ok(()) => Some(Ok("Workflow created, validated, and registered. It is now visible in the Workflows tab and its trigger is armed.".into())),
                    Err(error) => Some(Err(error)),
                }
            }
            "list_workflows" => {
                let definitions = self.host.engine().list_definitions().await;
                if definitions.is_empty() {
                    return Some(Ok("No workflows registered yet.".into()));
                }
                let lines: Vec<String> = definitions
                    .into_iter()
                    .map(|definition| {
                        format!(
                            "- {} ({}) trigger={:?} nodes={} enabled={}",
                            definition.id,
                            definition.name,
                            definition.trigger.kind,
                            definition.nodes.len(),
                            definition.enabled
                        )
                    })
                    .collect();
                Some(Ok(lines.join("\n")))
            }
            "run_workflow" => {
                let arguments: serde_json::Value = match serde_json::from_str(args) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(format!("invalid arguments: {error}"))),
                };
                let id = arguments
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let input = arguments
                    .get("input")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                    .unwrap_or(serde_json::Value::Null);
                match self.host.engine().start_run(id, input).await {
                    Ok(run_id) => Some(Ok(format!("Workflow '{id}' started (run {run_id})."))),
                    Err(error) => Some(Err(error.to_string())),
                }
            }
            _ => None,
        }
    }
}

/// Capability adapter wiring the executor + gate into the runtime.
pub struct WorkflowCapability {
    pub host: Arc<WorkflowHost>,
    pub gate: Arc<dyn threadlane_runtime::boundary::TurnBoundaryGate>,
}

impl Capability for WorkflowCapability {
    fn id(&self) -> &str {
        "threadlane.workflows"
    }

    fn tool_executors(&self) -> Vec<Arc<dyn ToolExecutor>> {
        vec![Arc::new(WorkflowToolExecutor {
            host: self.host.clone(),
        })]
    }
}
