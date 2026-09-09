//! Workflow definitions persisted as JSON under `<project>/.threadlane/workflows/`.
//!
//! One file per workflow (`<id>.json`), written atomically (tmp + rename) so
//! concurrent engine reads never observe a partial definition.

use crate::dag::WorkflowDefinition;
use crate::error::{WorkflowError, WorkflowResult};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct WorkflowStore {
    root: PathBuf,
    lock: Mutex<()>,
}

impl WorkflowStore {
    pub fn open(project_root: &Path) -> WorkflowResult<Self> {
        let root = project_root.join(".threadlane").join("workflows");
        std::fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            lock: Mutex::new(()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn save(&self, definition: &WorkflowDefinition) -> WorkflowResult<PathBuf> {
        let _guard = self.lock.lock().expect("store lock");
        let target = self.root.join(format!("{}.json", definition.id));
        let tmp = self.root.join(format!("{}.json.tmp", definition.id));
        let json = serde_json::to_vec_pretty(definition)
            .map_err(|error| WorkflowError::InvalidDefinition(error.to_string()))?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &target)?;
        Ok(target)
    }

    pub fn load(&self, id: &str) -> WorkflowResult<WorkflowDefinition> {
        let path = self.root.join(format!("{id}.json"));
        let bytes = std::fs::read(&path)
            .map_err(|_| WorkflowError::InvalidDefinition(format!("workflow '{id}' not found")))?;
        serde_json::from_slice(&bytes)
            .map_err(|error| WorkflowError::InvalidDefinition(error.to_string()))
    }

    pub fn delete(&self, id: &str) -> WorkflowResult<()> {
        let _guard = self.lock.lock().expect("store lock");
        let path = self.root.join(format!("{id}.json"));
        std::fs::remove_file(path).map_err(WorkflowError::from)
    }

    pub fn list(&self) -> Vec<WorkflowDefinition> {
        let mut definitions = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return definitions;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(definition) = serde_json::from_slice::<WorkflowDefinition>(&bytes) {
                    definitions.push(definition);
                }
            }
        }
        definitions.sort_by(|a, b| a.id.cmp(&b.id));
        definitions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag::{NodeSpec, TriggerDefinition, TriggerKind};
    use std::collections::BTreeMap;

    fn sample(id: &str) -> WorkflowDefinition {
        WorkflowDefinition {
            id: id.into(),
            name: "sample".into(),
            description: String::new(),
            trigger: TriggerDefinition {
                kind: TriggerKind::Manual,
                pattern: None,
                tool_name: None,
                event: None,
            },
            enabled: true,
            nodes: vec![NodeSpec {
                id: "a".into(),
                kind: "manual_input".into(),
                params: BTreeMap::new(),
            }],
            edges: vec![],
        }
    }

    #[test]
    fn save_load_list_delete_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = WorkflowStore::open(dir.path()).unwrap();
        store.save(&sample("alpha")).unwrap();
        store.save(&sample("beta")).unwrap();
        let loaded = store.load("alpha").unwrap();
        assert_eq!(loaded.id, "alpha");
        let list = store.list();
        assert_eq!(list.len(), 2);
        store.delete("alpha").unwrap();
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn load_missing_is_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = WorkflowStore::open(dir.path()).unwrap();
        assert!(store.load("ghost").is_err());
    }
}
