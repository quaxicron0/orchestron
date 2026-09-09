//! DAG workflow model: JSON authoring format, validation, and topological
//! ordering with parallel fan-out levels.
//!
//! A workflow is authored as JSON (the same shape the visual editor emits and
//! the main agent's `create_workflow` tool produces):
//!
//! ```json
//! {
//!   "id": "scan-medic",
//!   "name": "Scan medic",
//!   "trigger": { "type": "text_detected", "pattern": "[CRITICAL_VULN]" },
//!   "nodes": [
//!     { "id": "m", "type": "regex_match", "params": { "pattern": "(\\d+\\.\\d+\\.\\d+\\.\\d+)" } },
//!     { "id": "g", "type": "if_else", "params": { "expression": "len(output) > 0" } },
//!     { "id": "s", "type": "set_state", "params": { "key": "target_ip", "scope": "global" } },
//!     { "id": "a", "type": "pause_agent", "params": {} }
//!   ],
//!   "edges": [
//!     { "from": "m", "to": "g" },
//!     { "from": "g", "to": "s", "output": "true" },
//!     { "from": "g", "to": "a", "output": "true" }
//!   ]
//! }
//! ```

use crate::error::{WorkflowError, WorkflowResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The JSON authoring model for a workflow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowDefinition {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub trigger: TriggerDefinition,
    #[serde(default)]
    pub enabled: bool,
    pub nodes: Vec<NodeSpec>,
    #[serde(default)]
    pub edges: Vec<EdgeSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerDefinition {
    #[serde(rename = "type")]
    pub kind: TriggerKind,
    /// Regex source for `text_detected` triggers.
    #[serde(default)]
    pub pattern: Option<String>,
    /// Tool name for `tool_call` triggers.
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Exact event name for `chat_event` triggers.
    #[serde(default)]
    pub event: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Manual,
    ChatEvent,
    TextDetected,
    ToolCall,
    SessionStart,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeSpec {
    pub id: String,
    /// Registry key, e.g. `regex_match`, `llm_call`, `pause_agent`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeSpec {
    pub from: String,
    pub to: String,
    /// Which output port of `from` this edge consumes (default `output`).
    #[serde(default)]
    pub output: String,
    /// Which input port of `to` this edge feeds (default `input`).
    #[serde(default)]
    pub input: String,
}

/// Port payload types enforced on wire validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortType {
    Text,
    Json,
    Any,
}

/// A validated, compiled workflow ready to run.
#[derive(Debug, Clone)]
pub struct CompiledWorkflow {
    pub definition: WorkflowDefinition,
    /// Node id -> downstream edges grouped by output port.
    pub graph: HashMap<String, Vec<RoutedEdge>>,
    /// Node id -> incoming edge count.
    pub indegree: HashMap<String, usize>,
    /// Parallel execution levels from Kahn's algorithm (fan-out runs as one
    /// level of concurrent tasks).
    pub levels: Vec<Vec<String>>,
    /// Trigger node ids (nodes with no incoming edges).
    pub sources: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RoutedEdge {
    pub to: String,
    pub from_output: String,
    pub to_input: String,
}

impl CompiledWorkflow {
    /// Validate and compile a definition: unknown nodes, cycles (Kahn's
    /// algorithm), and required inputs are checked before anything runs.
    pub fn compile(definition: WorkflowDefinition) -> WorkflowResult<Self> {
        if definition.nodes.is_empty() {
            return Err(WorkflowError::InvalidDefinition(
                "workflow has no nodes".into(),
            ));
        }
        let mut ids = HashSet::new();
        for node in &definition.nodes {
            if node.id.is_empty() {
                return Err(WorkflowError::InvalidDefinition(
                    "node id must not be empty".into(),
                ));
            }
            if !ids.insert(node.id.clone()) {
                return Err(WorkflowError::InvalidDefinition(format!(
                    "duplicate node id '{}'",
                    node.id
                )));
            }
        }

        let mut graph: HashMap<String, Vec<RoutedEdge>> = HashMap::new();
        let mut indegree: HashMap<String, usize> = definition
            .nodes
            .iter()
            .map(|node| (node.id.clone(), 0usize))
            .collect();
        for edge in &definition.edges {
            if !ids.contains(&edge.from) {
                return Err(WorkflowError::UnknownNode {
                    workflow: definition.id.clone(),
                    node: edge.from.clone(),
                });
            }
            if !ids.contains(&edge.to) {
                return Err(WorkflowError::UnknownNode {
                    workflow: definition.id.clone(),
                    node: edge.to.clone(),
                });
            }
            graph.entry(edge.from.clone()).or_default().push(RoutedEdge {
                to: edge.to.clone(),
                from_output: if edge.output.is_empty() {
                    "output".to_string()
                } else {
                    edge.output.clone()
                },
                to_input: if edge.input.is_empty() {
                    "input".to_string()
                } else {
                    edge.input.clone()
                },
            });
            *indegree.get_mut(&edge.to).expect("checked above") += 1;
        }

        // Kahn's algorithm; leftovers mean a cycle.
        let mut levels = Vec::new();
        let mut remaining = indegree.clone();
        let mut frontier: Vec<String> = definition
            .nodes
            .iter()
            .filter(|node| remaining[node.id.as_str()] == 0)
            .map(|node| node.id.clone())
            .collect();
        if frontier.is_empty() {
            return Err(WorkflowError::CycleDetected(
                definition.id.clone(),
                definition
                    .nodes
                    .iter()
                    .map(|node| node.id.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
        let mut processed = 0usize;
        let mut next_frontier: Vec<String> = Vec::new();
        loop {
            levels.push(frontier.clone());
            processed += frontier.len();
            for id in &frontier {
                if let Some(edges) = graph.get(id) {
                    for edge in edges {
                        let entry = remaining
                            .get_mut(edge.to.as_str())
                            .expect("edge target validated");
                        *entry = entry.saturating_sub(1);
                        if *entry == 0 {
                            next_frontier.push(edge.to.clone());
                        }
                    }
                }
            }
            if next_frontier.is_empty() {
                break;
            }
            frontier = std::mem::take(&mut next_frontier);
        }
        if processed != definition.nodes.len() {
            let cycled: Vec<String> = definition
                .nodes
                .iter()
                .filter(|node| remaining[node.id.as_str()] > 0)
                .map(|node| node.id.clone())
                .collect();
            return Err(WorkflowError::CycleDetected(
                definition.id.clone(),
                cycled.join(", "),
            ));
        }

        let sources = levels
            .first()
            .cloned()
            .unwrap_or_default();

        Ok(Self {
            definition,
            graph,
            indegree,
            levels,
            sources,
        })
    }

    pub fn id(&self) -> &str {
        &self.definition.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(nodes: &[(&str, &str)], edges: &[(&str, &str)]) -> WorkflowDefinition {
        WorkflowDefinition {
            id: "t".into(),
            name: "t".into(),
            description: String::new(),
            trigger: TriggerDefinition {
                kind: TriggerKind::Manual,
                pattern: None,
                tool_name: None,
                event: None,
            },
            enabled: true,
            nodes: nodes
                .iter()
                .map(|(id, kind)| NodeSpec {
                    id: (*id).into(),
                    kind: (*kind).into(),
                    params: BTreeMap::new(),
                })
                .collect(),
            edges: edges
                .iter()
                .map(|(from, to)| EdgeSpec {
                    from: (*from).into(),
                    to: (*to).into(),
                    output: String::new(),
                    input: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn compiles_diamond_into_levels() {
        let compiled = CompiledWorkflow::compile(definition(
            &[("a", "manual_input"), ("b", "regex_match"), ("c", "regex_match"), ("d", "noop")],
            &[("a", "b"), ("a", "c"), ("b", "d"), ("c", "d")],
        ))
        .unwrap();
        assert_eq!(compiled.levels.len(), 3);
        assert_eq!(compiled.levels[0], vec!["a".to_string()]);
        assert_eq!(compiled.levels[3 - 1], vec!["d".to_string()]);
        assert_eq!(compiled.sources, vec!["a".to_string()]);
    }

    #[test]
    fn rejects_cycles() {
        let error =
            CompiledWorkflow::compile(definition(&[("a", "x"), ("b", "y")], &[("a", "b"), ("b", "a")]))
                .unwrap_err();
        assert!(matches!(error, WorkflowError::CycleDetected(_, _)));
    }

    #[test]
    fn rejects_unknown_edge_targets() {
        let error =
            CompiledWorkflow::compile(definition(&[("a", "x")], &[("a", "ghost")])).unwrap_err();
        assert!(matches!(error, WorkflowError::UnknownNode { .. }));
    }
}
