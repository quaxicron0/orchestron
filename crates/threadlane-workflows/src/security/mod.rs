//! Security layer: approval decisions, hash-chained audit ledger, and the
//! host command gate.

pub mod audit;
pub mod decision;
pub mod gate;

pub use audit::{AuditLedger, AuditPayload, VerifyError};
pub use decision::ApprovalDecision;
pub use gate::{ApprovalMode, CommandVerdict, SecuredShellGate};
