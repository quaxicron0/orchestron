//! The workflow engine: a registry of definitions and node implementations
//! plus a parallel dataflow executor.
//!
//! Execution model: nodes form a DAG. A node runs as soon as all of its
//! incoming edges have delivered a payload for this run; independent nodes
//! (fan-out) run concurrently as separate tokio tasks. A run finishes when
//! no node is pending.
//!
//! [`RunSpawner`] owns the Arc'd internals so [`crate::triggers::TriggerHub`]
//! and the engine share one dispatcher without a reference cycle.

use crate::dag::{CompiledWorkflow, TriggerKind, WorkflowDefinition};
use crate::error::{WorkflowError, WorkflowResult};
use crate::node::{LlmInvoker, NodeContext, NodeOutcome, NodePayload, NodeServices, WorkflowNode};
use crate::security::gate::ApprovalMode;
use crate::state::StateBus;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinSet;

/// Lifecycle events for one run (UI consumes these for glow/pulse animation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEvent {
    RunStarted {
        workflow: String,
        run_id: u64,
        trigger: String,
    },
    NodeStarted {
        workflow: String,
        run_id: u64,
        node: String,
        kind: String,
    },
    NodeFinished {
        workflow: String,
        run_id: u64,
        node: String,
        success: bool,
        error: Option<String>,
    },
    RunFinished {
        workflow: String,
        run_id: u64,
        success: bool,
        error: Option<String>,
    },
}

/// Records runs for the run-history view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunHistoryEntry {
    pub workflow: String,
    pub run_id: u64,
    pub trigger: String,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub success: Option<bool>,
    pub error: Option<String>,
}

/// Shared dispatch internals; cheap to clone into spawned runs and the hub.
pub struct RunSpawner {
    pub definitions: Arc<Mutex<HashMap<String, CompiledWorkflow>>>,
    pub nodes: Arc<std::sync::Mutex<HashMap<String, Arc<dyn WorkflowNode>>>>,
    pub run_counter: Arc<AtomicU64>,
    pub events_tx: broadcast::Sender<RunEvent>,
    pub history: Arc<Mutex<Vec<RunHistoryEntry>>>,
    pub services: NodeServices,
    #[allow(dead_code)]
    pub global_state: StateBus,
}

impl RunSpawner {
    pub fn enabled_workflows(&self) -> Vec<WorkflowDefinition> {
        self.definitions
            .try_lock()
            .map(|map| {
                map.values()
                    .filter(|compiled| compiled.definition.enabled)
                    .map(|compiled| compiled.definition.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Validate, install, and return the compiled definition.
    pub async fn register_definition(
        &self,
        definition: WorkflowDefinition,
    ) -> WorkflowResult<()> {
        let compiled = CompiledWorkflow::compile(definition)?;
        {
            let nodes = self.nodes.lock().expect("node registry lock");
            for node in &compiled.definition.nodes {
                if !nodes.contains_key(node.kind.as_str()) {
                    return Err(WorkflowError::InvalidDefinition(format!(
                        "unknown node type '{}'",
                        node.kind
                    )));
                }
            }
        }
        self.definitions
            .lock()
            .await
            .insert(compiled.id().to_string(), compiled);
        Ok(())
    }

    /// Start a run; returns after spawning it on the shared runtime.
    pub async fn start_run(&self, workflow_id: &str, input: Value) -> WorkflowResult<u64> {
        let compiled = self
            .definitions
            .lock()
            .await
            .get(workflow_id)
            .cloned()
            .ok_or_else(|| WorkflowError::InvalidDefinition(format!(
                "workflow '{workflow_id}' is not registered"
            )))?;
        let run_id = self.run_counter.fetch_add(1, Ordering::SeqCst);
        let trigger = trigger_label(&compiled);
        let _ = self.events_tx.send(RunEvent::RunStarted {
            workflow: workflow_id.to_string(),
            run_id,
            trigger: trigger.clone(),
        });
        self.history.lock().await.push(RunHistoryEntry {
            workflow: workflow_id.to_string(),
            run_id,
            trigger,
            started_at_ms: now_ms(),
            finished_at_ms: None,
            success: None,
            error: None,
        });

        let shared = EngineShared {
            nodes: self.nodes.clone(),
            services: self.services.clone(),
            events_tx: self.events_tx.clone(),
            history: self.history.clone(),
        };
        tokio::spawn(async move {
            execute_run(shared, compiled, run_id, input).await;
        });
        Ok(run_id)
    }
}

fn trigger_label(compiled: &CompiledWorkflow) -> String {
    match compiled.definition.trigger.kind {
        TriggerKind::Manual => "manual".into(),
        TriggerKind::ChatEvent => "chat_event".into(),
        TriggerKind::TextDetected => "text_detected".into(),
        TriggerKind::ToolCall => "tool_call".into(),
        TriggerKind::SessionStart => "session_start".into(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct WorkflowEngine {
    #[allow(dead_code)]
    services: NodeServices,
    spawner: Arc<RunSpawner>,
    events_tx: broadcast::Sender<RunEvent>,
    hub: OnceLock<crate::triggers::TriggerHub>,
    approval_mode: Arc<std::sync::RwLock<ApprovalMode>>,
}

impl std::fmt::Debug for WorkflowEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowEngine").finish_non_exhaustive()
    }
}

impl WorkflowEngine {
    pub fn new(services: NodeServices) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        let spawner = Arc::new(RunSpawner {
            definitions: Arc::new(Mutex::new(HashMap::new())),
            nodes: Arc::new(std::sync::Mutex::new(HashMap::new())),
            run_counter: Arc::new(AtomicU64::new(1)),
            events_tx: events_tx.clone(),
            history: Arc::new(Mutex::new(Vec::new())),
            services: services.clone(),
            global_state: StateBus::new(),
        });
        Self {
            services,
            spawner,
            events_tx,
            hub: OnceLock::new(),
            approval_mode: Arc::new(std::sync::RwLock::new(ApprovalMode::Normal)),
        }
    }

    /// Subscribe to run lifecycle events (the canvas glows from these).
    pub fn subscribe(&self) -> broadcast::Receiver<RunEvent> {
        self.events_tx.subscribe()
    }

    /// Lazily-built trigger hub bound to this engine's dispatcher.
    pub fn trigger_hub(&self) -> &crate::triggers::TriggerHub {
        self.hub
            .get_or_init(|| crate::triggers::TriggerHub::new(self.spawner.clone()))
    }

    pub async fn set_approval_mode(&self, mode: ApprovalMode) {
        *self.approval_mode.write().unwrap() = mode;
    }

    pub fn approval_mode(&self) -> ApprovalMode {
        *self.approval_mode.read().unwrap()
    }

    /// Register a node implementation (host provides all built-ins at boot).
    pub fn register_node(&self, node: Arc<dyn WorkflowNode>) {
        self.spawner
            .nodes
            .lock()
            .expect("node registry lock")
            .insert(node.kind().to_string(), node);
    }

    /// Validate + install a definition; errors on unknown node types.
    pub async fn register_definition(&self, definition: WorkflowDefinition) -> WorkflowResult<()> {
        self.spawner.register_definition(definition).await
    }

    pub async fn remove_definition(&self, id: &str) {
        self.spawner.definitions.lock().await.remove(id);
    }

    pub async fn definition(&self, id: &str) -> Option<WorkflowDefinition> {
        self.spawner
            .definitions
            .lock()
            .await
            .get(id)
            .map(|compiled| compiled.definition.clone())
    }

    pub fn enabled_workflows(&self) -> Vec<WorkflowDefinition> {
        self.spawner.enabled_workflows()
    }

    pub async fn list_definitions(&self) -> Vec<WorkflowDefinition> {
        self.spawner
            .definitions
            .lock()
            .await
            .values()
            .map(|compiled| compiled.definition.clone())
            .collect()
    }

    pub async fn start_run(&self, workflow_id: &str, input: Value) -> WorkflowResult<u64> {
        self.spawner.start_run(workflow_id, input).await
    }

    pub async fn run_history(&self) -> Vec<RunHistoryEntry> {
        self.spawner.history.lock().await.clone()
    }

    /// Shared dispatcher handle (the TriggerHub holds this, avoiding a
    /// reference cycle between engine and hub).
    /// The side-LLM invoker (used by the pen-tool rewrite path).
    pub fn llm_invoker(&self) -> Arc<dyn LlmInvoker> {
        self.services.llm.clone()
    }

    pub fn spawner_handle(&self) -> Arc<RunSpawner> {
        self.spawner.clone()
    }
}

/// Everything a spawned run needs; cloned out so runs never hold engine locks.
struct EngineShared {
    nodes: Arc<std::sync::Mutex<HashMap<String, Arc<dyn WorkflowNode>>>>,
    services: NodeServices,
    events_tx: broadcast::Sender<RunEvent>,
    history: Arc<Mutex<Vec<RunHistoryEntry>>>,
}

async fn execute_run(shared: EngineShared, compiled: CompiledWorkflow, run_id: u64, input: Value) {
    let workflow = compiled.id().to_string();
    let run_state = Arc::new(StateBus::new());
    let mut pending: HashMap<String, usize> = compiled
        .indegree
        .iter()
        .map(|(id, count)| (id.clone(), *count))
        .collect();

    let mut results: HashMap<String, Vec<NodePayload>> = HashMap::new();
    let mut queue: Vec<String> = Vec::new();

    // Seed source nodes with the run input.
    for source in &compiled.sources {
        results.insert(source.clone(), vec![NodePayload::output(input.clone())]);
        queue.push(source.clone());
    }

    let mut set = JoinSet::new();
    let mut failures: Vec<String> = Vec::new();
    let mut active = 0usize;

    // Run source nodes inline (they are cheap and unblock the pipeline).
    for id in std::mem::take(&mut queue) {
        let spec = match compiled.definition.nodes.iter().find(|n| n.id == id) {
            Some(spec) => spec.clone(),
            None => continue,
        };
        let node = match shared.nodes.lock().expect("node registry lock").get(spec.kind.as_str()).cloned() {
            Some(node) => node,
            None => {
                failures.push(format!("node '{id}': unknown type '{}'", spec.kind));
                continue;
            }
        };
        let _ = shared.events_tx.send(RunEvent::NodeStarted {
            workflow: workflow.clone(),
            run_id,
            node: spec.id.clone(),
            kind: spec.kind.clone(),
        });
        let mut context = NodeContext {
            workflow_id: &workflow,
            run_id,
            node: &spec,
            inputs: HashMap::from([("input".to_string(), input.clone())]),
            services: shared.services.clone(),
            run_state: run_state.clone(),
        };
        match node.execute(&mut context).await {
            Ok(NodeOutcome::Emit(payloads)) => {
                let _ = shared.events_tx.send(RunEvent::NodeFinished {
                    workflow: workflow.clone(),
                    run_id,
                    node: spec.id.clone(),
                    success: true,
                    error: None,
                });
                deliver(&compiled, &spec.id, payloads, &mut results, &mut pending, &mut queue);
            }
            Ok(NodeOutcome::Complete) => {
                let _ = shared.events_tx.send(RunEvent::NodeFinished {
                    workflow: workflow.clone(),
                    run_id,
                    node: spec.id.clone(),
                    success: true,
                    error: None,
                });
            }
            Err(error) => {
                failures.push(format!("node '{}': {error}", spec.id));
                let _ = shared.events_tx.send(RunEvent::NodeFinished {
                    workflow: workflow.clone(),
                    run_id,
                    node: spec.id.clone(),
                    success: false,
                    error: Some(error.to_string()),
                });
            }
        }
    }

    // Main loop: spawn ready nodes (parallel within a level) until done.
    while active > 0 || !queue.is_empty() {
        let ready: Vec<String> = std::mem::take(&mut queue);
        for id in ready {
            let spec = match compiled.definition.nodes.iter().find(|n| n.id == id) {
                Some(spec) => spec.clone(),
                None => continue,
            };
            let node = match shared.nodes.lock().expect("node registry lock").get(spec.kind.as_str()).cloned() {
                Some(node) => node,
                None => {
                    failures.push(format!("node '{id}': unknown type '{}'", spec.kind));
                    continue;
                }
            };
            let inputs = drain_inputs(&mut results, &spec.id);
            let _ = shared.events_tx.send(RunEvent::NodeStarted {
                workflow: workflow.clone(),
                run_id,
                node: spec.id.clone(),
                kind: spec.kind.clone(),
            });
            active += 1;
            let workflow_name = workflow.clone();
            let services = shared.services.clone();
            let run_scratch = run_state.clone();
            set.spawn(async move {
                let mut context = NodeContext {
                    workflow_id: &workflow_name,
                    run_id,
                    node: &spec,
                    inputs,
                    services,
                    run_state: run_scratch,
                };
                let outcome = node.execute(&mut context).await;
                (spec.id, outcome)
            });
        }

        if active > 0 {
            if let Some(joined) = set.join_next().await {
                active -= 1;
                match joined {
                    Ok((node_id, outcome)) => match outcome {
                        Ok(NodeOutcome::Emit(payloads)) => {
                            let _ = shared.events_tx.send(RunEvent::NodeFinished {
                                workflow: workflow.clone(),
                                run_id,
                                node: node_id.clone(),
                                success: true,
                                error: None,
                            });
                            deliver(
                                &compiled,
                                &node_id,
                                payloads,
                                &mut results,
                                &mut pending,
                                &mut queue,
                            );
                        }
                        Ok(NodeOutcome::Complete) => {
                            let _ = shared.events_tx.send(RunEvent::NodeFinished {
                                workflow: workflow.clone(),
                                run_id,
                                node: node_id.clone(),
                                success: true,
                                error: None,
                            });
                        }
                        Err(error) => {
                            failures.push(format!("node '{node_id}': {error}"));
                            let _ = shared.events_tx.send(RunEvent::NodeFinished {
                                workflow: workflow.clone(),
                                run_id,
                                node: node_id.clone(),
                                success: false,
                                error: Some(error.to_string()),
                            });
                        }
                    },
                    Err(join_error) => {
                        failures.push(format!("task panicked: {join_error}"));
                    }
                }
            }
        }
    }

    let success = failures.is_empty();
    let error = failures.first().cloned();
    let _ = shared.events_tx.send(RunEvent::RunFinished {
        workflow: workflow.clone(),
        run_id,
        success,
        error: error.clone(),
    });
    let mut history = shared.history.lock().await;
    if let Some(entry) = history
        .iter_mut()
        .rev()
        .find(|entry| entry.run_id == run_id && entry.workflow == workflow)
    {
        entry.finished_at_ms = Some(now_ms());
        entry.success = Some(success);
        entry.error = error;
    }
}

/// Route payloads from `from` to downstream nodes; queue nodes that became
/// ready (all incoming edges satisfied).
fn deliver(
    compiled: &CompiledWorkflow,
    from: &str,
    payloads: Vec<NodePayload>,
    results: &mut HashMap<String, Vec<NodePayload>>,
    pending: &mut HashMap<String, usize>,
    queue: &mut Vec<String>,
) {
    let edges = match compiled.graph.get(from) {
        Some(edges) => edges.clone(),
        None => return,
    };
    for edge in edges {
        let value = payloads
            .iter()
            .find(|payload| payload.port == edge.from_output)
            .map(|payload| payload.value.clone());
        let Some(value) = value else { continue };
        results
            .entry(edge.to.clone())
            .or_default()
            .push(NodePayload {
                port: edge.to_input.clone(),
                value,
            });
        if let Some(count) = pending.get_mut(&edge.to) {
            *count = count.saturating_sub(1);
            if *count == 0 && !queue.contains(&edge.to) {
                queue.push(edge.to.clone());
            }
        }
    }
}

fn drain_inputs(
    results: &mut HashMap<String, Vec<NodePayload>>,
    node_id: &str,
) -> HashMap<String, Value> {
    let mut inputs = HashMap::new();
    if let Some(payloads) = results.remove(node_id) {
        for payload in payloads {
            inputs.insert(payload.port, payload.value);
        }
    }
    inputs
}
