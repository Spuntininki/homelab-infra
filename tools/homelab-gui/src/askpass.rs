use eframe::egui;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::thread;

const ENV_ASKPASS_ADDR: &str = "HOMELAB_GUI_ASKPASS_ADDR";
const ENV_ASKPASS_TOKEN: &str = "HOMELAB_GUI_ASKPASS_TOKEN";

/// Interactive authentication or host-key prompt forwarded from an `ssh` child process.
pub struct AskpassRequest {
    pub prompt: String,
    responder: mpsc::SyncSender<Option<String>>,
}

impl AskpassRequest {
    /// Sends the user's response (`Some(secret)` or `None` for cancel) back to the waiting `ssh` process.
    pub fn respond(self, answer: Option<String>) {
        let _ = self.responder.send(answer);
    }

    /// Returns `true` when OpenSSH is asking a `(yes/no)` host-key or confirmation question.
    pub fn is_yes_no_prompt(&self) -> bool {
        let lower = self.prompt.to_ascii_lowercase();
        lower.contains("(yes/no") || lower.contains("yes/no/")
    }
}

/// Local authenticated loopback broker allowing `ssh` subprocesses to prompt via GUI modals.
pub struct AskpassBroker {
    addr: SocketAddr,
    token: Arc<String>,
    executable: PathBuf,
    rx: mpsc::Receiver<AskpassRequest>,
}

impl AskpassBroker {
    /// Starts the loopback askpass listener and returns a broker ready to attach to `ssh` commands.
    pub fn start(egui_ctx: egui::Context) -> Result<Self, String> {
        let executable = std::env::current_exe()
            .map_err(|err| format!("Failed to resolve current executable for SSH_ASKPASS: {err}"))?;
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|err| format!("Failed to bind askpass loopback listener: {err}"))?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("Failed to read askpass listener address: {err}"))?;
        let token = Arc::new(generate_token());
        let (tx, rx) = mpsc::channel();

        let thread_token = Arc::clone(&token);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let tx_clone = tx.clone();
                let ctx_clone = egui_ctx.clone();
                let expected_token = Arc::clone(&thread_token);
                thread::spawn(move || {
                    handle_helper_connection(stream, &expected_token, &tx_clone, &ctx_clone);
                });
            }
        });

        Ok(Self {
            addr,
            token,
            executable,
            rx,
        })
    }

    /// Configures `SSH_ASKPASS` and `SSH_ASKPASS_REQUIRE=force` on `cmd` so OpenSSH prompts in-app.
    pub fn apply_to_command(&self, cmd: &mut Command) {
        cmd.env("SSH_ASKPASS", &self.executable)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ENV_ASKPASS_ADDR, self.addr.to_string())
            .env(ENV_ASKPASS_TOKEN, self.token.as_str());

        if std::env::var_os("DISPLAY").is_none() {
            cmd.env("DISPLAY", ":0");
        }
    }

    /// Drains any pending SSH prompt requests received from child processes.
    pub fn poll_requests(&self) -> Vec<AskpassRequest> {
        let mut items = Vec::new();
        while let Ok(req) = self.rx.try_recv() {
            items.push(req);
        }
        items
    }
}

/// Runs in synchronous helper mode when invoked by OpenSSH via `SSH_ASKPASS`.
///
/// Returns `Some(exit_code)` when askpass environment variables are present, or `None` for normal GUI startup.
pub fn maybe_run_helper_from_env() -> Option<i32> {
    let addr = std::env::var(ENV_ASKPASS_ADDR).ok()?;
    let token = std::env::var(ENV_ASKPASS_TOKEN).ok()?;
    let prompt = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "SSH authentication prompt:".to_owned());

    let code = match query_broker(&addr, &token, &prompt) {
        Some(secret) => {
            let mut stdout = std::io::stdout().lock();
            if writeln!(stdout, "{secret}").is_ok() && stdout.flush().is_ok() {
                0
            } else {
                1
            }
        }
        None => 1,
    };
    Some(code)
}

fn query_broker(addr: &str, token: &str, prompt: &str) -> Option<String> {
    let mut stream = TcpStream::connect(addr).ok()?;
    write!(stream, "{token}\n{}\n", prompt.len()).ok()?;
    stream.write_all(prompt.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).ok()?;
    if status_line.trim() != "OK" {
        return None;
    }

    let mut len_line = String::new();
    reader.read_line(&mut len_line).ok()?;
    let len: usize = len_line.trim().parse().ok()?;
    if len > 16 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn handle_helper_connection(
    stream: TcpStream,
    expected_token: &str,
    tx: &mpsc::Sender<AskpassRequest>,
    ctx: &egui::Context,
) {
    let Ok(writer_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut writer = writer_stream;

    let mut token_line = String::new();
    if reader.read_line(&mut token_line).is_err() || token_line.trim() != expected_token {
        let _ = writeln!(writer, "CANCEL");
        return;
    }

    let mut len_line = String::new();
    if reader.read_line(&mut len_line).is_err() {
        let _ = writeln!(writer, "CANCEL");
        return;
    }
    let Ok(prompt_len) = len_line.trim().parse::<usize>() else {
        let _ = writeln!(writer, "CANCEL");
        return;
    };
    if prompt_len > 16 * 1024 {
        let _ = writeln!(writer, "CANCEL");
        return;
    }

    let mut prompt_bytes = vec![0u8; prompt_len];
    if reader.read_exact(&mut prompt_bytes).is_err() {
        let _ = writeln!(writer, "CANCEL");
        return;
    }
    let prompt = String::from_utf8_lossy(&prompt_bytes).into_owned();

    let (resp_tx, resp_rx) = mpsc::sync_channel(1);
    if tx
        .send(AskpassRequest {
            prompt,
            responder: resp_tx,
        })
        .is_err()
    {
        let _ = writeln!(writer, "CANCEL");
        return;
    }
    ctx.request_repaint();

    match resp_rx.recv() {
        Ok(Some(secret)) => {
            let bytes = secret.as_bytes();
            let _ = write!(writer, "OK\n{}\n", bytes.len());
            let _ = writer.write_all(bytes);
            let _ = writer.flush();
        }
        _ => {
            let _ = writeln!(writer, "CANCEL");
            let _ = writer.flush();
        }
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = File::open("/dev/urandom")
        && f.read_exact(&mut bytes).is_ok()
    {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_no_prompt_detection_matches_openssh_host_verification() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let host_req = AskpassRequest {
            prompt: "The authenticity of host '187.77.241.62' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ".to_owned(),
            responder: tx.clone(),
        };
        assert!(host_req.is_yes_no_prompt());

        let pw_req = AskpassRequest {
            prompt: "lukart@187.77.241.62's password: ".to_owned(),
            responder: tx,
        };
        assert!(!pw_req.is_yes_no_prompt());
    }

    #[test]
    fn broker_protocol_transfers_secret_and_rejects_bad_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let token = "deadbeeftoken".to_owned();
        let (tx, rx) = mpsc::channel();
        let ctx = egui::Context::default();

        let token_for_srv = token.clone();
        thread::spawn(move || {
            for stream in listener.incoming().take(2).flatten() {
                let tx_c = tx.clone();
                let ctx_c = ctx.clone();
                let tok = token_for_srv.clone();
                thread::spawn(move || handle_helper_connection(stream, &tok, &tx_c, &ctx_c));
            }
        });

        let responder_thread = thread::spawn(move || {
            let req = rx.recv().unwrap();
            assert_eq!(req.prompt, "Enter password:");
            req.respond(Some("s3cr3t!".to_owned()));
        });

        assert_eq!(
            query_broker(&addr.to_string(), "wrong-token", "Enter password:"),
            None
        );
        assert_eq!(
            query_broker(&addr.to_string(), &token, "Enter password:"),
            Some("s3cr3t!".to_owned())
        );
        responder_thread.join().unwrap();
    }
}
