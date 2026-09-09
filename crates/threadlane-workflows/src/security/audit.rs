//! Append-only, hash-chained audit ledger ("proof of work" for agent and
//! workflow actions).
//!
//! Every record is one canonical JSON line with:
//! - `seq`: monotonic sequence number
//! - `prev`: SHA-256 of the previous record line (hex), all zeros for genesis
//! - `hash`: SHA-256 of `seq || prev || payload_json`
//!
//! Tampering with any byte breaks the chain and [`AuditLedger::verify`]
//! reports the first bad sequence.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuditRecord {
    pub seq: u64,
    pub prev: String,
    pub hash: String,
    pub payload: AuditPayload,
}

/// Payload stored in one audit record. Tagged JSON uses the `event` key so
/// variant fields (e.g. `NodeExecuted::node_kind`) never collide with it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AuditPayload {
    /// AI reasoning / thought summary (redacted content, digest only).
    AgentThought {
        workflow: Option<String>,
        digest: String,
        summary: String,
    },
    /// A workflow was triggered.
    WorkflowTriggered {
        workflow: String,
        run_id: u64,
        trigger: String,
    },
    /// A workflow run finished.
    WorkflowFinished {
        workflow: String,
        run_id: u64,
        success: bool,
        error: Option<String>,
    },
    /// A node executed inside a run.
    NodeExecuted {
        workflow: String,
        run_id: u64,
        node: String,
        node_kind: String,
        success: bool,
    },
    /// A host command was about to run (the full command line is recorded).
    CommandExecuted {
        workflow: Option<String>,
        command: String,
        exit_code: Option<i32>,
        super_mode: bool,
    },
    /// A network host access.
    NetworkAccess {
        workflow: Option<String>,
        host: String,
        super_mode: bool,
    },
    /// A tool call by the main agent.
    ToolCall {
        tool: String,
        arguments_digest: String,
        super_mode: bool,
    },
    /// A human approval decision.
    ApprovalDecision {
        request: String,
        approved: bool,
        super_mode: bool,
    },
    /// The main agent was paused by a workflow.
    AgentPaused { workflow: String, reason: String },
    /// The main agent resumed.
    AgentResumed { workflow: String },
}

struct LedgerInner {
    file: File,
    next_seq: u64,
    prev_hash: String,
}

pub struct AuditLedger {
    path: PathBuf,
    inner: Mutex<LedgerInner>,
}

impl AuditLedger {
    /// Open (creating if needed) the ledger at `path`.
    pub fn open(path: impl Into<PathBuf>) -> std::io::Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let (next_seq, prev_hash) = Self::scan_tail(&path)?;
        Ok(Self {
            path,
            inner: Mutex::new(LedgerInner {
                file,
                next_seq,
                prev_hash,
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append a record; returns the written record (with computed hash).
    pub fn append(&self, payload: AuditPayload) -> std::io::Result<AuditRecord> {
        let mut inner = self.inner.lock().expect("ledger lock");
        let seq = inner.next_seq;
        let prev = inner.prev_hash.clone();
        let payload_json =
            serde_json::to_string(&payload).map_err(std::io::Error::other)?;
        let hash = chain_hash(seq, &prev, &payload_json);
        let record = AuditRecord {
            seq,
            prev,
            hash,
            payload,
        };
        let line = serde_json::to_string(&record).map_err(std::io::Error::other)?;
        writeln!(inner.file, "{line}")?;
        inner.file.flush()?;
        inner.next_seq += 1;
        inner.prev_hash = record.hash.clone();
        Ok(record)
    }

    /// Walk the whole chain and report the first corrupted sequence, if any.
    pub fn verify(&self) -> Result<(), VerifyError> {
        let file = File::open(&self.path)?;
        let reader = BufReader::new(file);
        let mut expected_seq = 0u64;
        let mut prev = GENESIS_HASH.to_string();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let record: AuditRecord = serde_json::from_str(&line).map_err(|error| {
                VerifyError::Corrupt {
                    seq: expected_seq,
                    reason: format!("unparsable record: {error}"),
                }
            })?;
            if record.seq != expected_seq {
                return Err(VerifyError::Corrupt {
                    seq: expected_seq,
                    reason: format!("expected seq {expected_seq}, found {}", record.seq),
                });
            }
            if record.prev != prev {
                return Err(VerifyError::Corrupt {
                    seq: expected_seq,
                    reason: "prev hash does not match the chain".into(),
                });
            }
            let payload_json = serde_json::to_string(&record.payload)
                .map_err(|error| VerifyError::Corrupt {
                    seq: expected_seq,
                    reason: format!("payload reserialization failed: {error}"),
                })?;
            let computed = chain_hash(record.seq, &record.prev, &payload_json);
            if computed != record.hash {
                return Err(VerifyError::Corrupt {
                    seq: expected_seq,
                    reason: "record hash mismatch (content modified)".into(),
                });
            }
            prev = record.hash.clone();
            expected_seq += 1;
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        Self::scan_tail(&self.path).map(|(seq, _)| seq as usize).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn scan_tail(path: &Path) -> std::io::Result<(u64, String)> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut next_seq = 0u64;
        let mut prev = GENESIS_HASH.to_string();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<AuditRecord>(&line) {
                Ok(record) => {
                    next_seq = record.seq + 1;
                    prev = record.hash;
                }
                // A torn final line (crash mid-append) is ignored for tail
                // scanning; verify() reports it.
                Err(_) => break,
            }
        }
        Ok((next_seq, prev))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    Corrupt { seq: u64, reason: String },
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::Corrupt { seq, reason } => {
                write!(f, "audit ledger corrupt at seq {seq}: {reason}")
            }
        }
    }
}

impl std::error::Error for VerifyError {}

impl From<std::io::Error> for VerifyError {
    fn from(error: std::io::Error) -> Self {
        VerifyError::Corrupt {
            seq: 0,
            reason: format!("io failure during verification: {error}"),
        }
    }
}

/// SHA-256 over `seq || prev || payload_json` (canonical serialization).
pub fn chain_hash(seq: u64, prev: &str, payload_json: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seq.to_le_bytes());
    hasher.update(prev.as_bytes());
    hasher.update(payload_json.as_bytes());
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Convenience: digest of arbitrary JSON (used for redacted payloads).
pub fn digest_json(value: &Value) -> String {
    let json = serde_json::to_string(value).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(json.as_bytes());
    hex(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ledger() -> (tempfile::TempDir, AuditLedger) {
        let dir = tempfile::tempdir().unwrap();
        let ledger = AuditLedger::open(dir.path().join("audit/ledger.jsonl")).unwrap();
        (dir, ledger)
    }

    #[test]
    fn appends_chained_records() {
        let (_dir, ledger) = temp_ledger();
        let first = ledger
            .append(AuditPayload::WorkflowTriggered {
                workflow: "w".into(),
                run_id: 1,
                trigger: "manual".into(),
            })
            .unwrap();
        let second = ledger
            .append(AuditPayload::AgentResumed { workflow: "w".into() })
            .unwrap();
        assert_eq!(first.seq, 0);
        assert_eq!(first.prev, GENESIS_HASH);
        assert_eq!(second.seq, 1);
        assert_eq!(second.prev, first.hash);
        assert_eq!(ledger.len(), 2);
    }

    #[test]
    fn verify_passes_on_intact_chain() {
        let (_dir, ledger) = temp_ledger();
        for i in 0..10 {
            ledger
                .append(AuditPayload::NodeExecuted {
                    workflow: "w".into(),
                    run_id: i,
                    node: format!("n{i}"),
                    node_kind: "noop".into(),
                    success: true,
                })
                .unwrap();
        }
        assert!(ledger.verify().is_ok());
    }

    #[test]
    fn verify_detects_tampering() {
        let (dir, ledger) = temp_ledger();
        for i in 0..5 {
            ledger
                .append(AuditPayload::NodeExecuted {
                    workflow: "w".into(),
                    run_id: i,
                    node: format!("n{i}"),
                    node_kind: "noop".into(),
                    success: true,
                })
                .unwrap();
        }
        drop(ledger);
        // Tamper with record 2's payload.
        let path = dir.path().join("audit/ledger.jsonl");
        let content = std::fs::read_to_string(&path).unwrap();
        let tampered = content
            .lines()
            .enumerate()
            .map(|(index, line)| {
                if index == 2 {
                    line.replace("\"success\":true", "\"success\":false")
                        .replace("noop", "ROOT")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, tampered).unwrap();
        let reopened = AuditLedger::open(&path).unwrap();
        let error = reopened.verify().unwrap_err();
        assert!(matches!(error, VerifyError::Corrupt { seq: 2, .. }));
    }

    #[test]
    fn survives_crash_torn_tail_line() {
        let (dir, ledger) = temp_ledger();
        ledger
            .append(AuditPayload::AgentResumed { workflow: "w".into() })
            .unwrap();
        drop(ledger);
        let path = dir.path().join("audit/ledger.jsonl");
        // Simulate a torn append.
        let mut content = std::fs::read_to_string(&path).unwrap();
        content.push_str("{\"seq\":1,\"prev\":\"ab");
        std::fs::write(&path, content).unwrap();
        let reopened = AuditLedger::open(&path).unwrap();
        assert_eq!(reopened.len(), 1);
        // verify() reports the corrupt tail...
        assert!(reopened.verify().is_err());
        // ...but the next append continues the intact chain (seq 1, torn line overwritten by scan).
        let record = reopened
            .append(AuditPayload::AgentResumed { workflow: "w".into() })
            .unwrap();
        assert_eq!(record.seq, 1);
    }
}
