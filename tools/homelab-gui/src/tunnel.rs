use eframe::egui;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;

/// Current lifecycle state of the managed SSH port-forward tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelStatus {
    Stopped,
    Active { pid: u32, forward_spec: String },
    Error(String),
}

/// Manages an on-demand `ssh -N -L` tunnel with stderr monitoring and clean teardown on exit.
pub struct TunnelManager {
    child: Option<Child>,
    status: TunnelStatus,
    stderr_rx: Option<mpsc::Receiver<String>>,
    last_stderr: Option<String>,
}

impl Default for TunnelManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TunnelManager {
    /// Creates a stopped tunnel manager.
    pub fn new() -> Self {
        Self {
            child: None,
            status: TunnelStatus::Stopped,
            stderr_rx: None,
            last_stderr: None,
        }
    }

    /// Returns the latest tunnel status.
    pub fn status(&self) -> &TunnelStatus {
        &self.status
    }

    /// Formats the SSH `-L` forward specification (`local_port:remote_host:remote_port`).
    pub fn format_forward_spec(local_port: u16, remote_host: &str, remote_port: u16) -> String {
        format!("{local_port}:{remote_host}:{remote_port}")
    }

    /// Starts `ssh -N -L <local_port>:<remote_host>:<remote_port> <ssh_host>`.
    pub fn start(
        &mut self,
        ssh_host: &str,
        local_port: u16,
        remote_host: &str,
        remote_port: u16,
        egui_ctx: Option<egui::Context>,
    ) {
        self.stop();

        let host = ssh_host.trim();
        let target_host = remote_host.trim();
        if host.is_empty() {
            self.status = TunnelStatus::Error("SSH host is required to start a tunnel.".to_owned());
            return;
        }
        if target_host.is_empty() || local_port == 0 || remote_port == 0 {
            self.status = TunnelStatus::Error("Tunnel ports and target host must be non-zero.".to_owned());
            return;
        }

        let forward_spec = Self::format_forward_spec(local_port, target_host, remote_port);
        let mut child = match Command::new("ssh")
            .args([
                "-N",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=3",
                "-L",
                &forward_spec,
                host,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                self.status = TunnelStatus::Error(format!("Failed to start ssh tunnel: {err}"));
                return;
            }
        };

        let pid = child.id();
        let (tx, rx) = mpsc::channel();
        if let Some(stderr) = child.stderr.take() {
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim().to_owned();
                    if !trimmed.is_empty() {
                        let _ = tx.send(trimmed);
                        if let Some(ctx) = &egui_ctx {
                            ctx.request_repaint();
                        }
                    }
                }
            });
        }

        self.child = Some(child);
        self.stderr_rx = Some(rx);
        self.last_stderr = None;
        self.status = TunnelStatus::Active { pid, forward_spec };
    }

    /// Polls the underlying SSH process so unexpected disconnects update `TunnelStatus`.
    pub fn poll(&mut self) {
        if let Some(rx) = &self.stderr_rx {
            while let Ok(line) = rx.try_recv() {
                self.last_stderr = Some(line);
            }
        }

        let Some(child) = self.child.as_mut() else {
            return;
        };

        match child.try_wait() {
            Ok(Some(exit)) => {
                self.child = None;
                self.stderr_rx = None;
                let detail = self
                    .last_stderr
                    .take()
                    .unwrap_or_else(|| format!("Tunnel exited ({exit})"));
                self.status = TunnelStatus::Error(detail);
            }
            Ok(None) => {}
            Err(err) => {
                self.child = None;
                self.stderr_rx = None;
                self.status = TunnelStatus::Error(format!("Tunnel check failed: {err}"));
            }
        }
    }

    /// Terminates the active SSH tunnel process and reaps it cleanly.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stderr_rx = None;
        self.last_stderr = None;
        self.status = TunnelStatus::Stopped;
    }
}

impl Drop for TunnelManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_validates_ssh_host_and_ports() {
        let mut manager = TunnelManager::new();
        manager.start("", 8200, "127.0.0.1", 8200, None);
        assert!(matches!(manager.status(), TunnelStatus::Error(_)));

        manager.start("homelab", 0, "127.0.0.1", 8200, None);
        assert!(matches!(manager.status(), TunnelStatus::Error(_)));

        manager.stop();
        assert_eq!(manager.status(), &TunnelStatus::Stopped);
    }

    #[test]
    fn forward_spec_formats_expected_ssh_flag_value() {
        assert_eq!(
            TunnelManager::format_forward_spec(8200, "127.0.0.1", 8200),
            "8200:127.0.0.1:8200"
        );
    }
}
