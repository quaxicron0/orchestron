//! threadlane-workflows: n8n-style DAG workflow engine.
//!
//! - [`dag`]: JSON authoring model, validation, parallel-level compilation
//! - [`node`]: node trait, execution context, service traits
//! - [`nodes`]: built-in node implementations
//! - [`engine`]: parallel dataflow executor and run events
//! - [`state`]: DashMap-backed concurrent state bus
//! - [`triggers`]: manual / chat-event / text-detected / tool-call triggers
//! - [`security`]: hash-chained audit ledger, approval gate, command firewall
//! - [`store`]: workflow JSON persistence

pub mod dag;
pub mod engine;
pub mod error;
pub mod intercept;
pub mod node;
pub mod nodes;
pub mod security;
pub mod state;
pub mod store;
pub mod test_support;
pub mod triggers;

pub use dag::{
    CompiledWorkflow, EdgeSpec, NodeSpec, PortType, TriggerDefinition, TriggerKind,
    WorkflowDefinition,
};
pub use engine::{RunEvent, RunHistoryEntry, WorkflowEngine};
pub use error::{WorkflowError, WorkflowResult};
pub use intercept::{AgentGateState, AgentInterceptor, BoundaryDecision, PauseReason};
pub use node::{
    AgentControl, AgentSpawner, ApprovalService, HttpInvoker, LlmInvoker, NodeContext,
    NodeDescription, NodeOutcome, NodePayload, NodeServices, ShellGate, WorkflowNode,
};
pub use security::audit::{AuditLedger, AuditPayload, VerifyError};
pub use security::decision::ApprovalDecision;
pub use security::gate::{ApprovalMode, SecuredShellGate};
pub use state::{StateBus, StateScope};
pub use store::WorkflowStore;
pub use triggers::TriggerHub;
