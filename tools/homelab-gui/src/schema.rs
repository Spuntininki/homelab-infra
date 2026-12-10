/// Top-level operational category tabs displayed in the GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionCategory {
    Cluster,
    BackupRestore,
    Vault,
    DangerZone,
}

impl ActionCategory {
    /// All categories in display order.
    pub const ALL: &'static [Self] = &[
        Self::Cluster,
        Self::BackupRestore,
        Self::Vault,
        Self::DangerZone,
    ];

    /// Human-readable tab label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cluster => "Cluster",
            Self::BackupRestore => "Backup & Restore",
            Self::Vault => "Vault",
            Self::DangerZone => "Danger Zone",
        }
    }
}

/// Typed input control specification for an action parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    Text {
        placeholder: &'static str,
    },
    SecretText {
        placeholder: &'static str,
    },
    Numeric {
        min: u32,
        max: u32,
        default: u32,
    },
    Bool {
        default: bool,
    },
    Select {
        options: &'static [&'static str],
        default: &'static str,
    },
}

/// Defines how a parameter value maps onto a `make` invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamEncoding {
    /// Emits `KEY=VALUE` (or `KEY=1` when boolean is true).
    MakeVar(&'static str),
    /// Appends a flag (e.g. `--dry-run`) to `ARGS` when boolean is true.
    ArgsFlag(&'static str),
    /// Appends `--flag VALUE` to `ARGS` when text is non-empty.
    ArgsOption(&'static str),
    /// Appends raw CLI tokens directly into `ARGS`.
    RawArgs,
}

/// Declarative definition of a single action parameter.
#[derive(Debug, Clone, Copy)]
pub struct ParamDef {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub required: bool,
    pub kind: ParamKind,
    pub encoding: ParamEncoding,
}

/// Declarative definition of a `Makefile` target exposed in the GUI.
#[derive(Debug, Clone, Copy)]
pub struct ActionDef {
    pub target: &'static str,
    pub title: &'static str,
    pub category: ActionCategory,
    pub description: &'static str,
    pub streaming: bool,
    pub destructive_warning: Option<&'static str>,
    pub params: &'static [ParamDef],
    pub supports_extra_args: bool,
}

static FORMAT_OPTIONS: &[&str] = &["kv", "json"];
static K3_TYPE_OPTIONS: &[&str] = &["k3d", "k3s"];

static LOGS_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "APP",
        label: "APP",
        help: "Application, deployment, or pod name (e.g. cloudflared, argocd-server, vault).",
        required: true,
        kind: ParamKind::Text {
            placeholder: "cloudflared",
        },
        encoding: ParamEncoding::MakeVar("APP"),
    },
    ParamDef {
        key: "NS",
        label: "Namespace (NS)",
        help: "Optional Kubernetes namespace override (defaults to APP).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "optional (defaults to APP)",
        },
        encoding: ParamEncoding::MakeVar("NS"),
    },
    ParamDef {
        key: "TAIL",
        label: "Tail Lines (TAIL)",
        help: "Number of recent log lines to fetch before streaming.",
        required: false,
        kind: ParamKind::Numeric {
            min: 1,
            max: 100_000,
            default: 100,
        },
        encoding: ParamEncoding::MakeVar("TAIL"),
    },
];

static BACKUP_STATUS_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "REMOTE",
        label: "Remote (REMOTE)",
        help: "Optional rclone remote/path override (e.g. gdrive-crypt:homelab-backups).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "gdrive-crypt:homelab-backups",
        },
        encoding: ParamEncoding::MakeVar("REMOTE"),
    },
    ParamDef {
        key: "ARGS",
        label: "Script Args (ARGS)",
        help: "Optional flags passed to scripts/backup.sh status.",
        required: false,
        kind: ParamKind::Text {
            placeholder: "optional flags",
        },
        encoding: ParamEncoding::RawArgs,
    },
];

static BACKUP_STANDARD_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "DRY_RUN",
        label: "Dry Run",
        help: "Simulate backup actions without writing or uploading data.",
        required: false,
        kind: ParamKind::Bool { default: false },
        encoding: ParamEncoding::MakeVar("DRY_RUN"),
    },
    ParamDef {
        key: "REMOTE",
        label: "Remote (REMOTE)",
        help: "Optional rclone remote/path override.",
        required: false,
        kind: ParamKind::Text {
            placeholder: "gdrive-crypt:homelab-backups",
        },
        encoding: ParamEncoding::MakeVar("REMOTE"),
    },
    ParamDef {
        key: "ARGS",
        label: "Script Args (ARGS)",
        help: "Optional flags passed to the backup script (e.g. --continue-on-error).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "optional flags",
        },
        encoding: ParamEncoding::RawArgs,
    },
];

// `Makefile` routes `backup-k3s` solely through `$(ARGS)`, so DRY_RUN and REMOTE map into ARGS flags.
static BACKUP_K3S_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "DRY_RUN",
        label: "Dry Run",
        help: "Pass --dry-run to scripts/backup-k3s.sh without writing archives or uploading.",
        required: false,
        kind: ParamKind::Bool { default: false },
        encoding: ParamEncoding::ArgsFlag("--dry-run"),
    },
    ParamDef {
        key: "REMOTE",
        label: "Remote (REMOTE)",
        help: "Optional rclone remote:path passed via --remote.",
        required: false,
        kind: ParamKind::Text {
            placeholder: "gdrive-crypt:homelab-backups/k3s",
        },
        encoding: ParamEncoding::ArgsOption("--remote"),
    },
    ParamDef {
        key: "ARGS",
        label: "Script Args (ARGS)",
        help: "Optional flags passed to scripts/backup-k3s.sh (e.g. --skip-pvc -n default).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "optional flags",
        },
        encoding: ParamEncoding::RawArgs,
    },
];

static RESTORE_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "DRY_RUN",
        label: "Dry Run",
        help: "Simulate restore actions without modifying local files or cluster state.",
        required: false,
        kind: ParamKind::Bool { default: true },
        encoding: ParamEncoding::MakeVar("DRY_RUN"),
    },
    ParamDef {
        key: "REMOTE",
        label: "Remote (REMOTE)",
        help: "Optional rclone remote/path override.",
        required: false,
        kind: ParamKind::Text {
            placeholder: "gdrive-crypt:homelab-backups",
        },
        encoding: ParamEncoding::MakeVar("REMOTE"),
    },
    ParamDef {
        key: "TARGET_DIR",
        label: "Target Dir (TARGET_DIR)",
        help: "Staging/extraction directory (default: /tmp/homelab-restore).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "/tmp/homelab-restore",
        },
        encoding: ParamEncoding::MakeVar("TARGET_DIR"),
    },
    ParamDef {
        key: "ARGS",
        label: "Script Args (ARGS)",
        help: "Optional flags passed to scripts/restore.sh (e.g. list, --live, -n myapp).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "e.g. list or --live",
        },
        encoding: ParamEncoding::RawArgs,
    },
];

static VAULT_LIST_PARAMS: &[ParamDef] = &[ParamDef {
    key: "PATH_ARG",
    label: "Path (PATH_ARG)",
    help: "Optional Vault KV path prefix to list (defaults to mount root).",
    required: false,
    kind: ParamKind::Text {
        placeholder: "optional subpath",
    },
    encoding: ParamEncoding::MakeVar("PATH_ARG"),
}];

static VAULT_GET_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "APP",
        label: "App (APP)",
        help: "Application namespace/prefix in Vault.",
        required: true,
        kind: ParamKind::Text {
            placeholder: "myapp",
        },
        encoding: ParamEncoding::MakeVar("APP"),
    },
    ParamDef {
        key: "SECRET",
        label: "Secret (SECRET)",
        help: "Secret name under APP.",
        required: true,
        kind: ParamKind::Text {
            placeholder: "database",
        },
        encoding: ParamEncoding::MakeVar("SECRET"),
    },
    ParamDef {
        key: "FORMAT",
        label: "Format (FORMAT)",
        help: "Output format returned by scripts/vault.sh get.",
        required: false,
        kind: ParamKind::Select {
            options: FORMAT_OPTIONS,
            default: "kv",
        },
        encoding: ParamEncoding::MakeVar("FORMAT"),
    },
];

static VAULT_PUT_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "APP",
        label: "App (APP)",
        help: "Application namespace/prefix in Vault.",
        required: true,
        kind: ParamKind::Text {
            placeholder: "myapp",
        },
        encoding: ParamEncoding::MakeVar("APP"),
    },
    ParamDef {
        key: "SECRET",
        label: "Secret (SECRET)",
        help: "Secret name under APP.",
        required: true,
        kind: ParamKind::Text {
            placeholder: "database",
        },
        encoding: ParamEncoding::MakeVar("SECRET"),
    },
    ParamDef {
        key: "DATA",
        label: "Data (DATA)",
        help: "Space-separated KEY=VAL pairs (kept in runtime memory and masked in logs).",
        required: true,
        kind: ParamKind::SecretText {
            placeholder: "KEY=VALUE KEY2=VALUE2",
        },
        encoding: ParamEncoding::MakeVar("DATA"),
    },
];

static DELETE_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "K3_TYPE",
        label: "Cluster Type (K3_TYPE)",
        help: "k3d (local Docker cluster) or k3s (VPS installation).",
        required: false,
        kind: ParamKind::Select {
            options: K3_TYPE_OPTIONS,
            default: "k3d",
        },
        encoding: ParamEncoding::MakeVar("K3_TYPE"),
    },
    ParamDef {
        key: "CLUSTER_NAME",
        label: "Cluster Name (CLUSTER_NAME)",
        help: "Target cluster name (defaults to homelab).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "homelab",
        },
        encoding: ParamEncoding::MakeVar("CLUSTER_NAME"),
    },
];

static RECREATE_PARAMS: &[ParamDef] = &[
    ParamDef {
        key: "K3_TYPE",
        label: "Cluster Type (K3_TYPE)",
        help: "k3d (local Docker cluster) or k3s (VPS installation).",
        required: false,
        kind: ParamKind::Select {
            options: K3_TYPE_OPTIONS,
            default: "k3d",
        },
        encoding: ParamEncoding::MakeVar("K3_TYPE"),
    },
    ParamDef {
        key: "CLUSTER_NAME",
        label: "Cluster Name (CLUSTER_NAME)",
        help: "Target cluster name (defaults to homelab).",
        required: false,
        kind: ParamKind::Text {
            placeholder: "homelab",
        },
        encoding: ParamEncoding::MakeVar("CLUSTER_NAME"),
    },
    ParamDef {
        key: "K3S_NODE_IP",
        label: "Node IP (K3S_NODE_IP)",
        help: "Required when K3_TYPE=k3s.",
        required: false,
        kind: ParamKind::Text {
            placeholder: "required for k3s",
        },
        encoding: ParamEncoding::MakeVar("K3S_NODE_IP"),
    },
];

/// Declarative registry of all supported `Makefile` operational actions.
pub static ACTIONS: &[ActionDef] = &[
    ActionDef {
        target: "status",
        title: "Cluster Status",
        category: ActionCategory::Cluster,
        description: "Check cluster nodes, pods across all namespaces, and Argo CD applications.",
        streaming: false,
        destructive_warning: None,
        params: &[],
        supports_extra_args: true,
    },
    ActionDef {
        target: "verify",
        title: "Verify Platform",
        category: ActionCategory::Cluster,
        description: "Run cluster checks across core platform workloads, Vault integration, and ingresses.",
        streaming: false,
        destructive_warning: None,
        params: &[],
        supports_extra_args: true,
    },
    ActionDef {
        target: "logs",
        title: "Stream Logs",
        category: ActionCategory::Cluster,
        description: "Follow live logs (-f) for an app, deployment, pod, or the Vault container. Use Stop to terminate streaming.",
        streaming: true,
        destructive_warning: None,
        params: LOGS_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "backup-status",
        title: "Backup Status",
        category: ActionCategory::BackupRestore,
        description: "Inspect remote backup inventory and health for Vault and K3s.",
        streaming: false,
        destructive_warning: None,
        params: BACKUP_STATUS_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "backup-check",
        title: "Backup Connectivity Check",
        category: ActionCategory::BackupRestore,
        description: "Verify rclone connectivity against the encrypted Google Drive remote.",
        streaming: false,
        destructive_warning: None,
        params: &[],
        supports_extra_args: true,
    },
    ActionDef {
        target: "backup",
        title: "Full Backup (Vault + K3s)",
        category: ActionCategory::BackupRestore,
        description: "Run the unified backup pipeline for HashiCorp Vault and K3s.",
        streaming: false,
        destructive_warning: None,
        params: BACKUP_STANDARD_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "backup-vault",
        title: "Backup Vault",
        category: ActionCategory::BackupRestore,
        description: "Snapshot Vault storage, upload to remote, verify, and prune old backups.",
        streaming: false,
        destructive_warning: None,
        params: BACKUP_STANDARD_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "backup-k3s",
        title: "Backup K3s",
        category: ActionCategory::BackupRestore,
        description: "Dump K3s databases, archive PVCs, and sync encrypted bundle to remote.",
        streaming: false,
        destructive_warning: None,
        params: BACKUP_K3S_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "restore",
        title: "Restore Backup",
        category: ActionCategory::BackupRestore,
        description: "Download and restore Vault state and K3s volumes/databases.",
        streaming: false,
        destructive_warning: Some(
            "Restoring backups can overwrite Vault state, databases, and persistent volumes. Verify DRY_RUN and target options before confirming.",
        ),
        params: RESTORE_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "vault-status",
        title: "Vault Status",
        category: ActionCategory::Vault,
        description: "Check HashiCorp Vault seal and health status.",
        streaming: false,
        destructive_warning: None,
        params: &[],
        supports_extra_args: true,
    },
    ActionDef {
        target: "vault-list",
        title: "List Secrets",
        category: ActionCategory::Vault,
        description: "List secret keys or paths stored in Vault KV.",
        streaming: false,
        destructive_warning: None,
        params: VAULT_LIST_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "vault-get",
        title: "Get Secret",
        category: ActionCategory::Vault,
        description: "Retrieve a secret from Vault KV in kv or json format.",
        streaming: false,
        destructive_warning: None,
        params: VAULT_GET_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "vault-put",
        title: "Put Secret",
        category: ActionCategory::Vault,
        description: "Store KEY=VAL pairs in Vault KV. Values remain in memory only and are masked in UI logs.",
        streaming: false,
        destructive_warning: None,
        params: VAULT_PUT_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "delete",
        title: "Delete Cluster",
        category: ActionCategory::DangerZone,
        description: "Delete the k3d cluster or uninstall k3s and remove kubeconfig context entries.",
        streaming: false,
        destructive_warning: Some(
            "This will permanently destroy the target Kubernetes cluster and delete its kubeconfig context. Ensure backups are current.",
        ),
        params: DELETE_PARAMS,
        supports_extra_args: true,
    },
    ActionDef {
        target: "recreate",
        title: "Recreate Cluster",
        category: ActionCategory::DangerZone,
        description: "Delete the cluster, create a fresh cluster, and re-run Argo CD + Vault bootstrap.",
        streaming: false,
        destructive_warning: Some(
            "This will destroy the existing cluster and recreate it from scratch. All unbacked-up cluster state will be lost.",
        ),
        params: RECREATE_PARAMS,
        supports_extra_args: true,
    },
];

/// Returns all actions belonging to `category` in registry order.
pub fn actions_for_category(category: ActionCategory) -> impl Iterator<Item = &'static ActionDef> {
    ACTIONS.iter().filter(move |action| action.category == category)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_action_targets_are_unique() {
        let mut seen = HashSet::new();
        for action in ACTIONS {
            assert!(
                seen.insert(action.target),
                "duplicate action target '{}'",
                action.target
            );
        }
    }

    #[test]
    fn destructive_actions_require_confirmation_warning() {
        for target in ["restore", "delete", "recreate"] {
            let action = ACTIONS
                .iter()
                .find(|a| a.target == target)
                .expect("expected destructive target to exist");
            assert!(
                action.destructive_warning.is_some(),
                "{target} must declare destructive_warning"
            );
        }
    }

    #[test]
    fn vault_put_data_is_marked_secret() {
        let vault_put = ACTIONS.iter().find(|a| a.target == "vault-put").unwrap();
        let data = vault_put.params.iter().find(|p| p.key == "DATA").unwrap();
        assert!(matches!(data.kind, ParamKind::SecretText { .. }));
    }
}
