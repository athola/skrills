//! `skrills serve` ends its subagent runs and saves analytics however it is
//! stopped: SIGTERM, SIGINT, SIGHUP or the client closing stdin, over stdio and HTTP.
//!
//! A CLI child runs in its own process group, so nothing but the server
//! reaches it; a server that died at once on a signal left `claude` or
//! `codex` running (and billing) with nobody to stop it. These tests drive the
//! real binary, with `/bin/sh` standing in for the CLI.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_skrills");

/// Generous, for a loaded machine; every wait ends as soon as it can.
const DEADLINE: Duration = Duration::from_secs(20);

fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + DEADLINE;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn signal(pid: u32, name: &str) -> bool {
    Command::new("kill")
        .args([&format!("-{name}"), &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// A server under test, with a temp HOME and a fake CLI script. Dropping it
/// kills whatever is left, so a failing test leaves no process behind.
struct Server {
    home: tempfile::TempDir,
    child: Child,
}

impl Server {
    fn start(args: &[&str]) -> Self {
        Self::start_with(&mut Command::new(BIN), args)
    }

    fn start_with(command: &mut Command, args: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let pids = home.path().join("pids");
        // The script and one background process, as a CLI with a tool running.
        std::fs::write(
            home.path().join("agent.sh"),
            format!(
                "sleep 300 & echo \"$$ $!\" > '{0}.tmp'; mv '{0}.tmp' '{0}'; wait\n",
                pids.display()
            ),
        )
        .unwrap();
        let child = command
            .arg("serve")
            .args(args)
            .env("HOME", home.path())
            .env("SKRILLS_CLI_BINARY", "/bin/sh")
            .env("SKRILLS_SUBAGENTS_EXECUTION_MODE", "cli")
            .env("SKRILLS_AUTO_PERSIST", "1")
            .env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .env_remove("SKRILLS_AUTH_TOKEN")
            .env_remove("SKRILLS_CLI_TIMEOUT_MS")
            .env_remove("SKRILLS_SUBAGENTS_DEFAULT_BACKEND")
            .current_dir(home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self { home, child }
    }

    /// Where an HTTP server listens, and the reader that holds its stderr open.
    fn http_address(&mut self) -> (String, BufReader<ChildStderr>) {
        let mut stderr = BufReader::new(self.child.stderr.take().unwrap());
        let addr = stderr
            .by_ref()
            .lines()
            .map_while(Result::ok)
            .filter(|line| line.contains("MCP HTTP server listening"))
            .find_map(|line| {
                let (_, rest) = line.split_once("127.0.0.1:")?;
                let port: String = rest.chars().take_while(char::is_ascii_digit).collect();
                Some(format!("127.0.0.1:{port}"))
            })
            .expect("the server logs its address");
        (addr, stderr)
    }

    /// The server's log from here on. A thread keeps reading it, so the server
    /// never blocks on a full pipe.
    fn log(&mut self) -> Log {
        let stderr = BufReader::new(self.child.stderr.take().unwrap());
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in stderr.lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        Log(lines)
    }

    /// A stuck server stays up. This can only wait and look: a second is long
    /// enough to notice one that is not stuck, and a slow machine cannot fail it.
    fn assert_still_running(&mut self, why: &str) {
        std::thread::sleep(Duration::from_secs(1));
        assert!(self.child.try_wait().unwrap().is_none(), "{why}");
    }

    fn path(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }

    fn pids(&self) -> Option<Vec<u32>> {
        let text = std::fs::read_to_string(self.path("pids")).ok()?;
        Some(
            text.split_whitespace()
                .map(|p| p.parse().unwrap())
                .collect(),
        )
    }

    fn run_call(&self) -> String {
        let prompt = self.path("agent.sh");
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "run-subagent-async", "arguments": {"prompt": prompt}}
        })
        .to_string()
    }

    /// Waits until the fake CLI and its background process are running.
    fn wait_for_run(&self) -> Vec<u32> {
        let pids = wait_for("the fake CLI to start", || self.pids());
        assert_eq!(pids.len(), 2);
        for pid in &pids {
            assert!(signal(*pid, "0"), "{pid} is not running");
        }
        pids
    }

    fn wait_for_exit(&mut self) -> ExitStatus {
        wait_for("the server to exit", || self.child.try_wait().unwrap())
    }

    /// After an orderly exit nothing of the run is left, its record is
    /// final, and analytics are on disk.
    fn assert_clean_exit(&mut self, run: &[u32]) {
        let status = self.wait_for_exit();
        assert!(status.success(), "server exit: {status:?}");
        for pid in run {
            wait_for(&format!("{pid} to be gone"), || {
                (!signal(*pid, "0")).then_some(())
            });
        }
        let runs = std::fs::read_to_string(self.path(".codex/subagents/runs.json")).unwrap();
        assert!(runs.contains("\"Failed\""), "{runs}");
        assert!(runs.contains("interrupted"), "{runs}");
        assert!(self.path(".skrills/analytics_cache.json").exists());
    }
}

struct Log(Receiver<String>);

impl Log {
    /// Waits for the server to log `text`.
    fn wait_for(&self, text: &str) {
        let end = Instant::now() + DEADLINE;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.0.recv_timeout(left) {
                Ok(line) if line.contains(text) => return,
                Ok(_) => {}
                Err(e) => panic!("the server never logged {text:?}: {e}"),
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for pid in self.pids().unwrap_or_default() {
            signal(pid, "KILL");
        }
    }
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

/// A stdio server with one run in flight, and the pids of that run.
fn stdio_server_with_a_run() -> (Server, Vec<u32>) {
    let mut server = Server::start(&[]);
    let call = server.run_call();
    let stdin = server.child.stdin.as_mut().unwrap();
    for message in [INITIALIZE, INITIALIZED, &call] {
        writeln!(stdin, "{message}").unwrap();
    }
    let pids = server.wait_for_run();
    (server, pids)
}

#[test]
fn sigterm_over_stdio_ends_the_run_and_saves_analytics() {
    let (mut server, run) = stdio_server_with_a_run();
    assert!(signal(server.child.id(), "TERM"));
    server.assert_clean_exit(&run);
}

#[test]
fn sigint_over_stdio_ends_the_run_and_saves_analytics() {
    let (mut server, run) = stdio_server_with_a_run();
    assert!(signal(server.child.id(), "INT"));
    server.assert_clean_exit(&run);
}

/// Closing the terminal sends SIGHUP, whose default is to die at once.
#[test]
fn sighup_ends_the_run_and_saves_analytics() {
    let (mut server, run) = stdio_server_with_a_run();
    assert!(signal(server.child.id(), "HUP"));
    server.assert_clean_exit(&run);
}

/// A terminal that really closed takes stderr with it, so every log line the
/// shutdown writes fails.
#[test]
fn sighup_with_stderr_gone_still_ends_the_run_and_saves_analytics() {
    let (mut server, run) = stdio_server_with_a_run();
    drop(server.child.stderr.take());
    assert!(signal(server.child.id(), "HUP"));
    server.assert_clean_exit(&run);
}

/// `nohup` starts the server with SIGHUP ignored, to outlive the terminal.
#[test]
fn sighup_is_ignored_under_nohup() {
    let mut server = Server::start_with(Command::new("nohup").arg(BIN), &[]);
    let call = server.run_call();
    let stdin = server.child.stdin.as_mut().unwrap();
    for message in [INITIALIZE, INITIALIZED, &call] {
        writeln!(stdin, "{message}").unwrap();
    }
    let run = server.wait_for_run();

    assert!(signal(server.child.id(), "HUP"));
    server.assert_still_running("SIGHUP stopped the server");
    for pid in &run {
        assert!(signal(*pid, "0"), "{pid} was stopped");
    }
    assert!(signal(server.child.id(), "TERM"));
    server.assert_clean_exit(&run);
}

#[test]
fn closed_stdin_ends_the_run_and_saves_analytics() {
    let (mut server, run) = stdio_server_with_a_run();
    drop(server.child.stdin.take());
    server.assert_clean_exit(&run);
}

/// POSTs one MCP message and returns the session id header, if any.
fn post(addr: &str, session: Option<&str>, body: &str) -> Option<String> {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    let session = session
        .map(|id| format!("Mcp-Session-Id: {id}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\n{session}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 2"), "{response}");
    response.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("mcp-session-id")
            .then(|| value.trim().to_string())
    })
}

/// An HTTP server with one run in flight, the pids of that run, and the reader
/// that holds the server's stderr open.
fn http_server_with_a_run() -> (Server, Vec<u32>, BufReader<ChildStderr>) {
    let mut server = Server::start(&["--http", "127.0.0.1:0"]);
    let (addr, stderr) = server.http_address();

    let session = post(&addr, None, INITIALIZE).expect("a session id");
    post(&addr, Some(&session), INITIALIZED);
    post(&addr, Some(&session), &server.run_call());
    let run = server.wait_for_run();
    (server, run, stderr)
}

#[test]
fn sigterm_over_http_ends_the_run_and_saves_analytics() {
    let (mut server, run, stderr) = http_server_with_a_run();
    // Keep draining so a chatty server never blocks on a full pipe.
    std::thread::spawn(move || stderr.lines().for_each(drop));
    assert!(signal(server.child.id(), "TERM"));
    server.assert_clean_exit(&run);
}

#[test]
fn sighup_over_http_with_stderr_gone_still_ends_the_run_and_saves_analytics() {
    let (mut server, run, stderr) = http_server_with_a_run();
    drop(stderr);
    assert!(signal(server.child.id(), "HUP"));
    server.assert_clean_exit(&run);
}

/// An initialized stdio server whose shutdown cannot finish: the analytics save
/// is held up by a FIFO nobody writes to, in place of a hung disk.
fn server_with_a_stuck_shutdown() -> Server {
    let mut server = Server::start(&[]);
    std::fs::create_dir_all(server.path(".skrills")).unwrap();
    make_fifo(&server.path(".skrills/analytics_cache.json"));
    let stdin = server.child.stdin.as_mut().unwrap();
    writeln!(stdin, "{INITIALIZE}").unwrap();
    let mut reply = String::new();
    BufReader::new(server.child.stdout.as_mut().unwrap())
        .read_line(&mut reply)
        .unwrap();
    server
}

/// A shutdown that cannot finish still ends on the next signal.
#[test]
fn a_second_signal_ends_a_stuck_shutdown() {
    let mut server = server_with_a_stuck_shutdown();
    let log = server.log();

    assert!(signal(server.child.id(), "TERM"));
    log.wait_for("stopping the server");
    server.assert_still_running("the first signal starts an orderly shutdown, which is stuck here");
    assert!(signal(server.child.id(), "TERM"));

    let status = server.wait_for_exit();
    assert_eq!(status.code(), Some(143), "{status:?}");
}

/// Clients commonly close stdin and then send SIGTERM. That first signal must
/// not cut short the shutdown the closed stdin began.
#[test]
fn a_signal_after_stdin_closed_lets_the_shutdown_finish() {
    let mut server = server_with_a_stuck_shutdown();
    let log = server.log();

    drop(server.child.stdin.take());
    log.wait_for("the server ended");
    assert!(signal(server.child.id(), "TERM"));
    log.wait_for("already stopping");
    server.assert_still_running("the signal ended a shutdown that was already under way");
    assert!(signal(server.child.id(), "TERM"));

    let status = server.wait_for_exit();
    assert_eq!(status.code(), Some(143), "{status:?}");
}

fn make_fifo(path: &Path) {
    let status = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(status.success());
}

/// Nothing but the server starts the import, so this drives the real one: a
/// transcript written while it runs has to show up in the dashboard's data.
#[test]
fn an_http_server_imports_skill_loads_from_transcripts() {
    let mut server = Server::start_with(
        Command::new(BIN)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME"),
        &["--http", "127.0.0.1:0"],
    );
    let project = server.path(".claude/projects/fixture");
    std::fs::create_dir_all(&project).unwrap();
    let lines = [
        r#"{"type":"assistant","uuid":"a1","sessionId":"s1","timestamp":"2026-01-02T03:04:05Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Skill","input":{"skill":"imported-skill"}}]}}"#,
        r#"{"type":"user","uuid":"u1","sessionId":"s1","timestamp":"2026-01-02T03:04:06Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"Launching skill: imported-skill"}]}}"#,
    ];
    std::fs::write(project.join("s1.jsonl"), lines.join("\n") + "\n").unwrap();
    let (addr, stderr) = server.http_address();
    std::thread::spawn(move || stderr.lines().for_each(drop));

    let body = wait_for("the import", || {
        let body = get(&addr, "/api/metrics/loads");
        body.contains("imported-skill").then_some(body)
    });

    assert!(body.contains(r#""loads":1"#), "{body}");
    assert!(body.contains("2026-01-02T03:04:05"), "{body}");
}

/// The body of a GET response.
fn get(addr: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    body.to_string()
}
