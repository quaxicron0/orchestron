//! Error types for the workflow engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorkflowError {
    #[error("workflow '{workflow}' node '{node}': {message}")]
    NodeFailed {
        workflow: String,
        node: String,
        message: String,
    },

    #[error("cycle detected in workflow '{0}' involving nodes: {1}")]
    CycleDetected(String, String),

    #[error("workflow '{workflow}' references unknown node '{node}'")]
    UnknownNode { workflow: String, node: String },

    #[error("workflow '{workflow}' has no trigger nodes")]
    NoTrigger { workflow: String },

    #[error("node '{node}' input '{port}': {message}")]
    TypeMismatch {
        node: String,
        port: String,
        message: String,
    },

    #[error("node '{node}' is missing required input '{port}'")]
    MissingInput { node: String, port: String },

    #[error("approval rejected: {0}")]
    ApprovalRejected(String),

    #[error("agent is paused by workflow '{0}'; resume to continue")]
    AgentPaused(String),

    #[error("node '{node}' is disabled by security policy: {policy}")]
    BlockedByPolicy { node: String, policy: String },

    #[error("scope violation: {0}")]
    ScopeViolation(String),

    #[error("engine is shutting down")]
    EngineShutdown,

    #[error("invalid workflow definition: {0}")]
    InvalidDefinition(String),

    #[error("io error: {0}")]
    Io(String),
}

impl From<std::io::Error> for WorkflowError {
    fn from(error: std::io::Error) -> Self {
        WorkflowError::Io(error.to_string())
    }
}

pub type WorkflowResult<T> = Result<T, WorkflowError>;
