//! Workflows screen: the n8n-style control surface.
//!
//! Left rail: workflow list with per-workflow run buttons. Center: the node
//! canvas — nodes render at computed positions and glow while executing.
//! Right rail: run history and the super-mode (approval bypass) toggle.
//! Authoring uses a JSON modal (the same schema `create_workflow` emits).

use crate::state::AppState;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Editor as TextEditor, EditorState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Icon, Sizable};
use std::sync::Arc;
use threadlane_workflows::engine::RunEvent;
use threadlane_workflows::WorkflowDefinition;

pub struct WorkflowsView {
    #[allow(dead_code)]
    model: Entity<AppState>,
    host: Arc<threadlane_session::workflows::WorkflowHost>,
    definitions: Vec<WorkflowDefinition>,
    history: Vec<threadlane_workflows::RunHistoryEntry>,
    selected: Option<String>,
    editor_open: bool,
    editor_input: Entity<EditorState>,
    editor_error: Option<String>,
    run_error: Option<String>,
    executing_nodes: Vec<String>,
    running: bool,
    super_mode: bool,
    pan_x: f32,
    pan_y: f32,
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
            editor_open: false,
            editor_input,
            editor_error: None,
            run_error: None,
            executing_nodes: Vec::new(),
            running: false,
            super_mode: false,
            pan_x: 0.0,
            pan_y: 0.0,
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
                            .child(format!("{:?}", definition.trigger.kind)),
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
            .bg(theme.background.opacity(0.5));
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
        for (index, node) in definition.nodes.iter().enumerate() {
            let column = (index % 2) as f32;
            let row = (index / 2) as f32;
            let executing = self.executing_nodes.iter().any(|id| id == &node.id);
            let border = if executing {
                theme.ring
            } else {
                theme.border
            };
            let mut node_card = div()
                .absolute()
                .left(px(24.0 + column * 230.0 + self.pan_x))
                .top(px(24.0 + row * 110.0 + self.pan_y))
                .w(px(200.0))
                .h(px(76.0))
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(theme.muted.opacity(0.4))
                .p_2()
                .flex()
                .flex_col()
                .gap_1();
            if executing {
                node_card = node_card.bg(theme.ring.opacity(0.15));
            }
            node_card = node_card
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .truncate()
                        .child(node.id.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(node.kind.clone()),
                );
            canvas = canvas.child(node_card);
        }
        if definition.nodes.is_empty() {
            canvas = canvas.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.muted_foreground)
                    .text_sm()
                    .child("This workflow has no nodes yet"),
            );
        }
        canvas.into_any_element()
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
            // Center: node canvas.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.render_canvas(cx)),
            )
            // Right rail: history + super mode.
            .child(
                div()
                    .w(px(210.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child("RUN HISTORY"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(self.render_history(cx)),
                    )
                    .child(
                        Button::new("wf-super-mode")
                            .label(if self.super_mode {
                                "Super mode ON"
                            } else {
                                "Super mode OFF"
                            })
                            .when(self.super_mode, |button| button.danger())
                            .when(!self.super_mode, |button| button.outline())
                            .tooltip("Auto-approve gated actions; every decision is audit-logged")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_super_mode(cx);
                            })),
                    ),
            )
            .when(self.editor_open, |root| root.child(self.render_editor(cx)))
    }
}
