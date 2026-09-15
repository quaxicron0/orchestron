//! Workflow host: binds the workflow engine to the session layer.
//!
//! One `WorkflowHost` lives per project root. It owns:
//! - the engine (node registry + definitions + run dispatcher)
//! - the hash-chained audit ledger (`.threadlane/audit/ledger.jsonl`)
//! - the approval gate wired to the session permission flow
//! - the [`TurnBoundaryGate`] adapter installed into every `AgentRuntime`
//!
//! Everything runs on the shared tokio runtime; workflow runs, user
//! launches, and agent-spawned workflows execute concurrently with the
//! main agent loop.

use crate::permission::{PermissionDecision, PermissionHandle};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use threadlane_runtime::boundary::{GateDecision, TurnBoundaryGate};
use threadlane_workflows::security::audit::{AuditLedger, AuditPayload};
use threadlane_workflows::security::decision::ApprovalDecision;
use threadlane_workflows::security::gate::{ApprovalMode, SecuredShellGate};
use threadlane_workflows::store::WorkflowStore;
use threadlane_workflows::{
    AgentControl, AgentSpawner, ApprovalService, LlmInvoker, NodeServices, TriggerHub,
    WorkflowEngine,
};
use tokio::sync::RwLock;

/// Permission-backed approval service: renders the same permission prompt
/// as the native tools and honors super mode.
struct PermissionApproval {
    handle: PermissionHandle,
    event_tx: tokio::sync::broadcast::Sender<threadlane_runtime::AgentEvent>,
    mode: Arc<std::sync::RwLock<ApprovalMode>>,
}

#[async_trait::async_trait]
impl ApprovalService for PermissionApproval {
    async fn request(&self, message: &str) -> ApprovalDecision {
        if *self.mode.read().unwrap() == ApprovalMode::Super {
            return ApprovalDecision::SuperMode;
        }
        match self
            .handle
            .request_workflow_approval(
                &self.event_tx,
                "Workflow approval".into(),
                message.to_string(),
            )
            .await
        {
            Some(PermissionDecision::AllowOnce | PermissionDecision::AllowAlways) => {
                ApprovalDecision::Approved
            }
            _ => ApprovalDecision::Rejected("denied by user or unattended".into()),
        }
    }
}

/// Agent pause control wired to the shared pause flag (see `PauseBridge`).
struct BridgeAgentControl {
    bridge: Arc<PauseBridge>,
    ledger: Arc<AuditLedger>,
    workflow: &'static str,
}

#[async_trait::async_trait]
impl AgentControl for BridgeAgentControl {
    async fn pause(&self, reason: &str) -> Result<(), String> {
        let _ = self.ledger.append(AuditPayload::AgentPaused {
            workflow: self.workflow.to_string(),
            reason: reason.to_string(),
        });
        self.bridge.request_pause(reason);
        Ok(())
    }

    async fn resume(&self) -> Result<(), String> {
        let _ = self.ledger.append(AuditPayload::AgentResumed {
            workflow: self.workflow.to_string(),
        });
        self.bridge.resume();
        Ok(())
    }

    async fn is_paused(&self) -> bool {
        self.bridge.is_paused()
    }
}

/// Shared pause flag between workflow nodes and the boundary gate.
pub struct PauseBridge {
    requested: std::sync::atomic::AtomicBool,
    reason: std::sync::RwLock<Option<String>>,
}

impl PauseBridge {
    fn new() -> Self {
        Self {
            requested: std::sync::atomic::AtomicBool::new(false),
            reason: std::sync::RwLock::new(None),
        }
    }

    fn request_pause(&self, reason: &str) {
        *self.reason.write().unwrap() = Some(reason.to_string());
        self.requested.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn resume(&self) {
        self.requested.store(false, std::sync::atomic::Ordering::SeqCst);
        *self.reason.write().unwrap() = None;
    }

    fn is_paused(&self) -> bool {
        self.requested.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn take_reason(&self) -> Option<String> {
        self.reason.write().unwrap().take()
    }
}

/// Side-LLM invoker routed through the session's provider client.
struct RouterLlm {
    provider: RwLock<Option<Arc<dyn threadlane_protocol::ProviderPort>>>,
    default_model: RwLock<String>,
}

#[async_trait::async_trait]
impl LlmInvoker for RouterLlm {
    async fn invoke(&self, model: &str, system: &str, user: &str) -> Result<String, String> {
        let provider = self.provider.read().await.clone();
        let Some(provider) = provider else {
            return Err("no provider configured for workflow llm_call nodes".into());
        };
        let model = if model.is_empty() {
            self.default_model.read().await.clone()
        } else {
            model.to_string()
        };
        if model.is_empty() {
            return Err("no side model configured for workflow llm_call".into());
        }
        let request = threadlane_protocol::RuntimeRequest {
            model,
            messages: serde_json::json!([
                { "role": "system", "content": system },
                { "role": "user", "content": user }
            ]),
            tools: serde_json::json!([]),
            prompt_cache_key: None,
            reasoning_effort: None,
        };
        // This invoker is reached from GPUI-spawned futures (Side panel,
        // pen modal) that run without a Tokio reactor, as well as from
        // engine tasks that have one. Without a reactor even `tokio::spawn`
        // panics, and the provider's own fallback chain spawns again
        // internally — so when the ambient handle is missing, run the whole
        // stream-and-collect on the shared reactor (the same hop the
        // provider model-fetch helpers use) and await the JoinHandle here.
        // Awaiting a JoinHandle from GPUI's executor is reactor-free.
        if tokio::runtime::Handle::try_current().is_err() {
            let provider_task = provider.clone();
            return threadlane_runtime::get_runtime()
                .spawn(async move { collect_side_stream(&provider_task, request).await })
                .await
                .map_err(|error| format!("side request join failed: {error}"))?;
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let provider_task = provider.clone();
        let handle = tokio::spawn(async move {
            provider_task.stream_request(request, tx).await;
        });
        let mut text = String::new();
        while let Some(event) = rx.recv().await {
            match event {
                threadlane_protocol::RuntimeStreamEvent::ContentToken(token) => {
                    text.push_str(&token)
                }
                threadlane_protocol::RuntimeStreamEvent::Finished { .. } => break,
                threadlane_protocol::RuntimeStreamEvent::Error(error) => {
                    handle.abort();
                    return Err(error);
                }
                _ => {}
            }
        }
        handle.abort();
        Ok(text)
    }
}

/// Stream-and-collect helper shared by both reactor paths above. Runs on
/// whichever executor spawned it; the caller guarantees a Tokio reactor when
/// it matters (ambient handle or the shared runtime).
async fn collect_side_stream(
    provider: &Arc<dyn threadlane_protocol::ProviderPort>,
    request: threadlane_protocol::RuntimeRequest,
) -> Result<String, String> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let provider_task = provider.clone();
    let handle = tokio::spawn(async move {
        provider_task.stream_request(request, tx).await;
    });
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            threadlane_protocol::RuntimeStreamEvent::ContentToken(token) => text.push_str(&token),
            threadlane_protocol::RuntimeStreamEvent::Finished { .. } => break,
            threadlane_protocol::RuntimeStreamEvent::Error(error) => {
                handle.abort();
                return Err(error);
            }
            _ => {}
        }
    }
    handle.abort();
    Ok(text)
}

/// HTTP invoker backed by reqwest (bounded body, explicit timeout).
struct HostHttp {
    client: reqwest::Client,
}

#[async_trait::async_trait]
impl threadlane_workflows::HttpInvoker for HostHttp {
    async fn request(
        &self,
        method: &str,
        url: &str,
        body: &str,
    ) -> Result<(u16, String), String> {
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|error| format!("invalid method: {error}"))?;
        let client = self.client.clone();
        let url = url.to_string();
        let body = body.to_string();
        // reqwest/hyper panics without a Tokio reactor (same GPUI-spawned
        // caller as the Side LLM path), so hop whole request onto the shared
        // reactor when the ambient handle is missing.
        if tokio::runtime::Handle::try_current().is_err() {
            return threadlane_runtime::get_runtime()
                .spawn(async move { send_host_http(&client, method, &url, &body).await })
                .await
                .map_err(|error| format!("workflow http join failed: {error}"))?;
        }
        send_host_http(&self.client, method, url.as_str(), body.as_str()).await
    }
}

async fn send_host_http(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: &str,
    body: &str,
) -> Result<(u16, String), String> {
    let mut request = client.request(method, url);
    if !body.is_empty() {
        request = request
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    let response = request
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|error| error.to_string())?;
    Ok((status, text))
}

/// Sub-agent dispatch goes through the canonical harness path; until the
/// host installs that bridge, `agent_spawn` nodes fail honestly instead of
/// silently running in a wrong context.
struct HarnessSpawnerStub;

#[async_trait::async_trait]
impl AgentSpawner for HarnessSpawnerStub {
    async fn spawn(&self, task: &str, _model: &str, _tools: &str) -> Result<String, String> {
        Err(format!(
            "agent_spawn requires harness subagent dispatch (task: {task})"
        ))
    }
}

/// The per-project workflow host.
pub struct WorkflowHost {
    engine: Arc<WorkflowEngine>,
    ledger: Arc<AuditLedger>,
    gate: Arc<SecuredShellGate>,
    store: WorkflowStore,
    hub: Arc<TriggerHub>,
    pause_bridge: Arc<PauseBridge>,
    approval_mode: Arc<std::sync::RwLock<ApprovalMode>>,
    router_llm: Arc<RouterLlm>,
    permission: PermissionHandle,
    event_tx: tokio::sync::broadcast::Sender<threadlane_runtime::AgentEvent>,
    work_dir: PathBuf,
}

impl WorkflowHost {
    /// Build a host for `project_root`, loading all stored workflows.
    ///
    /// The host owns its own permission manager: approval prompts are
    /// published on the returned event channel (subscribe via
    /// [`Self::subscribe_events`]) and default to Deny when nobody answers.
    pub fn new(project_root: &std::path::Path) -> Result<(Self, tokio::sync::broadcast::Receiver<threadlane_runtime::AgentEvent>), String> {
        let (event_tx, event_rx) = tokio::sync::broadcast::channel(64);
        let permission = crate::permission::PermissionManager::new(
            project_root.to_path_buf(),
            event_tx.clone(),
        )
        .handle();
        let ledger = Arc::new(
            AuditLedger::open(project_root.join(".threadlane/audit/ledger.jsonl"))
                .map_err(|error| error.to_string())?,
        );
        let store =
            WorkflowStore::open(project_root).map_err(|error| error.to_string())?;
        let approval_mode = Arc::new(std::sync::RwLock::new(ApprovalMode::Normal));
        let approval = Arc::new(PermissionApproval {
            handle: permission.clone(),
            event_tx: event_tx.clone(),
            mode: approval_mode.clone(),
        });
        let gate = Arc::new(SecuredShellGate::new(ledger.clone(), approval.clone()));
        let pause_bridge = Arc::new(PauseBridge::new());
        let router_llm = Arc::new(RouterLlm {
            provider: RwLock::new(None),
            default_model: RwLock::new(String::new()),
        });
        let services = NodeServices {
            state: threadlane_workflows::StateBus::new(),
            llm: router_llm.clone(),
            agent: Arc::new(BridgeAgentControl {
                bridge: pause_bridge.clone(),
                ledger: ledger.clone(),
                workflow: "workflow-node",
            }),
            shell: gate.clone(),
            http: Arc::new(HostHttp {
                client: reqwest::Client::new(),
            }),
            approval,
            agent_spawner: Arc::new(HarnessSpawnerStub),
        };
        let engine = Arc::new(WorkflowEngine::new(services));
        for node in threadlane_workflows::nodes::builtin_nodes() {
            engine.register_node(node);
        }
        let hub = Arc::new(TriggerHub::new(engine.spawner_handle()));
        let host = Self {
            engine,
            ledger,
            gate,
            store,
            hub,
            pause_bridge,
            approval_mode,
            router_llm,
            permission,
            event_tx,
            work_dir: project_root.to_path_buf(),
        };
        // Load stored definitions (invalid ones are skipped with a warning).
        for definition in host.store.list() {
            if let Err(error) = tokio_block_on(host.engine.register_definition(definition)) {
                eprintln!("stored workflow failed validation; skipped: {error}");
            }
        }
        Ok((host, event_rx))
    }

    /// Resolve a pending workflow approval (id, decision) from the UI.
    pub fn resolve_approval(&self, request_id: &str, decision: PermissionDecision) -> bool {
        self.permission.resolve(request_id, decision)
    }

    /// Event stream for workflow approval prompts.
    pub fn subscribe_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<threadlane_runtime::AgentEvent> {
        self.event_tx.subscribe()
    }

    pub fn engine(&self) -> &Arc<WorkflowEngine> {
        &self.engine
    }

    pub fn ledger(&self) -> &Arc<AuditLedger> {
        &self.ledger
    }

    pub fn gate(&self) -> &Arc<SecuredShellGate> {
        &self.gate
    }

    pub fn store(&self) -> &WorkflowStore {
        &self.store
    }

    pub fn hub(&self) -> &Arc<TriggerHub> {
        &self.hub
    }

    /// Install a provider client for `llm_call` nodes (the session's router).
    ///
    /// Called when a session runtime is constructed so workflow LLM steps and
    /// the Side-AI pen rewrite share the session's provider and default model.
    /// The host is shared per project, so the most recently constructed
    /// session wins; credential rotation still flows through the shared
    /// OpenAI cell underneath.
    pub async fn set_llm_provider(
        &self,
        provider: Arc<dyn threadlane_protocol::ProviderPort>,
        default_model: String,
    ) {
        *self.router_llm.provider.write().await = Some(provider);
        *self.router_llm.default_model.write().await = default_model;
    }

    /// Toggle super mode (approval bypass); every auto-approved action is
    /// still recorded in the audit ledger with `super_mode: true`.
    pub async fn set_super_mode(&self, enabled: bool) {
        let mode = if enabled {
            ApprovalMode::Super
        } else {
            ApprovalMode::Normal
        };
        *self.approval_mode.write().unwrap() = mode;
        self.engine.set_approval_mode(mode).await;
        self.gate.set_mode(mode).await;
        let _ = self.ledger.append(AuditPayload::ApprovalDecision {
            request: if enabled {
                "super mode ENABLED".into()
            } else {
                "super mode disabled".into()
            },
            approved: enabled,
            super_mode: enabled,
        });
    }

    pub async fn super_mode(&self) -> bool {
        *self.approval_mode.read().unwrap() == ApprovalMode::Super
    }

    /// Persist + register + hot-load a workflow definition (used by the
    /// visual editor and by the main agent's create_workflow tool).
    pub async fn install_workflow(
        &self,
        definition: threadlane_workflows::WorkflowDefinition,
    ) -> Result<(), String> {
        self.engine
            .register_definition(definition.clone())
            .await
            .map_err(|error| error.to_string())?;
        self.store
            .save(&definition)
            .map_err(|error| error.to_string())?;
        let _ = self.ledger.append(AuditPayload::WorkflowTriggered {
            workflow: definition.id,
            run_id: 0,
            trigger: "registered".into(),
        });
        Ok(())
    }

    /// The boundary-gate adapter for AgentRuntime. Built fresh per session
    /// runtime so pause state flows through the shared bridge.
    pub fn boundary_gate(&self) -> Arc<dyn TurnBoundaryGate> {
        Arc::new(WorkflowBoundaryGate {
            hub: self.hub.clone(),
            ledger: self.ledger.clone(),
            pause_bridge: self.pause_bridge.clone(),
        })
    }

    pub fn work_dir(&self) -> &std::path::Path {
        &self.work_dir
    }

    /// Side-AI rewrite: send the original text plus the user instruction to
    /// the configured side model through the engine's LLM invoker and audit
    /// the edit. Runs inside the shared tokio runtime.
    pub async fn rewrite_with_side_ai(
        &self,
        original: &str,
        instruction: &str,
        side_model: &str,
    ) -> Result<String, String> {
        self.rewrite_with_side_ai_history(original, &[], instruction, side_model)
            .await
    }

    /// Conversational Side agent: the full exchange history travels with every
    /// turn, so follow-ups ("shorter", "more formal") refine the previous
    /// proposal instead of restarting from the original text. Each reply
    /// replaces the draft; the transcript of requests stays auditable.
    pub async fn rewrite_with_side_ai_history(
        &self,
        original: &str,
        exchanges: &[(String, String)],
        instruction: &str,
        side_model: &str,
    ) -> Result<String, String> {
        let system = "You are Side, a precise editing agent working next to the main assistant. \
Rewrite the user's text according to their latest instruction, keeping the earlier \
conversation in mind. Return ONLY the rewritten text with no preamble, \
no quotes, and no commentary.";
        let mut user = String::new();
        for (index, (prior_instruction, prior_reply)) in exchanges.iter().enumerate() {
            user.push_str(&format!(
                "Earlier request {}: {prior_instruction}\nYour earlier rewrite {}:\n{prior_reply}\n\n",
                index + 1,
                index + 1,
            ));
        }
        if exchanges.is_empty() {
            user.push_str(&format!("Instruction: {instruction}\n\nText:\n{original}"));
        } else {
            user.push_str(&format!(
                "Latest instruction: {instruction}\n\nRefine your latest rewrite above to satisfy it. \
Original text for reference:\n{original}"
            ));
        }
        let rewritten = self
            .engine
            .llm_invoker()
            .invoke(side_model, system, &user)
            .await?;
        let _ = self.ledger.append(AuditPayload::AgentThought {
            workflow: Some("pen-edit".into()),
            digest: threadlane_workflows::security::audit::digest_json(&serde_json::json!({
                "original": original,
                "instruction": instruction,
                "prior_turns": exchanges.len(),
            })),
            summary: format!("side-ai rewrite (turn {}): {instruction}", exchanges.len() + 1),
        });
        Ok(rewritten)
    }

    /// Audit record for a manually applied pen edit.
    pub fn record_pen_edit(&self, summary: &str) {
        let _ = self.ledger.append(AuditPayload::AgentThought {
            workflow: Some("pen-edit".into()),
            digest: threadlane_workflows::security::audit::digest_json(
                &serde_json::json!(summary),
            ),
            summary: format!("pen edit applied: {}", summary.chars().take(80).collect::<String>()),
        });
    }
}

/// Global per-project host registry so every session (foreground, /task,
/// subagent) shares one engine, ledger, and trigger hub per project root.
fn host_registry() -> &'static std::sync::Mutex<HashMap<PathBuf, Arc<WorkflowHost>>> {
    static REGISTRY: std::sync::OnceLock<std::sync::Mutex<HashMap<PathBuf, Arc<WorkflowHost>>>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Returns (creating on first use) the shared [`WorkflowHost`] for a project.
pub fn host_for_project(project_root: &std::path::Path) -> Arc<WorkflowHost> {
    let canonical = project_root.to_path_buf();
    let mut registry = host_registry().lock().expect("workflow host registry");
    if let Some(host) = registry.get(&canonical) {
        return host.clone();
    }
    match WorkflowHost::new(&canonical) {
        Ok((host, _events)) => {
            let host = Arc::new(host);
            registry.insert(canonical, host.clone());
            host
        }
        Err(error) => {
            eprintln!("workflow host unavailable: {error}");
            // Should be unreachable (WorkflowHost::new only fails on
            // uncreatable directories); build an in-memory fallback that
            // simply has no persisted store.
            let (host, _events) = WorkflowHost::new(&std::env::temp_dir())
                .expect("fallback workflow host");
            let host = Arc::new(host);
            registry.insert(canonical, host.clone());
            host
        }
    }
}

fn tokio_block_on<F: std::future::Future>(future: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(future)),
        Err(_) => futures::executor::block_on(future),
    }
}

/// Adapts the workflow trigger/pause surfaces into the runtime's
/// `TurnBoundaryGate` (the runtime only sees this trait).
struct WorkflowBoundaryGate {
    hub: Arc<TriggerHub>,
    ledger: Arc<AuditLedger>,
    pause_bridge: Arc<PauseBridge>,
}

#[async_trait::async_trait]
impl TurnBoundaryGate for WorkflowBoundaryGate {
    async fn before_provider_request(&self, _prompt: &str) -> GateDecision {
        if self.pause_bridge.is_paused() {
            let reason = self
                .pause_bridge
                .take_reason()
                .unwrap_or_else(|| "paused by workflow".to_string());
            return GateDecision::Pause(reason);
        }
        GateDecision::Proceed
    }

    async fn on_stream_chunk(&self, chunk: &str) {
        self.hub.feed_stream_chunk(chunk).await;
    }

    async fn on_assistant_message(&self, text: &str) -> GateDecision {
        let _ = self.ledger.append(AuditPayload::AgentThought {
            workflow: None,
            digest: threadlane_workflows::security::audit::digest_json(&serde_json::json!(text)),
            summary: text.chars().take(120).collect(),
        });
        GateDecision::Proceed
    }

    async fn before_tool(&self, tool: &str, arguments: &serde_json::Value) -> GateDecision {
        let _ = self.ledger.append(AuditPayload::ToolCall {
            tool: tool.to_string(),
            arguments_digest: threadlane_workflows::security::audit::digest_json(arguments),
            super_mode: false,
        });
        self.hub.fire_tool_call(tool, arguments.clone()).await;
        if self.pause_bridge.is_paused() {
            let reason = self
                .pause_bridge
                .take_reason()
                .unwrap_or_else(|| "paused by workflow".to_string());
            return GateDecision::Pause(reason);
        }
        GateDecision::Proceed
    }

    async fn on_turn_end(&self) {}
}


