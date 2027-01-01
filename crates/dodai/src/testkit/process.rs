//! Running the binary of a product: to its end, or in a conversation on stdin and stdout.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::TestHome;

/// Far more than any answer takes, even on a machine that is busy with other work.
const DEADLINE: Duration = Duration::from_secs(120);

/// What a finished process left behind.
#[derive(Debug)]
pub struct Outcome {
    /// Its exit code.
    pub exit: i32,
    /// Everything it printed.
    pub stdout: String,
    /// Everything it reported.
    pub stderr: String,
}

impl Outcome {
    /// The result of a successful call.
    #[track_caller]
    pub fn json(&self) -> Value {
        assert_eq!((self.exit, self.stderr.as_str()), (0, ""), "{self:?}");
        serde_json::from_str(&self.stdout).unwrap()
    }

    /// The error object of a failed call, which prints nothing else.
    #[track_caller]
    pub fn error(&self, exit: i32, code: &str) -> Value {
        assert_eq!((self.exit, self.stdout.as_str()), (exit, ""), "{self:?}");
        assert!(self.stderr.is_ascii());
        assert_eq!(self.stderr.lines().count(), 1, "{self:?}");
        let error: Value = serde_json::from_str(&self.stderr).unwrap();
        assert_eq!(error["code"], code, "{error}");
        assert!(error["message"].is_string() && error["retryable"].is_boolean());
        error
    }
}

/// Waits for the process. After `limit` it stops exactly this process and panics.
#[track_caller]
pub fn wait(child: &mut Child, limit: Duration) -> ExitStatus {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if started.elapsed() >= limit {
            // Killing fails only when the process has just ended.
            let _ = child.kill();
            let _ = child.wait();
            panic!("the process did not exit within {limit:?} and was stopped");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Runs a started process to its end. An output that is not piped counts as empty.
#[track_caller]
pub fn collect(mut child: Child) -> Outcome {
    // Read while the process runs: it would wait forever for room in a full pipe.
    let stdout = child.stdout.take().map(read_all);
    let stderr = child.stderr.take().map(read_all);
    let status = wait(&mut child, DEADLINE);
    let text = |reader: Option<JoinHandle<String>>| {
        reader.map_or_else(String::new, |reader| reader.join().unwrap())
    };
    Outcome {
        exit: status.code().unwrap(),
        stdout: text(stdout),
        stderr: text(stderr),
    }
}

fn read_all(mut pipe: impl Read + Send + 'static) -> JoinHandle<String> {
    thread::spawn(move || {
        let mut text = String::new();
        pipe.read_to_string(&mut text).unwrap();
        text
    })
}

/// Runs a command to its end.
#[track_caller]
pub fn finish(command: &mut Command) -> Outcome {
    let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    collect(command.spawn().unwrap())
}

/// Runs a command to its end with this text on stdin.
#[track_caller]
pub fn finish_with_stdin(command: &mut Command, stdin: &[u8]) -> Outcome {
    // A file cannot fill up like a pipe, so nothing has to feed the process while it runs.
    let input = TestHome::new();
    let path = input.path().join("stdin");
    std::fs::write(&path, stdin).unwrap();
    finish(command.stdin(std::fs::File::open(&path).unwrap()))
}

/// A running batch or MCP server. Dropping it stops exactly this process.
#[derive(Debug)]
pub struct Conversation {
    child: Child,
    stdin: Option<Sender<Vec<u8>>>,
    lines: Receiver<String>,
}

impl Conversation {
    /// Starts the command.
    pub fn start(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // A process that does not read blocks the writer and not the test, so that the
        // deadline of `receive` or `close` applies.
        let mut pipe = child.stdin.take().unwrap();
        let (stdin, input) = channel::<Vec<u8>>();
        thread::spawn(move || {
            // Writing fails when the process has ended.
            while input
                .recv()
                .is_ok_and(|bytes| pipe.write_all(&bytes).is_ok())
            {}
        });
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = channel();
        thread::spawn(move || {
            for line in stdout.lines() {
                if sender.send(line.unwrap()).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines,
        }
    }

    /// Sends bytes as they are, without waiting until the process reads them.
    pub fn send_bytes(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_ref().unwrap();
        stdin.send(bytes.to_vec()).expect("the process has ended");
    }

    /// Sends one line of text.
    pub fn send_line(&mut self, line: &str) {
        self.send_bytes(format!("{line}\n").as_bytes());
    }

    /// Sends one message.
    pub fn send(&mut self, message: &Value) {
        self.send_line(&message.to_string());
    }

    /// The next line of output.
    #[track_caller]
    pub fn receive(&self) -> Value {
        let line = self.lines.recv_timeout(DEADLINE).expect("no answer");
        assert!(line.is_ascii(), "{line}");
        serde_json::from_str(&line).unwrap()
    }

    /// Sends a message and returns the answer.
    #[track_caller]
    pub fn ask(&mut self, message: &Value) -> Value {
        self.send(message);
        self.receive()
    }

    /// Closes stdin, waits for the process and asserts that it had nothing more to say.
    #[track_caller]
    pub fn close(mut self) -> ExitStatus {
        self.stdin = None;
        let status = wait(&mut self.child, DEADLINE);
        assert_eq!(self.lines.recv_timeout(DEADLINE).ok(), None);
        status
    }

    /// Kills the process and waits until it is gone.
    pub fn kill(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        // Killing fails only when the process has ended, which is what is wanted.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.stop();
    }
}
