//! Workflows screen: the n8n-style visual DAG editor.
//!
//! Left rail: workflow list with per-workflow run buttons. Center: the node
//! canvas — a pan/zoom dot-grid where color-coded node cards render at
//! topological positions, connected by orthogonal wires teleporting outputs to
//! inputs, with live execution glow. A toolbar above the canvas manages
//! workflows (new / duplicate / delete / run / super mode) and opens the node
//! palette. Right rail: the selected node's property inspector, else run
//! history. Authoring also supports a JSON modal (the same schema
//! `create_workflow` emits).

use crate::state::AppState;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Editor as TextEditor, EditorState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::spinner::Spinner;
use gpui_component::tag::{Tag, TagVariant};
use gpui_component::{ActiveTheme, Disableable, Icon, IconName, Sizable};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use threadlane_workflows::engine::RunEvent;
use threadlane_workflows::{
    EdgeSpec, NodeSpec, TriggerDefinition, TriggerKind, WorkflowDefinition,
};

/// Canvas layout constants: cards keep a fixed size while pan/zoom move them.
const NODE_CARD_WIDTH: f32 = 216.0;
const NODE_CARD_HEIGHT: f32 = 102.0;
const COLUMN_SPACING: f32 = 266.0;
const ROW_SPACING: f32 = 134.0;
const CANVAS_PADDING: f32 = 28.0;
const DOT_SPACING: f32 = 30.0;
const DOT_COLS: usize = 40;
const DOT_ROWS: usize = 26;

/// One palette entry: registry kind plus the defaults a fresh node needs.
struct NodeCatalogEntry {
    kind: &'static str,
    label: &'static str,
    category: &'static str,
    summary: &'static str,
    params: &'static [(&'static str, &'static str)],
}

const NODE_CATALOG: &[NodeCatalogEntry] = &[
    NodeCatalogEntry {
        kind: "llm_call",
        label: "LLM Call",
        category: "AI",
        summary: "Invoke the side model with a prompt template.",
        params: &[("prompt", "Summarize the input.")],
    },
    NodeCatalogEntry {
        kind: "agent_spawn",
        label: "Agent Spawn",
        category: "AI",
        summary: "Spawn an isolated sub-agent for a task.",
        params: &[("task", "Describe the task for the sub-agent.")],
    },
    NodeCatalogEntry {
        kind: "pause_agent",
        label: "Pause Agent",
        category: "Gate",
        summary: "Pause the main agent at the next boundary.",
        params: &[("reason", "Workflow review checkpoint.")],
    },
    NodeCatalogEntry {
        kind: "resume_agent",
        label: "Resume Agent",
        category: "Gate",
        summary: "Resume a paused main agent.",
        params: &[],
    },
    NodeCatalogEntry {
        kind: "human_approval",
        label: "Human Approval",
        category: "Gate",
        summary: "Ask the user for an approval decision.",
        params: &[("message", "Approve to continue?")],
    },
    NodeCatalogEntry {
        kind: "if_else",
        label: "If / Else",
        category: "Data",
        summary: "Branch on an expression over the inputs.",
        params: &[("expression", "len(output) > 0")],
    },
    NodeCatalogEntry {
        kind: "regex_match",
        label: "Regex Match",
        category: "Data",
        summary: "Extract matches with a regular expression.",
        params: &[("pattern", "(.*)")],
    },
    NodeCatalogEntry {
        kind: "json_parse",
        label: "JSON Parse",
        category: "Data",
        summary: "Parse the input as JSON.",
        params: &[],
    },
    NodeCatalogEntry {
        kind: "template",
        label: "Template",
        category: "Data",
        summary: "Render a text template from inputs.",
        params: &[("template", "{{ input }}")],
    },
    NodeCatalogEntry {
        kind: "join",
        label: "Join",
        category: "Data",
        summary: "Wait for all upstream branches, then continue.",
        params: &[],
    },
    NodeCatalogEntry {
        kind: "shell_command",
        label: "Shell Command",
        category: "Action",
        summary: "Run a host command behind the approval gate.",
        params: &[("command", "echo hello")],
    },
    NodeCatalogEntry {
        kind: "http_request",
        label: "HTTP Request",
        category: "Action",
        summary: "Call an approved HTTP endpoint.",
        params: &[("url", "https://example.com"), ("method", "GET")],
    },
    NodeCatalogEntry {
        kind: "set_state",
        label: "Set State",
        category: "State",
        summary: "Write a value to the shared state bus.",
        params: &[("key", "result"), ("scope", "run")],
    },
    NodeCatalogEntry {
        kind: "get_state",
        label: "Get State",
        category: "State",
        summary: "Read a value from the shared state bus.",
        params: &[("key", "result")],
    },
    NodeCatalogEntry {
        kind: "manual_input",
        label: "Manual Input",
        category: "Input",
        summary: "Wait for a manual payload to continue.",
        params: &[],
    },
    NodeCatalogEntry {
        kind: "noop",
        label: "No-op",
        category: "Input",
        summary: "Pass inputs through unchanged.",
        params: &[],
    },
];

/// Accent lane per node category. Rendered as a thin strip plus a neutral
/// badge, so category stays scannable without a rainbow of semantic badges
/// (badges keep one neutral treatment; the running state pairs its color
/// with a spinner, never color alone).
#[derive(Clone, Copy, PartialEq, Eq)]
enum CategoryAccent {
    Primary,
    Warning,
    Info,
    Success,
    Neutral,
}

fn category_accent(category: &str) -> CategoryAccent {
    match category {
        "AI" => CategoryAccent::Primary,
        "Gate" => CategoryAccent::Warning,
        "Action" => CategoryAccent::Info,
        "State" => CategoryAccent::Success,
        _ => CategoryAccent::Neutral,
    }
}

/// Icon per node category. `ChevronRight` (flow), never `Plus`: a plus next
/// to a badge reads as an add-button rather than a category marker.
fn category_icon(category: &str) -> IconName {
    match category {
        "AI" => IconName::Bot,
        "Gate" => IconName::Pause,
        "Action" => IconName::SquareTerminal,
        "State" => IconName::Settings,
        "Data" => IconName::Search,
        "Input" => IconName::ChevronRight,
        _ => IconName::Info,
    }
}

/// Icon per node kind for the palette and inspector headers.
fn node_kind_icon(kind: &str) -> IconName {
    match kind {
        "llm_call" | "agent_spawn" => IconName::Bot,
        "pause_agent" => IconName::Pause,
        "resume_agent" => IconName::Play,
        "human_approval" => IconName::Info,
        "shell_command" => IconName::SquareTerminal,
        "http_request" => IconName::Globe,
        "set_state" | "get_state" => IconName::Settings,
        "regex_match" | "json_parse" => IconName::Search,
        "template" => IconName::Copy,
        "if_else" => IconName::ChevronsUpDown,
        "manual_input" => IconName::User,
        _ => category_icon(node_category(kind)),
    }
}

fn node_category(kind: &str) -> &'static str {
    NODE_CATALOG
        .iter()
        .find(|entry| entry.kind == kind)
        .map(|entry| entry.category)
        .unwrap_or("Node")
}

fn node_label(kind: &str) -> &str {
    NODE_CATALOG
        .iter()
        .find(|entry| entry.kind == kind)
        .map(|entry| entry.label)
        .unwrap_or(kind)
}

/// One-line preview of the node's most important param.
fn node_summary(node: &NodeSpec) -> String {
    let param = |key: &str| {
        node.params.get(key).map(|value| match value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        })
    };
    let raw = match node.kind.as_str() {
        "llm_call" => param("prompt"),
        "shell_command" => param("command"),
        "http_request" => param("url"),
        "if_else" => param("expression"),
        "regex_match" => param("pattern"),
        "agent_spawn" => param("task"),
        "pause_agent" => param("reason"),
        "human_approval" => param("message"),
        "template" => param("template"),
        "set_state" | "get_state" => param("key"),
        _ => None,
    };
    let summary = raw
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    if summary.is_empty() {
        node_label(&node.kind).to_string()
    } else if summary.len() > 72 {
        format!("{}…", &summary[..72])
    } else {
        summary
    }
}

/// Topological column per node id (fixpoint over edges, capped at N passes so
/// cycles degrade to a deep column instead of hanging the UI).
fn node_levels(definition: &WorkflowDefinition) -> HashMap<String, usize> {
    let mut level: HashMap<String, usize> = definition
        .nodes
        .iter()
        .map(|node| (node.id.clone(), 0))
        .collect();
    for _ in 0..definition.nodes.len() {
        let mut changed = false;
        for edge in &definition.edges {
            let predecessor = level.get(&edge.from).copied().unwrap_or(0);
            if let Some(slot) = level.get_mut(&edge.to) {
                if *slot < predecessor + 1 {
                    *slot = predecessor + 1;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    level
}

pub struct WorkflowsView {
    #[allow(dead_code)]
    model: Entity<AppState>,
    host: Arc<threadlane_session::workflows::WorkflowHost>,
    definitions: Vec<WorkflowDefinition>,
    history: Vec<threadlane_workflows::RunHistoryEntry>,
    selected: Option<String>,
    selected_node: Option<String>,
    delete_node_armed: Option<String>,
    delete_workflow_armed: bool,
    editor_open: bool,
    editor_input: Entity<EditorState>,
    editor_error: Option<String>,
    palette_open: bool,
    run_error: Option<String>,
    action_error: Option<String>,
    executing_nodes: Vec<String>,
    running: bool,
    super_mode: bool,
    pan_x: f32,
    pan_y: f32,
    zoom: f32,
    _events_task: Option<gpui::Task<()>>,
}

impl WorkflowsView {
    pub fn new(
        model: Entity<AppState>,
        host: Arc<threadlane_session::workflows::WorkflowHost>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor_input = cx.new(|cx| {
            EditorState::new(window, cx)
        });
        let mut view = Self {
            model,
            host,
            definitions: Vec::new(),
            history: Vec::new(),
            selected: None,
            selected_node: None,
            delete_node_armed: None,
            delete_workflow_armed: false,
            editor_open: false,
            editor_input,
            editor_error: None,
            palette_open: false,
            run_error: None,
            action_error: None,
            executing_nodes: Vec::new(),
            running: false,
            super_mode: false,
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
            _events_task: None,
        };
        view.reload(cx);
        let events = view.host.engine().subscribe();
        view._events_task = Some(cx.spawn(async move |this, cx| {
            let mut events = events;
            loop {
                match events.recv().await {
                    Ok(event) => {
                        let _ = this.update(cx, |view: &mut Self, cx| {
                            view.on_run_event(event, cx);
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        }));
        view
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let definitions = host.engine().list_definitions().await;
            let history = host.engine().run_history().await;
            let _ = this.update(cx, |view, cx| {
                view.definitions = definitions;
                view.history = history;
                cx.notify();
            });
        })
        .detach();
    }

    fn on_run_event(&mut self, event: RunEvent, cx: &mut Context<Self>) {
        match event {
            RunEvent::RunStarted { .. } => self.running = true,
            RunEvent::NodeStarted { node, .. } => self.executing_nodes.push(node),
            RunEvent::NodeFinished { node, .. } => {
                self.executing_nodes.retain(|id| id != &node);
            }
            RunEvent::RunFinished { .. } => self.running = false,
        }
        self.reload(cx);
    }

    fn run_workflow(&mut self, id: String, cx: &mut Context<Self>) {
        let host = self.host.clone();
        self.run_error = None;
        cx.spawn(async move |this, cx| {
            let result = host.engine().start_run(&id, serde_json::Value::Null).await;
            let _ = this.update(cx, |view, cx| {
                view.run_error = result.err().map(|error| error.to_string());
                view.reload(cx);
            });
        })
        .detach();
    }

    fn toggle_super_mode(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let enable = !self.super_mode;
        cx.spawn(async move |this, cx| {
            host.set_super_mode(enable).await;
            let _ = this.update(cx, |view, cx| {
                view.super_mode = enable;
                cx.notify();
            });
        })
        .detach();
    }

    fn install_editor_json(&mut self, cx: &mut Context<Self>) {
        let text = self.editor_input.read(cx).value().to_string();
        let parsed = serde_json::from_str::<WorkflowDefinition>(&text);
        match parsed {
            Err(error) => self.editor_error = Some(error.to_string()),
            Ok(definition) => {
                let host = self.host.clone();
                cx.spawn(async move |this, cx| {
                    let result = host.install_workflow(definition).await;
                    let _ = this.update(cx, |view, cx| match result {
                        Ok(()) => {
                            view.editor_open = false;
                            view.editor_error = None;
                            view.reload(cx);
                        }
                        Err(error) => {
                            view.editor_error = Some(error);
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn create_workflow(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let mut id = format!("workflow-{}", self.definitions.len() + 1);
        while self.definitions.iter().any(|d| d.id == id) {
            id.push('x');
        }
        let name = format!("Workflow {}", self.definitions.len() + 1);
        self.action_error = None;
        cx.spawn(async move |this, cx| {
            let definition = WorkflowDefinition {
                id: id.clone(),
                name,
                description: String::new(),
                trigger: TriggerDefinition {
                    kind: TriggerKind::Manual,
                    pattern: None,
                    tool_name: None,
                    event: None,
                },
                enabled: true,
                nodes: vec![NodeSpec {
                    id: "start".to_string(),
                    kind: "noop".to_string(),
                    params: BTreeMap::new(),
                }],
                edges: Vec::new(),
            };
            let result = host.install_workflow(definition).await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.selected = Some(id);
                    view.selected_node = Some("start".to_string());
                    view.reload(cx);
                }
                Err(error) => {
                    view.action_error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn duplicate_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let host = self.host.clone();
        self.action_error = None;
        cx.spawn(async move |this, cx| {
            let Some(mut definition) = host.engine().definition(&id).await else {
                let _ = this.update(cx, |view, cx| {
                    view.action_error = Some(format!("Workflow '{id}' no longer exists."));
                    cx.notify();
                });
                return;
            };
            let mut copy_id = format!("{id}-copy");
            let mut counter = 2;
            while host.engine().definition(&copy_id).await.is_some() {
                copy_id = format!("{id}-copy-{counter}");
                counter += 1;
            }
            definition.id = copy_id.clone();
            definition.name = format!("{} copy", definition.name);
            let result = host.install_workflow(definition).await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.selected = Some(copy_id);
                    view.selected_node = None;
                    view.reload(cx);
                }
                Err(error) => {
                    view.action_error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let host = self.host.clone();
        self.action_error = None;
        cx.spawn(async move |this, cx| {
            host.engine().remove_definition(&id).await;
            let store_result = host.store().delete(&id).map_err(|error| error.to_string());
            let _ = this.update(cx, |view, cx| {
                match store_result {
                    Ok(()) => {
                        view.selected = None;
                        view.selected_node = None;
                        view.reload(cx);
                    }
                    Err(error) => {
                        view.action_error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn add_node(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let Some(workflow_id) = self.selected.clone() else {
            return;
        };
        let host = self.host.clone();
        let anchor = self.selected_node.clone();
        self.action_error = None;
        cx.spawn(async move |this, cx| {
            let Some(mut definition) = host.engine().definition(&workflow_id).await else {
                let _ = this.update(cx, |view, cx| {
                    view.action_error =
                        Some(format!("Workflow '{workflow_id}' no longer exists."));
                    cx.notify();
                });
                return;
            };
            let mut node_id = format!("{kind}-{}", definition.nodes.len() + 1);
            let mut counter = definition.nodes.len() + 1;
            while definition.nodes.iter().any(|node| node.id == node_id) {
                counter += 1;
                node_id = format!("{kind}-{counter}");
            }
            let params: BTreeMap<String, serde_json::Value> = NODE_CATALOG
                .iter()
                .find(|entry| entry.kind == kind)
                .map(|entry| {
                    entry
                        .params
                        .iter()
                        .map(|(key, value)| {
                            (key.to_string(), serde_json::Value::String(value.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            definition.nodes.push(NodeSpec {
                id: node_id.clone(),
                kind: kind.to_string(),
                params,
            });
            // Wire the new node after the inspected node (or the last node) so
            // palette inserts extend the graph instead of orphaning the node.
            let from = anchor.or_else(|| definition.nodes.iter().rev().nth(1).map(|n| n.id.clone()));
            if let Some(from) = from {
                if from != node_id {
                    definition.edges.push(EdgeSpec {
                        from,
                        to: node_id.clone(),
                        output: String::new(),
                        input: String::new(),
                    });
                }
            }
            let result = host.install_workflow(definition).await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.palette_open = false;
                    view.selected_node = Some(node_id);
                    view.reload(cx);
                }
                Err(error) => {
                    view.action_error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn delete_node(&mut self, node_id: String, cx: &mut Context<Self>) {
        let Some(workflow_id) = self.selected.clone() else {
            return;
        };
        let host = self.host.clone();
        self.action_error = None;
        cx.spawn(async move |this, cx| {
            let Some(mut definition) = host.engine().definition(&workflow_id).await else {
                return;
            };
            definition.nodes.retain(|node| node.id != node_id);
            definition
                .edges
                .retain(|edge| edge.from != node_id && edge.to != node_id);
            let result = host.install_workflow(definition).await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.selected_node = None;
                    view.reload(cx);
                }
                Err(error) => {
                    view.action_error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_workflow_row(
        &self,
        definition: &WorkflowDefinition,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().colors;
        let selected = self.selected.as_deref() == Some(definition.id.as_str());
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .when(selected, |el| el.bg(theme.muted))
            .hover(|style| style.bg(theme.muted.opacity(0.5)))
            .id(SharedString::from(format!("wf-row-{}", definition.id)))
            .on_click(cx.listener({
                let id = definition.id.clone();
                move |this, _, _, cx| {
                    this.selected = Some(id.clone());
                    this.selected_node = None;
                    this.delete_node_armed = None;
                    this.delete_workflow_armed = false;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(definition.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{:?} · {} nodes",
                                definition.trigger.kind,
                                definition.nodes.len()
                            )),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("wf-run-{}", definition.id)))
                    .label("Run")
                    .xsmall()
                    .on_click(cx.listener({
                        let id = definition.id.clone();
                        move |this, _, _, cx| {
                            this.run_workflow(id.clone(), cx);
                        }
                    })),
            )
            .into_any_element()
    }

    /// Absolute canvas position of a node card (pan + zoom applied).
    fn layout_positions(
        definition: &WorkflowDefinition,
        pan_x: f32,
        pan_y: f32,
        zoom: f32,
    ) -> HashMap<String, (f32, f32)> {
        let levels = node_levels(definition);
        let mut rows_in_level: HashMap<usize, usize> = HashMap::new();
        let mut positions = HashMap::new();
        for node in &definition.nodes {
            let level = levels.get(&node.id).copied().unwrap_or(0);
            let row = rows_in_level.entry(level).or_insert(0);
            let x = (CANVAS_PADDING + level as f32 * COLUMN_SPACING) * zoom + pan_x;
            let y = (CANVAS_PADDING + *row as f32 * ROW_SPACING) * zoom + pan_y;
            *row += 1;
            positions.insert(node.id.clone(), (x, y));
        }
        positions
    }

    fn render_dots(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().colors;
        let offset_x = self.pan_x % DOT_SPACING;
        let offset_y = self.pan_y % DOT_SPACING;
        let mut dots = Vec::with_capacity(DOT_COLS * DOT_ROWS);
        for col in 0..DOT_COLS {
            for row in 0..DOT_ROWS {
                dots.push(
                    div()
                        .absolute()
                        .left(px(offset_x + col as f32 * DOT_SPACING))
                        .top(px(offset_y + row as f32 * DOT_SPACING))
                        .w(px(2.0))
                        .h(px(2.0))
                        .rounded_full()
                        .bg(theme.muted_foreground.opacity(0.22))
                        .into_any_element(),
                );
            }
        }
        dots
    }

    fn render_wire(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        output: &str,
        live: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().colors;
        let (x1, y1) = (from.0 + NODE_CARD_WIDTH, from.1 + NODE_CARD_HEIGHT / 2.0);
        let (x2, y2) = (to.0, to.1 + NODE_CARD_HEIGHT / 2.0);
        let color = if live {
            theme.ring
        } else {
            theme.muted_foreground.opacity(0.45)
        };
        let mid_x = (x1 + x2) / 2.0;
        let mut segments = vec![
            div()
                .absolute()
                .left(px(x1.min(mid_x)))
                .top(px(y1 - 1.0))
                .w(px((mid_x - x1).abs().max(2.0)))
                .h(px(2.0))
                .bg(color)
                .into_any_element(),
            div()
                .absolute()
                .left(px(mid_x - 1.0))
                .top(px(y1.min(y2)))
                .w(px(2.0))
                .h(px((y2 - y1).abs().max(2.0)))
                .bg(color)
                .into_any_element(),
            div()
                .absolute()
                .left(px(mid_x.min(x2)))
                .top(px(y2 - 1.0))
                .w(px((x2 - mid_x).abs().max(2.0)))
                .h(px(2.0))
                .bg(color)
                .into_any_element(),
        ];
        if !output.is_empty() && output != "output" {
            segments.push(
                div()
                    .absolute()
                    .left(px(mid_x + 4.0))
                    .top(px((y1 + y2) / 2.0 - 8.0))
                    .text_xs()
                    .px_1()
                    .rounded_sm()
                    .bg(theme.muted.opacity(0.85))
                    .text_color(theme.muted_foreground)
                    .child(output.to_string())
                    .into_any_element(),
            );
        }
        segments
    }

    fn render_node_card(
        &self,
        node: &NodeSpec,
        position: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().colors;
        let executing = self.executing_nodes.iter().any(|id| id == &node.id);
        let selected = self.selected_node.as_deref() == Some(node.id.as_str());
        let category = node_category(&node.kind);
        let accent = match category_accent(category) {
            CategoryAccent::Primary => theme.primary,
            CategoryAccent::Warning => theme.warning,
            CategoryAccent::Info => theme.info,
            CategoryAccent::Success => theme.success,
            CategoryAccent::Neutral => theme.muted_foreground.opacity(0.5),
        };
        let border = if selected {
            theme.primary
        } else if executing {
            theme.ring
        } else {
            theme.border
        };
        let (x, y) = position;
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(NODE_CARD_WIDTH))
            .h(px(NODE_CARD_HEIGHT))
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(theme.title_bar)
            .when(selected, |el| el.bg(theme.muted.opacity(0.35)))
            .when(executing, |el| el.bg(theme.ring.opacity(0.1)))
            .flex()
            .flex_row()
            .overflow_hidden()
            .id(SharedString::from(format!("wf-node-{}", node.id)))
            .cursor_pointer()
            .on_click(cx.listener({
                let id = node.id.clone();
                move |this, _, _, cx| {
                    this.selected_node = Some(id.clone());
                    cx.notify();
                }
            }))
            // Category accent strip.
            .child(div().w(px(3.0)).h_full().flex_none().bg(accent))
            // Input pin (left) and output pin (right).
            .child(
                div()
                    .absolute()
                    .left(px(-2.0))
                    .top(px(NODE_CARD_HEIGHT / 2.0 - 6.0))
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded_full()
                    .border_2()
                    .border_color(theme.primary)
                    .bg(theme.background),
            )
            .child(
                div()
                    .absolute()
                    .left(px(NODE_CARD_WIDTH - 10.0))
                    .top(px(NODE_CARD_HEIGHT / 2.0 - 6.0))
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded_full()
                    .border_2()
                    .border_color(theme.background)
                    .bg(theme.primary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_1()
                    .px_2p5()
                    .py_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Icon::new(node_kind_icon(&node.kind))
                                    .xsmall()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(node.id.clone()),
                            )
                            .children(executing.then(|| {
                                Spinner::new()
                                    .xsmall()
                                    .color(theme.primary)
                                    .into_any_element()
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Tag::new()
                                    .child(node_label(&node.kind).to_string())
                                    .with_variant(TagVariant::Secondary)
                                    .small(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(node_summary(node)),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_canvas(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().colors;
        let selected = self
            .definitions
            .iter()
            .find(|definition| Some(definition.id.as_str()) == self.selected.as_deref());
        let mut canvas = div()
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background.opacity(0.5))
            .children(self.render_dots(cx));
        let Some(definition) = selected else {
            return canvas
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .text_sm()
                        .child("Select a workflow to open it on the canvas"),
                )
                .into_any_element();
        };
        let positions =
            Self::layout_positions(definition, self.pan_x, self.pan_y, self.zoom);
        // Wires first (under the cards).
        for edge in &definition.edges {
            if let (Some(from), Some(to)) = (
                positions.get(&edge.from),
                positions.get(&edge.to),
            ) {
                let live = self.executing_nodes.iter().any(|id| id == &edge.from)
                    || self.executing_nodes.iter().any(|id| id == &edge.to);
                canvas = canvas.children(self.render_wire(*from, *to, &edge.output, live, cx));
            }
        }
        for node in &definition.nodes {
            let position = positions
                .get(&node.id)
                .copied()
                .unwrap_or((CANVAS_PADDING + self.pan_x, CANVAS_PADDING + self.pan_y));
            canvas = canvas.child(self.render_node_card(node, position, cx));
        }
        if definition.nodes.is_empty() {
            canvas = canvas.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Network)
                            .large()
                            .text_color(theme.muted_foreground.opacity(0.6)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("No nodes yet"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Add the first node to start the graph."),
                    )
                    .child(
                        Button::new("wf-empty-add-node")
                            .icon(IconName::Plus)
                            .label("Add node…")
                            .small()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.palette_open = true;
                                cx.notify();
                            })),
                    ),
            );
        }
        // Zoom / pan control cluster (top-right overlay).
        let zoom_label = format!("{}%", (self.zoom * 100.0).round() as u32);
        canvas = canvas.child(
            div()
                .absolute()
                .top(px(8.0))
                .right(px(8.0))
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background.opacity(0.92))
                .child(
                    Button::new("wf-zoom-out")
                        .icon(IconName::Minus)
                        .xsmall()
                        .ghost()
                        .tooltip("Zoom out")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom = (this.zoom - 0.1).clamp(0.4, 2.0);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .w(px(44.0))
                        .flex()
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .child(zoom_label),
                )
                .child(
                    Button::new("wf-zoom-in")
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .tooltip("Zoom in")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom = (this.zoom + 0.1).clamp(0.4, 2.0);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wf-zoom-reset")
                        .label("1:1")
                        .xsmall()
                        .ghost()
                        .tooltip("Reset zoom and pan")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom = 1.0;
                            this.pan_x = 0.0;
                            this.pan_y = 0.0;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wf-zoom-fit")
                        .icon(IconName::Maximize)
                        .xsmall()
                        .ghost()
                        .tooltip("Fit to view")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom = 1.0;
                            this.pan_x = 0.0;
                            this.pan_y = 0.0;
                            cx.notify();
                        })),
                ),
        );
        // Pan cluster (bottom-right overlay).
        canvas = canvas.child(
            div()
                .absolute()
                .bottom(px(8.0))
                .right(px(8.0))
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background.opacity(0.92))
                .child(
                    Button::new("wf-pan-left")
                        .icon(IconName::ChevronLeft)
                        .xsmall()
                        .ghost()
                        .tooltip("Pan left")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pan_x += 48.0;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wf-pan-right")
                        .icon(IconName::ChevronRight)
                        .xsmall()
                        .ghost()
                        .tooltip("Pan right")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pan_x -= 48.0;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wf-pan-up")
                        .icon(IconName::ChevronUp)
                        .xsmall()
                        .ghost()
                        .tooltip("Pan up")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pan_y += 48.0;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wf-pan-down")
                        .icon(IconName::ChevronDown)
                        .xsmall()
                        .ghost()
                        .tooltip("Pan down")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pan_y -= 48.0;
                            cx.notify();
                        })),
                ),
        );
        canvas.into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().colors;
        let has_selection = self.selected.is_some();
        let workflow_name = self
            .selected
            .as_deref()
            .and_then(|id| self.definitions.iter().find(|d| d.id == id))
            .map(|d| d.name.clone())
            .unwrap_or_default();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("wf-create")
                            .icon(IconName::Plus)
                            .label("New")
                            .small()
                            .tooltip("Create a new workflow")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.delete_workflow_armed = false;
                                this.create_workflow(cx);
                            })),
                    )
                    .child(
                        Button::new("wf-add-node")
                            .icon(IconName::Plus)
                            .label("Add node…")
                            .small()
                            .outline()
                            .disabled(!has_selection)
                            .tooltip("Pick a node from the catalog and insert it")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.palette_open = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("wf-duplicate")
                            .label("Duplicate")
                            .small()
                            .outline()
                            .disabled(!has_selection)
                            .tooltip("Duplicate the selected workflow")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.delete_workflow_armed = false;
                                this.duplicate_selected(cx);
                            })),
                    )
                    .child(
                        Button::new("wf-delete")
                            .icon(IconName::Delete)
                            .label(if self.delete_workflow_armed {
                                "Confirm delete"
                            } else {
                                "Delete"
                            })
                            .small()
                            .when(self.delete_workflow_armed, |button| button.danger())
                            .when(!self.delete_workflow_armed, |button| button.ghost())
                            .disabled(!has_selection)
                            .tooltip(if workflow_name.is_empty() {
                                "Delete the selected workflow".to_string()
                            } else {
                                format!("Delete “{workflow_name}” and its file")
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.delete_workflow_armed {
                                    this.delete_workflow_armed = false;
                                    this.delete_selected(cx);
                                } else {
                                    this.delete_workflow_armed = true;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().flex_1().min_w_0())
                    .child(
                        Button::new("wf-toolbar-run")
                            .icon(IconName::Play)
                            .label(if self.running { "Running…" } else { "Run" })
                            .small()
                            .primary()
                            .disabled(!has_selection || self.running)
                            .tooltip("Run the selected workflow")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(id) = this.selected.clone() {
                                    this.delete_workflow_armed = false;
                                    this.run_workflow(id, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("wf-super-mode")
                            .label(if self.super_mode {
                                "Super mode on"
                            } else {
                                "Super mode off"
                            })
                            .small()
                            .when(self.super_mode, |button| button.danger())
                            .when(!self.super_mode, |button| button.outline())
                            .tooltip(
                                "Auto-approve gated actions; every decision is audit-logged",
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_super_mode(cx);
                            })),
                    ),
            )
            // Errors get their own truncated row: inline text here used to
            // overflow the column and collide with the inspector header.
            .children(self.action_error.as_ref().map(|error| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .bg(theme.danger.opacity(0.08))
                    .border_1()
                    .border_color(theme.danger.opacity(0.35))
                    .px_2()
                    .py_1()
                    .child(
                        Icon::new(IconName::CircleX)
                            .xsmall()
                            .text_color(theme.danger)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.danger)
                            .truncate()
                            .child(error.clone()),
                    )
                    .into_any_element()
            }))
            .into_any_element()
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().colors;
        let selected = self
            .definitions
            .iter()
            .find(|definition| Some(definition.id.as_str()) == self.selected.as_deref());
        let node = selected.and_then(|definition| {
            self.selected_node.as_deref().and_then(|id| {
                definition
                    .nodes
                    .iter()
                    .find(|node| node.id == id)
                    .map(|node| (definition, node))
            })
        });
        let Some((definition, node)) = node else {
            return self.render_history(cx);
        };
        let category = node_category(&node.kind);
        let incoming: Vec<&EdgeSpec> = definition
            .edges
            .iter()
            .filter(|edge| edge.to == node.id)
            .collect();
        let outgoing: Vec<&EdgeSpec> = definition
            .edges
            .iter()
            .filter(|edge| edge.from == node.id)
            .collect();
        let delete_armed =
            self.delete_node_armed.as_deref() == Some(node.id.as_str());
        let mut panel = div().flex().flex_col().gap_3();
        // Header: identity + close. One focal title, muted eyebrow.
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("Inspector"),
                        )
                        .child(
                            Button::new("wf-inspector-close")
                                .icon(IconName::Close)
                                .xsmall()
                                .ghost()
                                .tooltip("Close inspector")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.selected_node = None;
                                    this.delete_node_armed = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(node_kind_icon(&node.kind))
                                .small()
                                .text_color(theme.foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .truncate()
                                .child(node.id.clone()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Tag::new()
                                .child(node_label(&node.kind).to_string())
                                .with_variant(TagVariant::Secondary)
                                .small(),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(category),
                        ),
                ),
        );
        // Parameters section, separated by a hairline — not a nested card.
        let mut params_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .pt_3()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(if node.params.is_empty() {
                        "Parameters · none".to_string()
                    } else {
                        format!("Parameters · {}", node.params.len())
                    }),
            );
        if node.params.is_empty() {
            params_section = params_section.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(node_summary(node)),
            );
        } else {
            for (key, value) in &node.params {
                let display = match value {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                params_section = params_section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(key.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .rounded_md()
                                .bg(theme.muted.opacity(0.4))
                                .px_2()
                                .py_1()
                                .text_color(theme.foreground)
                                .child(display),
                        ),
                );
            }
        }
        panel = panel.child(params_section);
        // Wires section: peers with branch labels where they fan out.
        fn edge_from(edge: &EdgeSpec) -> &String {
            &edge.from
        }
        fn edge_to(edge: &EdgeSpec) -> &String {
            &edge.to
        }
        if !incoming.is_empty() || !outgoing.is_empty() {
            let mut wires_section = div()
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(theme.border)
                .pt_3()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child("Wires"),
                );
            let groups: [(&str, &Vec<&EdgeSpec>, fn(&EdgeSpec) -> &String); 2] = [
                ("Inputs", &incoming, edge_from),
                ("Outputs", &outgoing, edge_to),
            ];
            for (label, edges, peer) in groups {
                if edges.is_empty() {
                    continue;
                }
                let mut group = div().flex().flex_col().gap_1().child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{label} · {}", edges.len())),
                );
                for edge in edges {
                    let mut row = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(
                            div()
                                .size(px(6.0))
                                .rounded_full()
                                .bg(theme.primary)
                                .flex_none(),
                        )
                        .child(peer(edge).clone());
                    if !edge.output.is_empty() && edge.output != "output" {
                        row = row.child(
                            Tag::new()
                                .child(edge.output.clone())
                                .with_variant(TagVariant::Secondary)
                                .small(),
                        );
                    }
                    group = group.child(row);
                }
                wires_section = wires_section.child(group);
            }
            panel = panel.child(wires_section);
        }
        // Danger zone: two-click confirm names the object, no modal needed.
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(theme.border)
                .pt_3()
                .child(
                    Button::new(SharedString::from(format!("wf-delete-node-{}", node.id)))
                        .icon(IconName::Delete)
                        .label(if delete_armed {
                            "Confirm delete node"
                        } else {
                            "Delete node"
                        })
                        .small()
                        .when(delete_armed, |button| button.danger())
                        .when(!delete_armed, |button| button.ghost())
                        .tooltip(format!("Remove “{}” and its wires", node.id))
                        .on_click(cx.listener({
                            let id = node.id.clone();
                            move |this, _, _, cx| {
                                if this.delete_node_armed.as_deref() == Some(id.as_str()) {
                                    this.delete_node_armed = None;
                                    this.delete_node(id.clone(), cx);
                                } else {
                                    this.delete_node_armed = Some(id.clone());
                                    cx.notify();
                                }
                            }
                        })),
                ),
        );
        panel.into_any_element()
    }

    fn render_palette(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().colors;
        let mut categories: Vec<&str> = Vec::new();
        for entry in NODE_CATALOG {
            if !categories.contains(&entry.category) {
                categories.push(entry.category);
            }
        }
        let mut list = div().flex().flex_col().gap_3();
        for category in categories {
            let mut section = div().flex().flex_col().gap_1().child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(category),
            );
            for entry in NODE_CATALOG.iter().filter(|e| e.category == category) {
                section = section.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .hover(|style| style.bg(theme.muted.opacity(0.5)))
                        .child(
                            Icon::new(node_kind_icon(entry.kind))
                                .small()
                                .text_color(theme.muted_foreground)
                                .flex_none(),
                        )
                        .child(
                            div().flex_1().min_w_0().flex().flex_col().child(
                                div()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child(entry.label),
                            ).child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(entry.summary),
                            ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("wf-add-{}", entry.kind)))
                                .label("Add")
                                .xsmall()
                                .on_click(cx.listener({
                                    let kind = entry.kind;
                                    move |this, _, _, cx| {
                                        this.add_node(kind, cx);
                                    }
                                })),
                        ),
                );
            }
            list = list.child(section);
        }
        div()
            .absolute()
            .inset_0()
            .bg(theme.background.opacity(0.6))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(460.0))
                    .max_h(px(560.0))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child("Add Node"),
                            )
                            .child(
                                Button::new("wf-palette-close")
                                    .icon(IconName::Close)
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.palette_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(list),
                    ),
            )
            .into_any_element()
    }

    fn render_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().colors;
        let mut list = div().flex().flex_col().gap_1();
        for entry in self.history.iter().rev().take(30) {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .px_1()
                    .child(
                        div()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(format!("#{} {}", entry.run_id, entry.workflow)),
                    )
                    .child(
                        div().text_color(match entry.success {
                            Some(true) => theme.success,
                            Some(false) => theme.danger,
                            None => theme.muted_foreground,
                        }).child(match entry.success {
                            Some(true) => "ok",
                            Some(false) => "failed",
                            None => "run",
                        }),
                    ),
            );
        }
        if self.history.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No runs yet"),
            );
        }
        list.into_any_element()
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().colors;
        div()
            .absolute()
            .inset_0()
            .bg(theme.background.opacity(0.94))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child("Workflow definition (JSON)"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(TextEditor::new(&self.editor_input).h_full().text_sm()),
            )
            .children(self.editor_error.as_ref().map(|error| {
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error.clone())
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("wf-editor-cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.editor_open = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("wf-editor-install")
                            .label("Install")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.install_editor_json(cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Render for WorkflowsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .p_2()
            .bg(theme.background)
            // Left rail: workflow list.
            .child(
                div()
                    .w(px(240.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("WORKFLOWS"),
                            )
                            .child(
                                Button::new("wf-new")
                                    .icon(Icon::default().path("icons/tabs/editor.svg"))
                                    .xsmall()
                                    .ghost()
                                    .tooltip("Author a workflow (JSON)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editor_open = true;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(
                                self.definitions
                                    .iter()
                                    .map(|definition| self.render_workflow_row(definition, cx))
                                    .collect::<Vec<_>>(),
                            )
                            .when(self.definitions.is_empty(), |list| {
                                list.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(
                                            "No workflows yet — author one with + or ask the agent to create one.",
                                        ),
                                )
                            }),
                    )
                    .children(self.run_error.as_ref().map(|error| {
                        div()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(format!("Run failed to start: {error}"))
                    })),
            )
            // Center: management toolbar above the node canvas.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.render_toolbar(cx))
                    .child(self.render_canvas(cx)),
            )
            // Right rail: node inspector (when a node is selected), else run
            // history. The super-mode toggle lives in the toolbar above.
            .child(
                div()
                    .w(px(230.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(if self.selected_node.is_some() {
                                "INSPECTOR"
                            } else {
                                "RUN HISTORY"
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(self.render_inspector(cx)),
                    ),
            )
            .when(self.editor_open, |root| root.child(self.render_editor(cx)))
            .when(self.palette_open, |root| root.child(self.render_palette(cx)))
    }
}
