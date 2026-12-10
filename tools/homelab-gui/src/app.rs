use crate::askpass::{AskpassBroker, AskpassRequest};
use crate::command::{ActionState, BuiltCommand, ParamValue, build_command};
use crate::config::{AppConfig, ExecutionMode, default_config_path, load_config_from, save_config_to};
use crate::icon;
use crate::runner::{CommandRunner, RunnerEvent};
use crate::schema::{ACTIONS, ActionCategory, ActionDef, ParamKind, actions_for_category};
use crate::tunnel::{TunnelManager, TunnelStatus};
use eframe::egui;
use std::collections::{HashMap, VecDeque};

const MAX_LOG_LINES: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogKind {
    Info,
    Stdout,
    Stderr,
    Error,
}

#[derive(Debug, Clone)]
struct LogEntry {
    kind: LogKind,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunBadge {
    Idle,
    Running,
    Succeeded(i32),
    Failed(Option<i32>),
    Cancelled,
}

struct PendingConfirmation {
    action: &'static ActionDef,
    built: BuiltCommand,
    warning: &'static str,
}

/// Main desktop GUI state implementing `eframe::App`.
pub struct HomelabApp {
    config: AppConfig,
    config_notice: Option<(bool, String)>,
    selected_category: ActionCategory,
    selected_target: &'static str,
    action_states: HashMap<&'static str, ActionState>,
    runner: CommandRunner,
    tunnel: TunnelManager,
    askpass: Option<AskpassBroker>,
    askpass_queue: VecDeque<AskpassRequest>,
    askpass_input: String,
    askpass_reveal: bool,
    askpass_focus_requested: bool,
    sudo_prompt_pending: bool,
    sudo_input: String,
    sudo_reveal: bool,
    sudo_focus_requested: bool,
    brand_logo: egui::TextureHandle,
    logs: VecDeque<LogEntry>,
    auto_scroll: bool,
    run_badge: RunBadge,
    validation_error: Option<String>,
    pending_confirmation: Option<PendingConfirmation>,
}

impl HomelabApp {
    /// Creates the GUI application and loads non-secret preferences from `~/.config/homelab-gui/config.toml`.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (config, config_notice) = match default_config_path() {
            Some(path) => match load_config_from(&path) {
                Ok(cfg) => (cfg, None),
                Err(err) => (AppConfig::default(), Some((true, err))),
            },
            None => (AppConfig::default(), None),
        };

        let mut logs = VecDeque::with_capacity(256);
        let askpass = match AskpassBroker::start(cc.egui_ctx.clone()) {
            Ok(broker) => Some(broker),
            Err(err) => {
                logs.push_back(LogEntry {
                    kind: LogKind::Error,
                    text: format!("SSH askpass disabled: {err}"),
                });
                None
            }
        };

        let mut action_states = HashMap::new();
        for action in ACTIONS {
            action_states.insert(action.target, ActionState::new(action));
        }

        let icon_data = icon::app_icon_data();
        let brand_logo = cc.egui_ctx.load_texture(
            "homelab_brand_logo",
            egui::ColorImage::from_rgba_unmultiplied(
                [icon_data.width as usize, icon_data.height as usize],
                &icon_data.rgba,
            ),
            egui::TextureOptions::LINEAR,
        );

        Self {
            config,
            config_notice,
            selected_category: ActionCategory::Cluster,
            selected_target: "status",
            action_states,
            runner: CommandRunner::new(),
            tunnel: TunnelManager::new(),
            askpass,
            askpass_queue: VecDeque::new(),
            askpass_input: String::new(),
            askpass_reveal: false,
            askpass_focus_requested: false,
            sudo_prompt_pending: false,
            sudo_input: String::new(),
            sudo_reveal: false,
            sudo_focus_requested: false,
            brand_logo,
            logs,
            auto_scroll: true,
            run_badge: RunBadge::Idle,
            validation_error: None,
            pending_confirmation: None,
        }
    }

    fn current_action(&self) -> &'static ActionDef {
        ACTIONS
            .iter()
            .find(|a| a.target == self.selected_target)
            .unwrap_or(&ACTIONS[0])
    }

    fn push_log(&mut self, kind: LogKind, text: impl Into<String>) {
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(LogEntry {
            kind,
            text: text.into(),
        });
    }

    fn drain_background_events(&mut self) {
        self.tunnel.poll();
        if let Some(broker) = &self.askpass {
            let was_empty = self.askpass_queue.is_empty();
            for req in broker.poll_requests() {
                self.askpass_queue.push_back(req);
            }
            if was_empty && !self.askpass_queue.is_empty() {
                self.askpass_input.clear();
                self.askpass_reveal = false;
                self.askpass_focus_requested = false;
            }
        }
        for event in self.runner.poll() {
            match event {
                RunnerEvent::OutputLine { is_stderr, text } => {
                    let kind = if is_stderr {
                        LogKind::Stderr
                    } else {
                        LogKind::Stdout
                    };
                    self.push_log(kind, text);
                }
                RunnerEvent::SudoPasswordRequested => {
                    self.sudo_prompt_pending = true;
                    self.sudo_input.clear();
                    self.sudo_reveal = false;
                    self.sudo_focus_requested = false;
                }
                RunnerEvent::Finished {
                    exit_code,
                    cancelled,
                } => {
                    self.sudo_prompt_pending = false;
                    self.sudo_input.clear();
                    if cancelled {
                        self.run_badge = RunBadge::Cancelled;
                        self.push_log(LogKind::Info, "--- Command cancelled by user ---");
                    } else if exit_code == Some(0) {
                        self.run_badge = RunBadge::Succeeded(0);
                        self.push_log(LogKind::Info, "--- Command finished (exit 0) ---");
                    } else {
                        self.run_badge = RunBadge::Failed(exit_code);
                        let code_str = exit_code
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "signal".to_owned());
                        self.push_log(
                            LogKind::Error,
                            format!("--- Command failed (exit {code_str}) ---"),
                        );
                    }
                }
                RunnerEvent::FailedToStart(msg) => {
                    self.sudo_prompt_pending = false;
                    self.sudo_input.clear();
                    self.run_badge = RunBadge::Failed(None);
                    self.push_log(LogKind::Error, format!("Error: {msg}"));
                }
            }
        }
    }

    fn trigger_action(&mut self, action: &'static ActionDef, ctx: &egui::Context) {
        self.validation_error = None;
        let Some(state) = self.action_states.get(action.target) else {
            return;
        };

        let built = match build_command(action, state, &self.config) {
            Ok(cmd) => cmd,
            Err(err) => {
                self.validation_error = Some(err);
                return;
            }
        };

        if let Some(warning) = action.destructive_warning {
            self.pending_confirmation = Some(PendingConfirmation {
                action,
                built,
                warning,
            });
            return;
        }

        self.execute_built_command(built, ctx);
    }

    fn execute_built_command(&mut self, built: BuiltCommand, ctx: &egui::Context) {
        self.push_log(LogKind::Info, format!("$ {}", built.display_command));
        match self
            .runner
            .start(&built, self.askpass.as_ref(), Some(ctx.clone()))
        {
            Ok(()) => {
                self.run_badge = RunBadge::Running;
                self.validation_error = None;
            }
            Err(err) => {
                self.run_badge = RunBadge::Failed(None);
                self.validation_error = Some(err.clone());
                self.push_log(LogKind::Error, err);
            }
        }
    }

    fn save_config(&mut self) {
        let Some(path) = default_config_path() else {
            self.config_notice = Some((true, "Could not resolve XDG config directory.".to_owned()));
            return;
        };
        match save_config_to(&path, &self.config) {
            Ok(()) => {
                self.config_notice = Some((false, format!("Saved to {}", path.display())));
            }
            Err(err) => {
                self.config_notice = Some((true, err));
            }
        }
    }

    fn render_top_connection_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("connection_bar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.strong("Mode:");
                ui.selectable_value(&mut self.config.mode, ExecutionMode::RemoteSsh, "Remote (SSH)");
                ui.selectable_value(&mut self.config.mode, ExecutionMode::Local, "Local");
                ui.separator();

                match self.config.mode {
                    ExecutionMode::RemoteSsh => {
                        ui.label("SSH Host:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.ssh_host)
                                .desired_width(170.0)
                                .hint_text("root@homelab or alias"),
                        );
                        ui.label("Remote Repo:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.remote_repo_path)
                                .desired_width(190.0)
                                .hint_text("/opt/homelab-infra"),
                        );
                    }
                    ExecutionMode::Local => {
                        ui.label("Local Repo:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.local_repo_path)
                                .desired_width(340.0)
                                .hint_text("/path/to/homelab-infra"),
                        );
                    }
                }

                ui.checkbox(&mut self.config.use_sudo, "sudo").on_hover_text(
                    "Run make with sudo (useful for non-root SSH users reading /etc/rancher/k3s/k3s.yaml or /var/lib/rancher/k3s/storage).",
                );

                if ui.button("Save Profile").clicked() {
                    self.save_config();
                }

                if let Some((is_err, msg)) = &self.config_notice {
                    let color = if *is_err {
                        egui::Color32::LIGHT_RED
                    } else {
                        egui::Color32::LIGHT_GREEN
                    };
                    ui.colored_label(color, msg);
                }
            });

            ui.separator();

            ui.horizontal_wrapped(|ui| {
                ui.strong("SSH Tunnel:");
                ui.label("Local Port");
                ui.add(egui::DragValue::new(&mut self.config.tunnel_local_port).range(1..=65535));
                ui.label("-> Target");
                ui.add(
                    egui::TextEdit::singleline(&mut self.config.tunnel_remote_host)
                        .desired_width(105.0)
                        .hint_text("127.0.0.1"),
                );
                ui.label(":");
                ui.add(egui::DragValue::new(&mut self.config.tunnel_remote_port).range(1..=65535));

                let tunnel_running = matches!(
                    self.tunnel.status(),
                    TunnelStatus::Connecting { .. } | TunnelStatus::Active { .. }
                );
                if tunnel_running {
                    if ui.button("Stop Tunnel").clicked() {
                        self.tunnel.stop();
                    }
                } else if ui.button("Start Tunnel").clicked() {
                    let host = self.config.ssh_host.clone();
                    let local_port = self.config.tunnel_local_port;
                    let remote_host = self.config.tunnel_remote_host.clone();
                    let remote_port = self.config.tunnel_remote_port;
                    self.tunnel.start(
                        &host,
                        local_port,
                        &remote_host,
                        remote_port,
                        self.askpass.as_ref(),
                        Some(ui.ctx().clone()),
                    );
                }

                match self.tunnel.status() {
                    TunnelStatus::Stopped => {
                        ui.colored_label(egui::Color32::GRAY, "● Stopped");
                    }
                    TunnelStatus::Connecting { pid, forward_spec } => {
                        ui.spinner();
                        ui.colored_label(
                            egui::Color32::YELLOW,
                            format!("Connecting ({forward_spec}, pid {pid})..."),
                        );
                    }
                    TunnelStatus::Active { pid, forward_spec } => {
                        ui.colored_label(
                            egui::Color32::LIGHT_GREEN,
                            format!("● Active ({forward_spec}, pid {pid})"),
                        );
                    }
                    TunnelStatus::Error(err) => {
                        ui.colored_label(egui::Color32::LIGHT_RED, format!("● Error: {err}"));
                    }
                }
            });
            ui.add_space(4.0);
        });
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("action_sidebar")
            .resizable(true)
            .default_size(230.0)
            .min_size(190.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.image((self.brand_logo.id(), egui::vec2(26.0, 26.0)));
                    ui.heading("Operations");
                });
                ui.separator();

                for &category in ActionCategory::ALL {
                    let is_selected_cat = self.selected_category == category;
                    let label = if category == ActionCategory::DangerZone {
                        egui::RichText::new(category.label()).color(egui::Color32::from_rgb(240, 115, 115))
                    } else {
                        egui::RichText::new(category.label())
                    };
                    if ui.selectable_label(is_selected_cat, label).clicked() {
                        self.selected_category = category;
                        if let Some(first) = actions_for_category(category).next() {
                            self.selected_target = first.target;
                            self.validation_error = None;
                        }
                    }
                }

                ui.separator();
                ui.label(egui::RichText::new(self.selected_category.label()).strong());
                ui.add_space(4.0);

                egui::ScrollArea::vertical().show(ui, |ui| {
                    for action in actions_for_category(self.selected_category) {
                        let selected = self.selected_target == action.target;
                        let title = if action.destructive_warning.is_some() {
                            egui::RichText::new(format!("{}  [{}]", action.title, action.target))
                                .color(egui::Color32::from_rgb(245, 150, 120))
                        } else {
                            egui::RichText::new(format!("{}  [{}]", action.title, action.target))
                        };
                        if ui.selectable_label(selected, title).clicked() {
                            self.selected_target = action.target;
                            self.validation_error = None;
                        }
                    }
                });
            });
    }

    fn render_output_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("output_panel")
            .resizable(true)
            .default_size(260.0)
            .min_size(150.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.strong("Live Output");
                    match self.run_badge {
                        RunBadge::Idle => {
                            ui.colored_label(egui::Color32::GRAY, "● Idle");
                        }
                        RunBadge::Running => {
                            ui.spinner();
                            ui.colored_label(egui::Color32::YELLOW, "Running...");
                        }
                        RunBadge::Succeeded(code) => {
                            ui.colored_label(egui::Color32::LIGHT_GREEN, format!("● Success ({code})"));
                        }
                        RunBadge::Failed(code) => {
                            let label = code
                                .map(|c| format!("● Failed ({c})"))
                                .unwrap_or_else(|| "● Failed".to_owned());
                            ui.colored_label(egui::Color32::LIGHT_RED, label);
                        }
                        RunBadge::Cancelled => {
                            ui.colored_label(egui::Color32::from_rgb(255, 180, 90), "● Cancelled");
                        }
                    }

                    ui.separator();
                    ui.checkbox(&mut self.auto_scroll, "Auto-scroll");

                    if self.runner.is_running() && ui.button("Stop").clicked() {
                        self.runner.cancel();
                    }

                    if ui.button("Copy Output").clicked() {
                        let text = self
                            .logs
                            .iter()
                            .map(|entry| entry.text.as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.ctx().copy_text(text);
                    }

                    if ui.button("Clear").clicked() {
                        self.logs.clear();
                    }

                    ui.label(
                        egui::RichText::new(format!("{} lines", self.logs.len()))
                            .weak()
                            .small(),
                    );
                });
                ui.separator();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(self.auto_scroll)
                    .show(ui, |ui| {
                        for entry in &self.logs {
                            let color = match entry.kind {
                                LogKind::Info => egui::Color32::from_rgb(130, 195, 255),
                                LogKind::Stdout => ui.visuals().text_color(),
                                LogKind::Stderr => egui::Color32::from_rgb(245, 185, 110),
                                LogKind::Error => egui::Color32::LIGHT_RED,
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&entry.text).monospace().color(color),
                                )
                                .wrap(),
                            );
                        }
                    });
            });
    }

    fn render_action_workspace(&mut self, ui: &mut egui::Ui) {
        let action = self.current_action();

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.heading(action.title);
                    ui.label(
                        egui::RichText::new(format!("make {}", action.target))
                            .monospace()
                            .strong(),
                    );
                    if action.streaming {
                        ui.colored_label(egui::Color32::LIGHT_BLUE, "[Streaming]");
                    }
                    if action.destructive_warning.is_some() {
                        ui.colored_label(
                            egui::Color32::from_rgb(245, 130, 110),
                            "[Confirmation Required]",
                        );
                    }
                });

                ui.label(action.description);
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                if let Some(state) = self.action_states.get_mut(action.target) {
                    egui::Grid::new("action_params_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            for param in action.params {
                                let label_text = if param.required {
                                    format!("{} *", param.label)
                                } else {
                                    param.label.to_owned()
                                };
                                ui.label(label_text).on_hover_text(param.help);

                                let Some(val) = state.values.get_mut(param.key) else {
                                    ui.end_row();
                                    continue;
                                };

                                match (param.kind, val) {
                                    (ParamKind::Text { placeholder }, ParamValue::Text(buf)) => {
                                        ui.add(
                                            egui::TextEdit::singleline(buf)
                                                .desired_width(340.0)
                                                .hint_text(placeholder),
                                        )
                                        .on_hover_text(param.help);
                                    }
                                    (ParamKind::SecretText { placeholder }, ParamValue::Text(buf)) => {
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .desired_width(280.0)
                                                    .hint_text(placeholder)
                                                    .password(!state.reveal_secrets),
                                            )
                                            .on_hover_text(param.help);
                                            let toggle =
                                                if state.reveal_secrets { "Hide" } else { "Show" };
                                            if ui.button(toggle).clicked() {
                                                state.reveal_secrets = !state.reveal_secrets;
                                            }
                                        });
                                    }
                                    (ParamKind::Numeric { min, max, .. }, ParamValue::Number(num)) => {
                                        ui.add(egui::DragValue::new(num).range(min..=max))
                                            .on_hover_text(param.help);
                                    }
                                    (ParamKind::Bool { .. }, ParamValue::Bool(checked)) => {
                                        ui.checkbox(checked, param.help);
                                    }
                                    (ParamKind::Select { options, .. }, ParamValue::Text(selected)) => {
                                        egui::ComboBox::from_id_salt((action.target, param.key))
                                            .selected_text(selected.as_str())
                                            .show_ui(ui, |ui| {
                                                for &opt in options {
                                                    ui.selectable_value(
                                                        selected,
                                                        opt.to_owned(),
                                                        opt,
                                                    );
                                                }
                                            });
                                    }
                                    _ => {}
                                }
                                ui.end_row();
                            }

                            if action.supports_extra_args {
                                ui.label("Extra ARGS").on_hover_text(
                                    "Optional additional CLI flags/tokens appended to ARGS.",
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut state.extra_args)
                                        .desired_width(340.0)
                                        .hint_text("optional extra make ARGS"),
                                );
                                ui.end_row();
                            }
                        });
                }

                ui.add_space(10.0);

                if let Some(state) = self.action_states.get(action.target) {
                    match build_command(action, state, &self.config) {
                        Ok(preview) => {
                            ui.label(
                                egui::RichText::new(format!("Preview: {}", preview.display_command))
                                    .monospace()
                                    .weak()
                                    .small(),
                            );
                        }
                        Err(reason) => {
                            ui.label(
                                egui::RichText::new(format!("Pending input: {reason}"))
                                    .weak()
                                    .small(),
                            );
                        }
                    }
                }

                if let Some(err) = &self.validation_error {
                    ui.add_space(4.0);
                    ui.colored_label(egui::Color32::LIGHT_RED, err);
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let is_running = self.runner.is_running();
                    let run_label = if action.destructive_warning.is_some() {
                        format!("Run {}...", action.target)
                    } else {
                        format!("Run {}", action.target)
                    };

                    let run_btn = if action.destructive_warning.is_some() {
                        egui::Button::new(
                            egui::RichText::new(run_label).color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(165, 45, 45))
                    } else {
                        egui::Button::new(run_label)
                    };

                    if ui.add_enabled(!is_running, run_btn).clicked() {
                        self.trigger_action(action, ui.ctx());
                    }

                    if is_running && ui.button("Stop Running Command").clicked() {
                        self.runner.cancel();
                    }
                });
            });
        });
    }

    fn render_confirmation_modal(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_confirmation.take() else {
            return;
        };

        let mut keep_open = true;
        let mut confirmed = false;

        let response = egui::Modal::new(egui::Id::unique("confirm_destructive_modal")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading(
                egui::RichText::new(format!("Confirm `{}`", pending.action.target))
                    .color(egui::Color32::from_rgb(245, 130, 110)),
            );
            ui.add_space(6.0);
            ui.label(pending.warning);
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Command to execute:").strong());
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&pending.built.display_command)
                        .monospace()
                        .small(),
                )
                .wrap(),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    keep_open = false;
                }
                let confirm_btn = egui::Button::new(
                    egui::RichText::new("Confirm & Execute").color(egui::Color32::WHITE),
                )
                .fill(egui::Color32::from_rgb(175, 45, 45));
                if ui.add(confirm_btn).clicked() {
                    confirmed = true;
                    keep_open = false;
                }
            });
        });

        if response.should_close() {
            keep_open = false;
        }

        if confirmed {
            self.execute_built_command(pending.built, ctx);
        } else if keep_open {
            self.pending_confirmation = Some(pending);
        }
    }

    fn render_askpass_modal(&mut self, ctx: &egui::Context) {
        let Some(req) = self.askpass_queue.pop_front() else {
            return;
        };

        let is_yes_no = req.is_yes_no_prompt();
        let mut answer: Option<Option<String>> = None;

        let response = egui::Modal::new(egui::Id::unique("ssh_askpass_modal")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading("SSH Authentication");
            ui.add_space(6.0);
            ui.add(egui::Label::new(egui::RichText::new(&req.prompt).monospace()).wrap());
            ui.add_space(8.0);

            if is_yes_no {
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        answer = Some(Some("yes".to_owned()));
                    }
                    if ui.button("No").clicked() {
                        answer = Some(Some("no".to_owned()));
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(None);
                    }
                });
            } else {
                let mut enter_pressed = false;
                ui.horizontal(|ui| {
                    let input_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.askpass_input)
                            .desired_width(300.0)
                            .password(!self.askpass_reveal),
                    );
                    if !self.askpass_focus_requested {
                        input_resp.request_focus();
                        self.askpass_focus_requested = true;
                    }
                    if input_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        enter_pressed = true;
                    }
                    let toggle = if self.askpass_reveal { "Hide" } else { "Show" };
                    if ui.button(toggle).clicked() {
                        self.askpass_reveal = !self.askpass_reveal;
                    }
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        answer = Some(None);
                    }
                    if ui.button("Submit").clicked() || enter_pressed {
                        answer = Some(Some(std::mem::take(&mut self.askpass_input)));
                    }
                });
            }
        });

        if response.should_close() && answer.is_none() {
            answer = Some(None);
        }

        match answer {
            Some(reply) => {
                self.askpass_input.clear();
                self.askpass_reveal = false;
                self.askpass_focus_requested = false;
                req.respond(reply);
            }
            None => {
                self.askpass_queue.push_front(req);
            }
        }
    }

    fn render_sudo_modal(&mut self, ctx: &egui::Context) {
        if !self.sudo_prompt_pending {
            return;
        }

        let mut answer: Option<Option<String>> = None;

        let response = egui::Modal::new(egui::Id::unique("sudo_password_modal")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Sudo Authentication");
            ui.add_space(6.0);
            ui.label("Enter sudo password for the target host:");
            ui.add_space(8.0);

            let mut enter_pressed = false;
            ui.horizontal(|ui| {
                let input_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.sudo_input)
                        .desired_width(280.0)
                        .password(!self.sudo_reveal),
                );
                if !self.sudo_focus_requested {
                    input_resp.request_focus();
                    self.sudo_focus_requested = true;
                }
                if input_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    enter_pressed = true;
                }
                let toggle = if self.sudo_reveal { "Hide" } else { "Show" };
                if ui.button(toggle).clicked() {
                    self.sudo_reveal = !self.sudo_reveal;
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    answer = Some(None);
                }
                if ui.button("Submit").clicked() || enter_pressed {
                    answer = Some(Some(std::mem::take(&mut self.sudo_input)));
                }
            });
        });

        if response.should_close() && answer.is_none() {
            answer = Some(None);
        }

        if let Some(reply) = answer {
            self.sudo_prompt_pending = false;
            self.sudo_input.clear();
            self.sudo_reveal = false;
            self.sudo_focus_requested = false;
            self.runner.provide_sudo_password(reply);
        }
    }
}

impl eframe::App for HomelabApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_background_events();
        if self.runner.is_running()
            || matches!(
                self.tunnel.status(),
                TunnelStatus::Connecting { .. } | TunnelStatus::Active { .. }
            )
        {
            // Periodic poll ensures unexpected child/tunnel exits are surfaced promptly even between log lines.
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_top_connection_bar(ui);
        self.render_sidebar(ui);
        self.render_output_panel(ui);
        self.render_action_workspace(ui);
        self.render_confirmation_modal(ui.ctx());
        self.render_askpass_modal(ui.ctx());
        self.render_sudo_modal(ui.ctx());
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        while let Some(req) = self.askpass_queue.pop_front() {
            req.respond(None);
        }
        self.askpass_input.clear();
        self.sudo_prompt_pending = false;
        self.sudo_input.clear();
        self.runner.provide_sudo_password(None);
        self.runner.cancel();
        self.tunnel.stop();
    }
}
