//! Only the worker touches pipes or the SSH connection. Dropping the UI handle
//! disconnects its command channel, including during startup and window close.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use winc_backend::{local, remote};
use winc_config::Json;
use winc_editor::background::spawn_blocking;
use winc_editor::shell::Shell;

use super::protocol::{Event, Session, Settings, initialize};

const LINE_LIMIT: u64 = 16 << 20;
const START_TIMEOUT: Duration = Duration::from_secs(45);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(600);

pub(super) enum Control {
    Send(String),
    Interrupt,
}

pub(super) struct Worker {
    pub commands: Sender<Control>,
    pub events: Receiver<Event>,
}

impl Worker {
    pub fn launch(
        root: PathBuf,
        shell: Shell,
        settings: Settings,
        thread: String,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (commands, rx) = mpsc::channel();
        let (tx, events) = mpsc::sync_channel(128);
        spawn_blocking(move || {
            let emit = |event| {
                let ok = tx.send(event).is_ok();
                wake();
                ok
            };
            let result = Process::open(&root, &settings.program, &shell)
                .map_err(|e| format!("{}: {e}", settings.program))
                .and_then(|mut process| process.run(&settings, thread, rx, emit));
            if let Err(error) = result {
                emit(Event::Failed(error));
            }
            drop(tx);
            wake();
        });
        Self { commands, events }
    }
}

enum Owner {
    Local { _child: local::PipedProcess },
    Remote(remote::Stopper),
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Self::Remote(stop) = self {
            stop.stop();
        }
    }
}

struct Process {
    _owner: Owner,
    input: Box<dyn Write>,
    lines: Receiver<io::Result<Json>>,
}

fn read_line(reader: &mut impl BufRead) -> io::Result<Json> {
    let mut line = String::new();
    let n = reader.take(LINE_LIMIT).read_line(&mut line)?;
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Codex app-server exited",
        ));
    }
    if !line.ends_with('\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Incomplete or oversized Codex message",
        ));
    }
    Json::parse(&line)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid Codex JSON"))
}

impl Process {
    fn open(root: &Path, program: &str, shell: &Shell) -> io::Result<Self> {
        if winc_backend::is_remote(root) {
            let mut exec = remote::Exec::new(program)
                .arg("app-server")
                .arg("--listen")
                .arg("stdio://")
                .keep_stdin();
            // The server starts outside the login shell. Resolve PATH on the
            // target so it also finds user-installed CLIs and their runtimes.
            for (name, value) in winc_editor::remote_env::tool_env(root, true) {
                exec = exec.env(name, value);
            }
            let mut running = remote::spawn(root, &exec)?;
            // Do not collect unbounded server logs or copy credentials across hosts.
            running.forward_stderr(|_| {});
            return Ok(Self::with_pipes(
                Owner::Remote(running.stopper()),
                running.input(),
                running,
            ));
        }
        let mut command = shell.command(Path::new(program));
        command
            .args(["app-server", "--listen", "stdio://"])
            .stderr(Stdio::null());
        let (child, input, output) = local::PipedProcess::spawn(&mut command, root)?;
        Ok(Self::with_pipes(
            Owner::Local { _child: child },
            input,
            output,
        ))
    }

    fn with_pipes(
        owner: Owner,
        input: impl Write + 'static,
        output: impl Read + Send + 'static,
    ) -> Self {
        let (tx, lines) = mpsc::sync_channel(16);
        spawn_blocking(move || {
            let mut reader = BufReader::new(output);
            loop {
                let line = read_line(&mut reader);
                let end = line.is_err();
                if tx.send(line).is_err() || end {
                    break;
                }
            }
        });
        Self {
            _owner: owner,
            input: Box::new(input),
            lines,
        }
    }

    fn write(&mut self, message: Json) -> Result<(), String> {
        writeln!(self.input, "{}", message.compact())
            .and_then(|()| self.input.flush())
            .map_err(|e| e.to_string())
    }

    fn run(
        &mut self,
        settings: &Settings,
        thread: String,
        commands: Receiver<Control>,
        emit: impl Fn(Event) -> bool,
    ) -> Result<(), String> {
        let mut session = Session::resume(thread);
        self.write(initialize())?;
        let mut waiting = None;
        let mut ready = false;
        let mut idle = None;
        let mut startup = Some(Instant::now() + START_TIMEOUT);
        let mut stopping = None;
        let mut out = Vec::new();
        loop {
            match commands.try_recv() {
                Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => {}
                Ok(Control::Send(prompt)) => {
                    idle = None;
                    waiting = Some(prompt);
                }
                Ok(Control::Interrupt) => {
                    if idle.is_none() {
                        if !ready || waiting.is_some() {
                            emit(Event::Interrupted);
                            return Ok(());
                        }
                        stopping = Some(Instant::now() + STOP_TIMEOUT);
                    }
                }
            }
            if ready && let Some(prompt) = waiting.take() {
                self.write(session.send(&prompt))?;
                startup = Some(Instant::now() + START_TIMEOUT);
            }
            if stopping.is_some()
                && let Some(stop) = session.stop()
            {
                self.write(stop)?;
            }
            let now = Instant::now();
            if idle.is_some_and(|deadline| now >= deadline) {
                return Ok(());
            }
            if stopping.is_some_and(|deadline| now >= deadline) {
                emit(Event::Interrupted);
                return Ok(());
            }
            if startup.is_some_and(|deadline| now >= deadline) {
                return Err("Codex did not respond in time".into());
            }
            let msg = match self.lines.recv_timeout(Duration::from_millis(80)) {
                Ok(Ok(msg)) => msg,
                Ok(Err(error)) => return Err(error.to_string()),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("Codex disconnected".into());
                }
            };
            let event = session.receive(&msg, settings, &mut out)?;
            for json in out.drain(..) {
                self.write(json)?;
            }
            if session.active() {
                startup = None;
            }
            if let Some(event) = event {
                match &event {
                    Event::Thread(_) => {
                        ready = true;
                        startup = None;
                    }
                    Event::Done | Event::Failed(_) | Event::Interrupted => {
                        idle = Some(Instant::now() + IDLE);
                        stopping = None;
                    }
                    _ => {}
                }
                if !emit(event) {
                    return Ok(());
                }
            }
        }
    }
}
