use crate::askpass::AskpassBroker;
use crate::command::{BuiltCommand, SUDO_PROMPT_MARKER};
use eframe::egui;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

/// Events emitted by the background command runner thread to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerEvent {
    OutputLine { is_stderr: bool, text: String },
    SudoPasswordRequested,
    Finished { exit_code: Option<i32>, cancelled: bool },
    FailedToStart(String),
}

/// Manages at most one active background command with real-time streaming output and cancellation.
pub struct CommandRunner {
    active: Option<ActiveTask>,
}

struct ActiveTask {
    pgid: u32,
    stdin: Option<ChildStdin>,
    cancelled: Arc<AtomicBool>,
    receiver: mpsc::Receiver<RunnerEvent>,
}

impl Default for CommandRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRunner {
    /// Creates an idle command runner.
    pub fn new() -> Self {
        Self { active: None }
    }

    /// Returns `true` if a command is currently executing in the background.
    pub fn is_running(&self) -> bool {
        self.active.is_some()
    }

    /// Spawns `built` in its own Unix process group and streams stdout/stderr via `mpsc`.
    ///
    /// Pass `askpass` so `ssh` commands prompt in-app instead of hanging on `/dev/tty`, and pass
    /// `egui_ctx` so reader/waiter threads wake the UI immediately on new lines or completion.
    pub fn start(
        &mut self,
        built: &BuiltCommand,
        askpass: Option<&AskpassBroker>,
        egui_ctx: Option<egui::Context>,
    ) -> Result<(), String> {
        if self.active.is_some() {
            return Err("A command is already running. Stop it before starting another.".to_owned());
        }

        let mut cmd = Command::new(&built.program);
        cmd.args(&built.args)
            .stdin(if built.needs_stdin_prompt {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Isolate into its own process group so Stop kills `make` and child processes (`kubectl logs -f`, `ssh`).
            .process_group(0);

        if built.program == "ssh"
            && let Some(broker) = askpass
        {
            broker.apply_to_command(&mut cmd);
        }

        if let Some(cwd) = &built.cwd {
            cmd.current_dir(cwd);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Failed to spawn '{}': {err}", built.program))?;

        let pgid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_for_waiter = Arc::clone(&cancelled);

        let stdout_tx = tx.clone();
        let stdout_ctx = egui_ctx.clone();
        let stdout_handle = thread::spawn(move || {
            if let Some(out) = stdout {
                stream_lines(out, false, &stdout_tx, stdout_ctx.as_ref());
            }
        });

        let stderr_tx = tx.clone();
        let stderr_ctx = egui_ctx.clone();
        let stderr_handle = thread::spawn(move || {
            if let Some(err) = stderr {
                stream_lines(err, true, &stderr_tx, stderr_ctx.as_ref());
            }
        });

        thread::spawn(move || {
            let status = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();

            let event = match status {
                Ok(exit) => RunnerEvent::Finished {
                    exit_code: exit.code(),
                    cancelled: cancelled_for_waiter.load(Ordering::SeqCst),
                },
                Err(err) => RunnerEvent::FailedToStart(format!("Wait failed: {err}")),
            };
            let _ = tx.send(event);
            if let Some(ctx) = egui_ctx {
                ctx.request_repaint();
            }
        });

        self.active = Some(ActiveTask {
            pgid,
            stdin,
            cancelled,
            receiver: rx,
        });

        Ok(())
    }

    /// Writes a `sudo -S` password response and immediately closes stdin so subsequent commands see EOF.
    pub fn provide_sudo_password(&mut self, password: Option<String>) {
        let Some(task) = self.active.as_mut() else {
            return;
        };
        if let Some(mut stdin) = task.stdin.take()
            && let Some(pw) = password
        {
            let _ = writeln!(stdin, "{pw}");
            let _ = stdin.flush();
        }
    }

    /// Drains all pending events from the active command and clears active state upon completion.
    pub fn poll(&mut self) -> Vec<RunnerEvent> {
        let mut events = Vec::new();
        let mut finished = false;

        if let Some(task) = &self.active {
            loop {
                match task.receiver.try_recv() {
                    Ok(ev) => {
                        if matches!(
                            ev,
                            RunnerEvent::Finished { .. } | RunnerEvent::FailedToStart(_)
                        ) {
                            finished = true;
                        }
                        events.push(ev);
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        }

        if finished {
            self.active = None;
        }
        events
    }

    /// Requests cancellation of the active command's process group (`SIGTERM`).
    pub fn cancel(&mut self) {
        if let Some(task) = self.active.as_mut() {
            task.stdin.take();
            task.cancelled.store(true, Ordering::SeqCst);
            signal_process_group(task.pgid, libc::SIGTERM);
        }
    }
}

impl Drop for CommandRunner {
    fn drop(&mut self) {
        if let Some(mut task) = self.active.take() {
            task.stdin.take();
            task.cancelled.store(true, Ordering::SeqCst);
            signal_process_group(task.pgid, libc::SIGTERM);
        }
    }
}

fn stream_lines<R: Read>(
    reader: R,
    is_stderr: bool,
    tx: &mpsc::Sender<RunnerEvent>,
    egui_ctx: Option<&egui::Context>,
) {
    let mut buf_reader = BufReader::new(reader);
    let mut line_buf = Vec::with_capacity(256);

    loop {
        line_buf.clear();
        match buf_reader.read_until(b'\n', &mut line_buf) {
            Ok(0) => break,
            Ok(_) => {
                while matches!(line_buf.last(), Some(b'\n' | b'\r')) {
                    line_buf.pop();
                }
                let text = String::from_utf8_lossy(&line_buf).into_owned();
                let event = if is_stderr && text == SUDO_PROMPT_MARKER {
                    RunnerEvent::SudoPasswordRequested
                } else {
                    RunnerEvent::OutputLine { is_stderr, text }
                };
                if tx.send(event).is_err() {
                    break;
                }
                if let Some(ctx) = egui_ctx {
                    ctx.request_repaint();
                }
            }
            Err(err) => {
                let _ = tx.send(RunnerEvent::OutputLine {
                    is_stderr: true,
                    text: format!("[stream read error: {err}]"),
                });
                break;
            }
        }
    }
}

fn signal_process_group(pgid: u32, signal: libc::c_int) {
    if let Ok(raw_pid) = i32::try_from(pgid)
        && raw_pid > 0
    {
        // SAFETY: Sending a signal to a valid positive process group ID `-raw_pid` owned by this user.
        unsafe {
            libc::kill(-raw_pid, signal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn streams_stdout_and_stderr_and_reports_exit_code() {
        let mut runner = CommandRunner::new();
        let cmd = BuiltCommand {
            program: "sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                "echo hello_out; echo hello_err >&2; exit 3".to_owned(),
            ],
            cwd: None,
            needs_stdin_prompt: false,
            display_command: "sh ...".to_owned(),
        };

        runner.start(&cmd, None, None).expect("command should start");
        assert!(runner.is_running());

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut collected = Vec::new();
        while runner.is_running() && Instant::now() < deadline {
            collected.extend(runner.poll());
            thread::sleep(Duration::from_millis(20));
        }
        collected.extend(runner.poll());

        assert!(!runner.is_running());
        assert!(collected.iter().any(|e| {
            matches!(e, RunnerEvent::OutputLine { is_stderr: false, text } if text == "hello_out")
        }));
        assert!(collected.iter().any(|e| {
            matches!(e, RunnerEvent::OutputLine { is_stderr: true, text } if text == "hello_err")
        }));
        assert!(collected.iter().any(|e| {
            matches!(
                e,
                RunnerEvent::Finished {
                    exit_code: Some(3),
                    cancelled: false
                }
            )
        }));
    }

    #[test]
    fn sudo_prompt_marker_triggers_request_and_pipes_password_then_closes_stdin() {
        let mut runner = CommandRunner::new();
        let cmd = BuiltCommand {
            program: "sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                format!("echo '{SUDO_PROMPT_MARKER}' >&2; read pw; echo \"got:$pw\""),
            ],
            cwd: None,
            needs_stdin_prompt: true,
            display_command: "sh sudo sim".to_owned(),
        };

        runner.start(&cmd, None, None).expect("command should start");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_prompt = false;
        let mut collected = Vec::new();

        while runner.is_running() && Instant::now() < deadline {
            for ev in runner.poll() {
                if matches!(ev, RunnerEvent::SudoPasswordRequested) {
                    saw_prompt = true;
                    runner.provide_sudo_password(Some("my-sudo-pass".to_owned()));
                } else {
                    collected.push(ev);
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        collected.extend(runner.poll());

        assert!(saw_prompt);
        assert!(collected.iter().any(|e| {
            matches!(e, RunnerEvent::OutputLine { is_stderr: false, text } if text == "got:my-sudo-pass")
        }));
    }

    #[test]
    fn cancel_terminates_long_running_process_group() {
        let mut runner = CommandRunner::new();
        let cmd = BuiltCommand {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), "sleep 30".to_owned()],
            cwd: None,
            needs_stdin_prompt: false,
            display_command: "sleep 30".to_owned(),
        };

        runner.start(&cmd, None, None).expect("sleep should start");
        thread::sleep(Duration::from_millis(50));
        runner.cancel();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut collected = Vec::new();
        while runner.is_running() && Instant::now() < deadline {
            collected.extend(runner.poll());
            thread::sleep(Duration::from_millis(20));
        }

        assert!(!runner.is_running(), "cancelled process must exit promptly");
        assert!(collected.iter().any(|e| {
            matches!(e, RunnerEvent::Finished { cancelled: true, .. })
        }));
    }
}
