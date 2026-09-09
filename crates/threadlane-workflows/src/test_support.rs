//! Null-service stubs used by in-crate tests.

use crate::node::{AgentControl, AgentSpawner, ApprovalService, HttpInvoker, LlmInvoker, ShellGate};
use crate::security::ApprovalDecision;

pub struct NullLlm;
#[async_trait::async_trait]
impl LlmInvoker for NullLlm {
    async fn invoke(&self, _model: &str, _system: &str, _user: &str) -> Result<String, String> {
        Ok("null".into())
    }
}

pub struct NullAgent;
#[async_trait::async_trait]
impl AgentControl for NullAgent {
    async fn pause(&self, _reason: &str) -> Result<(), String> {
        Ok(())
    }
    async fn resume(&self) -> Result<(), String> {
        Ok(())
    }
    async fn is_paused(&self) -> bool {
        false
    }
}

pub struct NullShell;
#[async_trait::async_trait]
impl ShellGate for NullShell {
    async fn execute(
        &self,
        _command: &str,
        _work_dir: Option<&std::path::Path>,
    ) -> Result<std::process::Output, String> {
        Err("null shell".into())
    }
}

pub struct NullHttp;
#[async_trait::async_trait]
impl HttpInvoker for NullHttp {
    async fn request(&self, _method: &str, _url: &str, _body: &str) -> Result<(u16, String), String> {
        Ok((200, "{}".into()))
    }
}

pub struct NullApproval;
#[async_trait::async_trait]
impl ApprovalService for NullApproval {
    async fn request(&self, _message: &str) -> ApprovalDecision {
        ApprovalDecision::Approved
    }
}

pub struct NullSpawner;
#[async_trait::async_trait]
impl AgentSpawner for NullSpawner {
    async fn spawn(&self, _task: &str, _model: &str, _tools: &str) -> Result<String, String> {
        Ok("null".into())
    }
}
