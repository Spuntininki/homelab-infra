# Homelab Infra GUI (`homelab-gui`)

Native Linux desktop GUI built with `eframe` (`egui`) for running `Makefile` homelab operations locally or remotely over SSH / Tailscale.

## Build & Run

```bash
cargo run --manifest-path tools/homelab-gui/Cargo.toml
```

On Wayland desktops (e.g. KDE Plasma, GNOME), register the custom SVG icon and `.desktop` launcher once so the compositor displays the app icon in the titlebar and taskbar:

```bash
cargo run --manifest-path tools/homelab-gui/Cargo.toml -- --install-desktop
```

Or build a release binary:

```bash
cargo build --release --manifest-path tools/homelab-gui/Cargo.toml
```

## Features

- **Execution Modes**: Remote via `ssh <host> "cd <remote_repo_path> && make ..."` or Local `make ...`.
- **On-Demand SSH Tunnel**: Start/stop `ssh -N -L <local_port>:<remote_host>:<remote_port> <host>` from the header bar with automatic teardown on exit.
- **Schema-Driven Actions**: Typed parameter forms across Cluster, Backup & Restore, Vault, and Danger Zone targets plus optional `Extra ARGS`.
- **Secret Handling**: `vault-put` `DATA` uses a masked input field, stays strictly in runtime memory, and is redacted as `***REDACTED***` in command previews and logs. Non-secret connection settings can be saved to `~/.config/homelab-gui/config.toml`.
- **Confirmation Modals**: Destructive targets (`restore`, `delete`, `recreate`) require explicit modal confirmation before execution.
