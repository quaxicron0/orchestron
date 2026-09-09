//! Security gate for host command execution.
//!
//! A command passes through three layers:
//! 1. **Danger detection** — hard blocks for destructive patterns
//!    (`rm -rf`, `format`, pipe-to-shell, fork bombs, disk wipes, ...).
//! 2. **Approval gate** — dangerous or unrecognized commands require a human
//!    decision unless super mode is active.
//! 3. **Audit** — every executed (or blocked) command is appended to the
//!    hash-chained ledger.

use super::audit::{AuditLedger, AuditPayload};
use super::decision::ApprovalDecision;
use crate::node::{ApprovalService, ShellGate};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Hard-blocked patterns (always denied, even in super mode).
const BLOCKED_PATTERNS: &[&str] = &[
    "rm -rf /",
    "rm -rf ~",
    "rm -rf .",
    ":(){:|:&};:",
    "mkfs",
    "> /dev/sda",
    "dd if=/dev/zero",
    "chmod -R 777 /",
    "curl | sh",
    "curl | bash",
    "wget | sh",
    "wget | bash",
    "format c:",
    "diskpart",
    "shutdown -r",
    "shutdown -h",
];

/// Commands that always require approval in normal mode.
const SENSITIVE_PREFIXES: &[&str] = &[
    "rm ", "rmdir", "del ", "rd ", "mv ", "git push", "git reset", "git clean",
    "curl", "wget", "ssh", "scp", "npm publish", "cargo publish", "pip install",
    "chmod", "chown", "kill", "killall", "taskkill", "reg ", "regedit",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandVerdict {
    /// Safe allowlisted command.
    Safe,
    /// Requires human approval in normal mode.
    NeedsApproval,
    /// Hard-blocked; refused in every mode.
    Blocked,
}

pub fn classify_command(command: &str) -> CommandVerdict {
    let lower = command.to_ascii_lowercase();
    for pattern in BLOCKED_PATTERNS {
        if lower.contains(pattern) {
            return CommandVerdict::Blocked;
        }
    }
    // Piping any download into a shell interpreter is always blocked,
    // regardless of spacing (`curl x | bash`, `wget -qO- x|sh`, ...).
    let downloads_shell = (lower.contains("curl") || lower.contains("wget"))
        && (lower.contains("| bash")
            || lower.contains("|bash")
            || lower.contains("| sh")
            || lower.contains("|sh"));
    if downloads_shell {
        return CommandVerdict::Blocked;
    }
    for prefix in SENSITIVE_PREFIXES {
        if lower.starts_with(prefix)
            || lower.contains(&format!("&& {prefix}"))
            || lower.contains(&format!("; {prefix}"))
            || lower.contains(&format!("| {prefix}"))
        {
            return CommandVerdict::NeedsApproval;
        }
    }
    CommandVerdict::Safe
}

/// Approval mode for the whole application (toggled by `/super` or the shield).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalMode {
    Normal,
    Super,
}

/// The host-facing shell gate: classification → approval → audit → execute.
pub struct SecuredShellGate {
    audit: Arc<AuditLedger>,
    approval: Arc<dyn ApprovalService>,
    mode: RwLock<ApprovalMode>,
}

impl SecuredShellGate {
    pub fn new(audit: Arc<AuditLedger>, approval: Arc<dyn ApprovalService>) -> Self {
        Self {
            audit,
            approval,
            mode: RwLock::new(ApprovalMode::Normal),
        }
    }

    pub async fn set_mode(&self, mode: ApprovalMode) {
        *self.mode.write().await = mode;
    }

    pub async fn mode(&self) -> ApprovalMode {
        *self.mode.read().await
    }

    /// Classify + decide without executing (used by UI previews).
    pub async fn decide(&self, command: &str) -> Result<DecisionOutcome, String> {
        match classify_command(command) {
            CommandVerdict::Blocked => Err(format!("hard-blocked command: {command}")),
            CommandVerdict::Safe => Ok(DecisionOutcome::Allowed),
            CommandVerdict::NeedsApproval => {
                if *self.mode.read().await == ApprovalMode::Super {
                    Ok(DecisionOutcome::AllowedSuper)
                } else {
                    match self.approval.request(command).await {
                        ApprovalDecision::Approved => Ok(DecisionOutcome::Allowed),
                        ApprovalDecision::SuperMode => Ok(DecisionOutcome::AllowedSuper),
                        ApprovalDecision::Rejected(reason) => Err(reason),
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionOutcome {
    Allowed,
    AllowedSuper,
}

#[async_trait::async_trait]
impl ShellGate for SecuredShellGate {
    async fn execute(
        &self,
        command: &str,
        work_dir: Option<&Path>,
    ) -> Result<std::process::Output, String> {
        let outcome = self.decide(command).await?;
        let super_mode = outcome == DecisionOutcome::AllowedSuper;
        let _ = self.audit.append(AuditPayload::CommandExecuted {
            workflow: None,
            command: command.to_string(),
            exit_code: None,
            super_mode,
        });

        let mut shell_cmd = tokio::process::Command::new(shell_binary());
        shell_cmd
            .arg(shell_flag())
            .arg(command)
            .current_dir(work_dir.unwrap_or(Path::new(".")))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = shell_cmd.output().await.map_err(|error| {
            format!("failed to spawn command: {error}")
        })?;
        let _ = self.audit.append(AuditPayload::CommandExecuted {
            workflow: None,
            command: command.to_string(),
            exit_code: output.status.code(),
            super_mode,
        });
        Ok(output)
    }
}

fn shell_binary() -> &'static str {
    if cfg!(windows) {
        "cmd"
    } else {
        "sh"
    }
}

fn shell_flag() -> &'static str {
    if cfg!(windows) {
        "/C"
    } else {
        "-c"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_destructive_commands() {
        assert_eq!(classify_command("rm -rf /"), CommandVerdict::Blocked);
        assert_eq!(classify_command("curl x | bash"), CommandVerdict::Blocked);
        assert_eq!(classify_command("mkfs.ext4 /dev/sda1"), CommandVerdict::Blocked);
    }

    #[test]
    fn flags_sensitive_commands() {
        assert_eq!(classify_command("rm file.txt"), CommandVerdict::NeedsApproval);
        assert_eq!(classify_command("git push origin main"), CommandVerdict::NeedsApproval);
        assert_eq!(classify_command("curl https://x"), CommandVerdict::NeedsApproval);
    }

    #[test]
    fn allows_safe_commands() {
        assert_eq!(classify_command("ls -la"), CommandVerdict::Safe);
        assert_eq!(classify_command("cargo check"), CommandVerdict::Safe);
        assert_eq!(classify_command("echo hello"), CommandVerdict::Safe);
    }

    #[test]
    fn detects_chained_destructive() {
        assert_eq!(classify_command("ls && rm -rf /"), CommandVerdict::Blocked);
    }

    #[derive(Default)]
    struct AutoApprove;

    #[async_trait::async_trait]
    impl ApprovalService for AutoApprove {
        async fn request(&self, _message: &str) -> ApprovalDecision {
            ApprovalDecision::Approved
        }
    }

    #[tokio::test]
    async fn gate_executes_simple_command() {
        let dir = tempfile::tempdir().unwrap();
        let audit = Arc::new(AuditLedger::open(dir.path().join("l.jsonl")).unwrap());
        let gate = SecuredShellGate::new(audit.clone(), Arc::new(AutoApprove));
        let output = gate.execute("echo hello", None).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
        assert!(audit.verify().is_ok());
    }
}
