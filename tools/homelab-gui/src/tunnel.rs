use crate::askpass::AskpassBroker;
use eframe::egui;
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;

/// Current lifecycle state of the managed SSH port-forward tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelStatus {
    Stopped,
    Connecting { pid: u32, forward_spec: String },
    Active { pid: u32, forward_spec: String },
    Error(String),
}

/// Manages an on-demand `ssh -N -L` tunnel with verified socket readiness and clean teardown on exit.
pub struct TunnelManager {
    child: Option<Child>,
    local_port: u16,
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
            local_port: 0,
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

    /// Starts `ssh -N -L <local_port>:<remote_host>:<remote_port> <ssh_host>` in `Connecting` state.
    pub fn start(
        &mut self,
        ssh_host: &str,
        local_port: u16,
        remote_host: &str,
        remote_port: u16,
        askpass: Option<&AskpassBroker>,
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
        let mut cmd = Command::new("ssh");
        cmd.args([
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
        .stderr(Stdio::piped());

        if let Some(broker) = askpass {
            broker.apply_to_command(&mut cmd);
        }

        let mut child = match cmd.spawn() {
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
        self.local_port = local_port;
        self.stderr_rx = Some(rx);
        self.last_stderr = None;
        self.status = TunnelStatus::Connecting { pid, forward_spec };
    }

    /// Polls process exit and verifies when the SSH process actually binds the local listening port.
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
                return;
            }
            Ok(None) => {}
            Err(err) => {
                self.child = None;
                self.stderr_rx = None;
                self.status = TunnelStatus::Error(format!("Tunnel check failed: {err}"));
                return;
            }
        }

        if let TunnelStatus::Connecting { pid, forward_spec } = &self.status
            && pid_owns_listening_port(*pid, self.local_port)
        {
            self.status = TunnelStatus::Active {
                pid: *pid,
                forward_spec: forward_spec.clone(),
            };
        }
    }

    /// Terminates the active or connecting SSH tunnel process and reaps it cleanly.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.local_port = 0;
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

fn pid_owns_listening_port(pid: u32, port: u16) -> bool {
    let mut inodes = HashSet::new();
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(content) = fs::read_to_string(path) {
            collect_listening_inodes(&content, port, &mut inodes);
        }
    }
    if inodes.is_empty() {
        return false;
    }

    let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Ok(target) = fs::read_link(entry.path())
            && let Some(target_str) = target.to_str()
            && let Some(inode) = target_str
                .strip_prefix("socket:[")
                .and_then(|s| s.strip_suffix(']'))
            && inodes.contains(inode)
        {
            return true;
        }
    }
    false
}

fn collect_listening_inodes(proc_net_tcp: &str, target_port: u16, out: &mut HashSet<String>) {
    for line in proc_net_tcp.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let Some(_slot) = fields.next() else { continue };
        let Some(local_addr) = fields.next() else { continue };
        let Some(_rem_addr) = fields.next() else { continue };
        let Some(state) = fields.next() else { continue };

        // Linux TCP_LISTEN state is hex `0A`.
        if state != "0A" {
            continue;
        }
        let Some((_, port_hex)) = local_addr.split_once(':') else {
            continue;
        };
        if u16::from_str_radix(port_hex, 16) == Ok(target_port) {
            // Remaining columns before inode: tx_queue:rx_queue, tr:tm->when, retrnsmt, uid, timeout, inode
            if let Some(inode) = fields.nth(5)
                && inode != "0"
            {
                out.insert(inode.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn start_validates_ssh_host_and_ports() {
        let mut manager = TunnelManager::new();
        manager.start("", 8200, "127.0.0.1", 8200, None, None);
        assert!(matches!(manager.status(), TunnelStatus::Error(_)));

        manager.start("homelab", 0, "127.0.0.1", 8200, None, None);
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

    #[test]
    fn collect_listening_inodes_extracts_matching_listen_sockets() {
        let sample = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:2008 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 436930 1 0000
   1: 0100007F:2008 0100007F:9999 01 00000000:00000000 00:00000000 00000000  1000        0 999999 1 0000
";
        let mut inodes = HashSet::new();
        collect_listening_inodes(sample, 8200, &mut inodes);
        assert!(inodes.contains("436930"));
        assert!(!inodes.contains("999999"));
    }

    #[test]
    fn pid_owns_listening_port_detects_bound_socket_for_current_process() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().unwrap().port();
        let pid = std::process::id();

        assert!(pid_owns_listening_port(pid, port));
        drop(listener);
        assert!(!pid_owns_listening_port(pid, port));
    }
}
