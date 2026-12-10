use crate::config::{AppConfig, ExecutionMode};
use crate::schema::{ActionDef, ParamEncoding, ParamKind};
use std::collections::HashMap;
use std::path::PathBuf;

/// Runtime parameter value held in UI state for an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamValue {
    Text(String),
    Bool(bool),
    Number(u32),
}

impl ParamValue {
    /// Creates the default runtime value corresponding to a schema `ParamKind`.
    pub fn from_kind(kind: ParamKind) -> Self {
        match kind {
            ParamKind::Text { .. } | ParamKind::SecretText { .. } => Self::Text(String::new()),
            ParamKind::Numeric { default, .. } => Self::Number(default),
            ParamKind::Bool { default } => Self::Bool(default),
            ParamKind::Select { default, .. } => Self::Text(default.to_owned()),
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Mutable form state for a single `ActionDef`.
#[derive(Debug, Clone)]
pub struct ActionState {
    pub values: HashMap<&'static str, ParamValue>,
    pub extra_args: String,
    pub reveal_secrets: bool,
}

impl ActionState {
    /// Initializes form state with schema defaults for `action`.
    pub fn new(action: &ActionDef) -> Self {
        let mut values = HashMap::new();
        for param in action.params {
            values.insert(param.key, ParamValue::from_kind(param.kind));
        }
        Self {
            values,
            extra_args: String::new(),
            reveal_secrets: false,
        }
    }
}

/// Exact stderr marker emitted by `sudo -S -p` so the runner can trigger an in-app password prompt.
pub const SUDO_PROMPT_MARKER: &str = "__HOMELAB_SUDO_PROMPT__";

/// Fully constructed process invocation ready for execution, plus a secret-redacted display string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub needs_stdin_prompt: bool,
    pub display_command: String,
}

/// Quotes a string safely for POSIX `sh`/`bash` single-quoted execution.
pub fn shell_quote(raw: &str) -> String {
    if !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/' | b':' | b'=' | b'@'))
    {
        return raw.to_owned();
    }
    let escaped = raw.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

/// Builds a validated `BuiltCommand` for `action` under `config`, redacting secret parameters in `display_command`.
pub fn build_command(
    action: &ActionDef,
    state: &ActionState,
    config: &AppConfig,
) -> Result<BuiltCommand, String> {
    let extra_trimmed = state.extra_args.trim();
    let has_args_override = state
        .values
        .get("ARGS")
        .and_then(ParamValue::as_text)
        .is_some_and(|s| !s.trim().is_empty())
        || !extra_trimmed.is_empty();

    for param in action.params {
        if param.required && !has_args_override {
            let missing = match state.values.get(param.key) {
                Some(ParamValue::Text(s)) => s.trim().is_empty(),
                None => true,
                _ => false,
            };
            if missing {
                return Err(format!(
                    "Parameter '{}' is required for `make {}` (unless ARGS is provided).",
                    param.label, action.target
                ));
            }
        }
    }

    if action.target == "recreate"
        && state
            .values
            .get("K3_TYPE")
            .and_then(ParamValue::as_text)
            .is_some_and(|v| v == "k3s")
    {
        let node_ip = state
            .values
            .get("K3S_NODE_IP")
            .and_then(ParamValue::as_text)
            .map(str::trim)
            .unwrap_or("");
        if node_ip.is_empty() {
            return Err("K3S_NODE_IP is required when K3_TYPE=k3s for `make recreate`.".to_owned());
        }
    }

    let mut make_vars: Vec<(String, String)> = Vec::new();
    let mut display_make_vars: Vec<(String, String)> = Vec::new();
    let mut args_tokens: Vec<String> = Vec::new();

    for param in action.params {
        let Some(value) = state.values.get(param.key) else {
            continue;
        };
        let is_secret = matches!(param.kind, ParamKind::SecretText { .. });

        match (param.encoding, value) {
            (ParamEncoding::MakeVar(var_name), ParamValue::Text(text)) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    make_vars.push((var_name.to_owned(), trimmed.to_owned()));
                    let shown = if is_secret {
                        "***REDACTED***".to_owned()
                    } else {
                        trimmed.to_owned()
                    };
                    display_make_vars.push((var_name.to_owned(), shown));
                }
            }
            (ParamEncoding::MakeVar(var_name), ParamValue::Bool(enabled)) => {
                if *enabled {
                    make_vars.push((var_name.to_owned(), "1".to_owned()));
                    display_make_vars.push((var_name.to_owned(), "1".to_owned()));
                }
            }
            (ParamEncoding::MakeVar(var_name), ParamValue::Number(num)) => {
                make_vars.push((var_name.to_owned(), num.to_string()));
                display_make_vars.push((var_name.to_owned(), num.to_string()));
            }
            (ParamEncoding::ArgsFlag(flag), ParamValue::Bool(enabled)) => {
                if *enabled {
                    args_tokens.push(flag.to_owned());
                }
            }
            (ParamEncoding::ArgsOption(flag), ParamValue::Text(text)) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    args_tokens.push(flag.to_owned());
                    args_tokens.push(shell_quote(trimmed));
                }
            }
            (ParamEncoding::RawArgs, ParamValue::Text(text)) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    args_tokens.push(trimmed.to_owned());
                }
            }
            _ => {}
        }
    }

    if !extra_trimmed.is_empty() {
        args_tokens.push(extra_trimmed.to_owned());
    }

    if !args_tokens.is_empty() {
        let joined = args_tokens.join(" ");
        make_vars.push(("ARGS".to_owned(), joined.clone()));
        display_make_vars.push(("ARGS".to_owned(), joined));
    }

    match config.mode {
        ExecutionMode::RemoteSsh => {
            let host = config.ssh_host.trim();
            if host.is_empty() {
                return Err("SSH host is required in Remote (SSH) mode.".to_owned());
            }
            let remote_repo = config.remote_repo_path.trim();
            if remote_repo.is_empty() {
                return Err("Remote repo path is required in Remote (SSH) mode.".to_owned());
            }

            let exec_remote_cmd =
                format_remote_make_command(remote_repo, action.target, &make_vars, config.use_sudo);
            let display_remote_cmd = format_remote_display_command(
                remote_repo,
                action.target,
                &display_make_vars,
                config.use_sudo,
            );

            Ok(BuiltCommand {
                program: "ssh".to_owned(),
                args: vec![
                    "-o".to_owned(),
                    "ConnectTimeout=10".to_owned(),
                    host.to_owned(),
                    exec_remote_cmd,
                ],
                cwd: None,
                needs_stdin_prompt: config.use_sudo,
                display_command: format!("ssh {} {}", shell_quote(host), shell_quote(&display_remote_cmd)),
            })
        }
        ExecutionMode::Local => {
            let local_repo = config.local_repo_path.trim();
            if local_repo.is_empty() {
                return Err("Local repo path is required in Local mode.".to_owned());
            }

            let mut make_args = vec![action.target.to_owned()];
            let mut display_args = vec![action.target.to_owned()];
            for (k, v) in make_vars {
                make_args.push(format!("{k}={v}"));
            }
            for (k, v) in display_make_vars {
                display_args.push(format!("{k}={v}"));
            }

            let display_joined = display_args
                .iter()
                .map(|part| shell_quote(part))
                .collect::<Vec<_>>()
                .join(" ");

            if config.use_sudo {
                let mut sh_args = vec![
                    "-c".to_owned(),
                    format!(
                        "if sudo -n true 2>/dev/null; then exec sudo -n \"$@\" </dev/null; else exec sudo -S -p '{SUDO_PROMPT_MARKER}\n' \"$@\"; fi"
                    ),
                    "_".to_owned(),
                    "make".to_owned(),
                ];
                sh_args.extend(make_args);
                Ok(BuiltCommand {
                    program: "sh".to_owned(),
                    args: sh_args,
                    cwd: Some(PathBuf::from(local_repo)),
                    needs_stdin_prompt: true,
                    display_command: format!(
                        "(cd {} && sudo make {display_joined})",
                        shell_quote(local_repo)
                    ),
                })
            } else {
                Ok(BuiltCommand {
                    program: "make".to_owned(),
                    args: make_args,
                    cwd: Some(PathBuf::from(local_repo)),
                    needs_stdin_prompt: false,
                    display_command: format!("(cd {} && make {display_joined})", shell_quote(local_repo)),
                })
            }
        }
    }
}

fn format_make_invocation(target: &str, vars: &[(String, String)]) -> String {
    let mut parts = vec!["make".to_owned(), shell_quote(target)];
    for (k, v) in vars {
        parts.push(format!("{}={}", shell_quote(k), shell_quote(v)));
    }
    parts.join(" ")
}

fn format_remote_make_command(
    remote_repo: &str,
    target: &str,
    vars: &[(String, String)],
    use_sudo: bool,
) -> String {
    let make_cmd = format_make_invocation(target, vars);
    if use_sudo {
        format!(
            "cd {} && if sudo -n true 2>/dev/null; then exec sudo -n {make_cmd} </dev/null; else exec sudo -S -p '{SUDO_PROMPT_MARKER}\n' {make_cmd}; fi",
            shell_quote(remote_repo)
        )
    } else {
        format!("cd {} && {make_cmd}", shell_quote(remote_repo))
    }
}

fn format_remote_display_command(
    remote_repo: &str,
    target: &str,
    vars: &[(String, String)],
    use_sudo: bool,
) -> String {
    let make_cmd = format_make_invocation(target, vars);
    if use_sudo {
        format!("cd {} && sudo {make_cmd}", shell_quote(remote_repo))
    } else {
        format!("cd {} && {make_cmd}", shell_quote(remote_repo))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::ACTIONS;

    fn find_action(target: &str) -> &'static ActionDef {
        ACTIONS
            .iter()
            .find(|a| a.target == target)
            .expect("action must exist")
    }

    #[test]
    fn shell_quote_handles_spaces_and_single_quotes() {
        assert_eq!(shell_quote("simple-arg_1.0"), "simple-arg_1.0");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
    }

    #[test]
    fn vault_put_masks_secret_data_in_display_command() {
        let action = find_action("vault-put");
        let mut state = ActionState::new(action);
        state
            .values
            .insert("APP", ParamValue::Text("myapp".to_owned()));
        state
            .values
            .insert("SECRET", ParamValue::Text("db".to_owned()));
        state
            .values
            .insert("DATA", ParamValue::Text("password=supersecret".to_owned()));

        let cfg = AppConfig {
            mode: ExecutionMode::RemoteSsh,
            ssh_host: "root@homelab".to_owned(),
            remote_repo_path: "/opt/homelab-infra".to_owned(),
            ..AppConfig::default()
        };

        let cmd = build_command(action, &state, &cfg).expect("command should build");
        assert_eq!(cmd.program, "ssh");
        assert!(cmd.args.last().unwrap().contains("password=supersecret"));
        assert!(!cmd.display_command.contains("supersecret"));
        assert!(cmd.display_command.contains("***REDACTED***"));
    }

    #[test]
    fn backup_k3s_maps_dry_run_and_remote_into_args() {
        let action = find_action("backup-k3s");
        let mut state = ActionState::new(action);
        state.values.insert("DRY_RUN", ParamValue::Bool(true));
        state
            .values
            .insert("REMOTE", ParamValue::Text("gdrive-crypt:custom".to_owned()));
        state
            .values
            .insert("ARGS", ParamValue::Text("--skip-pvc".to_owned()));

        let cfg = AppConfig {
            mode: ExecutionMode::Local,
            local_repo_path: "/tmp/repo".to_owned(),
            ..AppConfig::default()
        };

        let cmd = build_command(action, &state, &cfg).expect("command should build");
        assert_eq!(cmd.program, "make");
        assert_eq!(cmd.cwd, Some(PathBuf::from("/tmp/repo")));
        assert_eq!(
            cmd.args,
            vec![
                "backup-k3s",
                "ARGS=--dry-run --remote gdrive-crypt:custom --skip-pvc"
            ]
        );
    }

    #[test]
    fn logs_requires_app_unless_extra_args_given() {
        let action = find_action("logs");
        let mut state = ActionState::new(action);
        let cfg = AppConfig {
            mode: ExecutionMode::Local,
            local_repo_path: ".".to_owned(),
            ..AppConfig::default()
        };

        let err = build_command(action, &state, &cfg).expect_err("missing APP should fail");
        assert!(err.contains("APP"));

        state.extra_args = "cloudflared".to_owned();
        let cmd = build_command(action, &state, &cfg).expect("extra_args satisfies requirement");
        assert!(cmd.args.contains(&"ARGS=cloudflared".to_owned()));
    }

    #[test]
    fn recreate_with_k3s_requires_node_ip() {
        let action = find_action("recreate");
        let mut state = ActionState::new(action);
        state
            .values
            .insert("K3_TYPE", ParamValue::Text("k3s".to_owned()));
        let cfg = AppConfig {
            mode: ExecutionMode::Local,
            local_repo_path: ".".to_owned(),
            ..AppConfig::default()
        };

        let err = build_command(action, &state, &cfg).expect_err("k3s recreate requires node ip");
        assert!(err.contains("K3S_NODE_IP"));
    }

    #[test]
    fn remote_mode_rejects_empty_ssh_host() {
        let action = find_action("status");
        let state = ActionState::new(action);
        let cfg = AppConfig::default();

        let err = build_command(action, &state, &cfg).expect_err("empty host must fail");
        assert!(err.contains("SSH host"));
    }

    #[test]
    fn remote_and_local_sudo_wrap_make_and_enable_stdin_prompt() {
        let action = find_action("status");
        let state = ActionState::new(action);

        let remote_cfg = AppConfig {
            mode: ExecutionMode::RemoteSsh,
            ssh_host: "lukart@187.77.241.62".to_owned(),
            remote_repo_path: "/opt/homelab-infra".to_owned(),
            use_sudo: true,
            ..AppConfig::default()
        };
        let remote_cmd = build_command(action, &state, &remote_cfg).expect("remote sudo builds");
        assert!(remote_cmd.needs_stdin_prompt);
        assert!(remote_cmd.args.last().unwrap().contains("sudo -S"));
        assert!(remote_cmd.display_command.contains("sudo make status"));

        let local_cfg = AppConfig {
            mode: ExecutionMode::Local,
            local_repo_path: "/tmp/repo".to_owned(),
            use_sudo: true,
            ..AppConfig::default()
        };
        let local_cmd = build_command(action, &state, &local_cfg).expect("local sudo builds");
        assert_eq!(local_cmd.program, "sh");
        assert!(local_cmd.needs_stdin_prompt);
        assert!(local_cmd.display_command.contains("sudo make status"));
    }
}
