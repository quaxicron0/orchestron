pub mod action;
pub mod agent_nodes;
pub mod data;

use crate::node::WorkflowNode;
use std::sync::Arc;

/// Instantiate every built-in node implementation.
pub fn builtin_nodes() -> Vec<Arc<dyn WorkflowNode>> {
    vec![
        Arc::new(data::RegexMatchNode),
        Arc::new(data::JsonParseNode),
        Arc::new(data::TemplateNode),
        Arc::new(data::IfElseNode),
        Arc::new(data::NoopNode),
        Arc::new(data::ManualInputNode),
        Arc::new(data::JoinNode),
        Arc::new(action::ShellCommandNode),
        Arc::new(action::HttpRequestNode),
        Arc::new(action::SetStateNode),
        Arc::new(action::GetStateNode),
        Arc::new(agent_nodes::PauseAgentNode),
        Arc::new(agent_nodes::ResumeAgentNode),
        Arc::new(agent_nodes::LlmCallNode),
        Arc::new(agent_nodes::HumanApprovalNode),
        Arc::new(agent_nodes::AgentSpawnNode),
    ]
}
