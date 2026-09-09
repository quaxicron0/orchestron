//! Approval decision type shared by the gate and the security layer.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approved,
    Rejected(String),
    /// Super mode: auto-approved, recorded in the audit ledger as such.
    SuperMode,
}
