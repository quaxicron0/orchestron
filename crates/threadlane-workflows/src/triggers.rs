//! Trigger hub: listens for agent/session events and fires matching
//! workflows on the engine's dispatcher.
//!
//! Text-detected triggers fire **mid-stream**: the monitor feed is called
//! from the streaming loop with each token chunk, and matching launches a
//! workflow immediately (enforcement of its effects lands at the next agent
//! boundary).

use crate::dag::{TriggerKind, WorkflowDefinition};
use crate::engine::RunSpawner;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct TriggerHub {
    spawner: Arc<RunSpawner>,
    /// Cooldown per workflow id so a pattern firing on every token chunk
    /// does not spawn a run per byte.
    cooldowns: Mutex<std::collections::HashMap<String, tokio::time::Instant>>,
    cooldown: std::time::Duration,
}

impl TriggerHub {
    pub fn new(spawner: Arc<RunSpawner>) -> Self {
        Self {
            spawner,
            cooldowns: Mutex::new(std::collections::HashMap::new()),
            cooldown: std::time::Duration::from_secs(2),
        }
    }

    /// User pressed a "Run" button on the canvas / workflow list.
    pub fn fire_manual(&self, workflow_id: &str, input: serde_json::Value) {
        let spawner = self.spawner.clone();
        let workflow_id = workflow_id.to_string();
        tokio::spawn(async move {
            if let Err(error) = spawner.start_run(&workflow_id, input).await {
                tracing::warn!(workflow = %workflow_id, %error, "manual trigger failed");
            }
        });
    }

    /// A named chat event happened (agent lifecycle, tool call, ...).
    pub async fn fire_chat_event(&self, event: &str, payload: serde_json::Value) {
        for definition in self.spawner.enabled_workflows() {
            if definition.trigger.kind == TriggerKind::ChatEvent
                && definition.trigger.event.as_deref() == Some(event)
            {
                let id = definition.id.clone();
                if let Err(error) = self.spawner.start_run(&id, payload.clone()).await {
                    tracing::warn!(workflow = %id, %error, "chat event trigger failed");
                }
            }
        }
    }

    /// The main agent called a tool; fires `tool_call`-triggered workflows.
    pub async fn fire_tool_call(&self, tool_name: &str, arguments: serde_json::Value) {
        for definition in self.spawner.enabled_workflows() {
            if definition.trigger.kind == TriggerKind::ToolCall
                && definition.trigger.tool_name.as_deref() == Some(tool_name)
            {
                let id = definition.id.clone();
                if let Err(error) = self.spawner.start_run(&id, arguments.clone()).await {
                    tracing::warn!(workflow = %id, %error, "tool call trigger failed");
                }
            }
        }
    }

    /// Feed a streamed text chunk from the main agent's token stream.
    /// Fires `text_detected` workflows whose pattern matches; runs on the
    /// shared runtime without blocking the stream.
    pub async fn feed_stream_chunk(&self, chunk: &str) {
        let matches: Vec<WorkflowDefinition> = self
            .spawner
            .enabled_workflows()
            .into_iter()
            .filter(|definition| {
                definition.trigger.kind == TriggerKind::TextDetected
                    && definition
                        .trigger
                        .pattern
                        .as_deref()
                        .and_then(|source| regex::Regex::new(source).ok())
                        .map(|regex| regex.is_match(chunk))
                        .unwrap_or(false)
            })
            .collect();
        if matches.is_empty() {
            return;
        }
        let mut cooldowns = self.cooldowns.lock().await;
        let now = tokio::time::Instant::now();
        for definition in matches {
            let ready = cooldowns
                .get(&definition.id)
                .map(|last| now.saturating_duration_since(*last) >= self.cooldown)
                .unwrap_or(true);
            if !ready {
                continue;
            }
            cooldowns.insert(definition.id.clone(), now);
            let id = definition.id.clone();
            let payload = json!({ "chunk": chunk });
            if let Err(error) = self.spawner.start_run(&id, payload).await {
                tracing::warn!(workflow = %id, %error, "text-detected trigger failed");
            }
        }
    }

    /// A new session started.
    pub async fn fire_session_start(&self, session_id: &str) {
        self.fire_chat_event("session_start", json!({ "session_id": session_id }))
            .await;
        for definition in self.spawner.enabled_workflows() {
            if definition.trigger.kind == TriggerKind::SessionStart {
                let id = definition.id.clone();
                if let Err(error) = self
                    .spawner
                    .start_run(&id, json!({ "session_id": session_id }))
                    .await
                {
                    tracing::warn!(workflow = %id, %error, "session start trigger failed");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag::{EdgeSpec, NodeSpec, TriggerDefinition};
    use crate::node::{NodeContext, NodeDescription, NodeOutcome, NodeServices, WorkflowNode};
    use crate::state::StateBus;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingNode {
        hits: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl WorkflowNode for CountingNode {
        fn kind(&self) -> &'static str {
            "count"
        }
        fn describe(&self) -> NodeDescription {
            NodeDescription {
                kind: "count",
                label: "count",
                summary: "",
                inputs: &[],
                outputs: &["output"],
                params: &[],
            }
        }
        async fn execute(&self, _context: &mut NodeContext<'_>) -> crate::error::WorkflowResult<NodeOutcome> {
            self.hits.fetch_add(1, Ordering::SeqCst);
            Ok(NodeOutcome::Complete)
        }
    }

    fn definition(id: &str, pattern: &str) -> WorkflowDefinition {
        WorkflowDefinition {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            trigger: TriggerDefinition {
                kind: TriggerKind::TextDetected,
                pattern: Some(pattern.into()),
                tool_name: None,
                event: None,
            },
            enabled: true,
            nodes: vec![
                NodeSpec { id: "in".into(), kind: "manual_input".into(), params: BTreeMap::new() },
                NodeSpec { id: "c".into(), kind: "count".into(), params: BTreeMap::new() },
            ],
            edges: vec![EdgeSpec { from: "in".into(), to: "c".into(), output: String::new(), input: String::new() }],
        }
    }

    fn stub_services() -> NodeServices {
        NodeServices {
            state: StateBus::new(),
            llm: Arc::new(crate::test_support::NullLlm),
            agent: Arc::new(crate::test_support::NullAgent),
            shell: Arc::new(crate::test_support::NullShell),
            http: Arc::new(crate::test_support::NullHttp),
            approval: Arc::new(crate::test_support::NullApproval),
            agent_spawner: Arc::new(crate::test_support::NullSpawner),
        }
    }

    #[tokio::test]
    async fn text_trigger_fires_and_respects_cooldown() {
        let hits = Arc::new(AtomicUsize::new(0));
        let engine = crate::engine::WorkflowEngine::new(stub_services());
        for builtin in crate::nodes::builtin_nodes() {
            engine.register_node(builtin);
        }
        engine.register_node(Arc::new(CountingNode { hits: hits.clone() }));
        engine
            .register_definition(definition("crit", "CRITICAL"))
            .await
            .expect("definition must install");
        let hub = engine.trigger_hub();

        hub.feed_stream_chunk("found CRITICAL here").await;
        hub.feed_stream_chunk("more CRITICAL text").await; // cooldown blocks this
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
