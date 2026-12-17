//! Exercise the protocol and the real Winc command transport without a network,
//! a model account or a system installation of Codex.

use super::protocol::{Event, Session, Settings};
use winc_config::Json;
use winc_editor::shell::Shell;

fn test_shell() -> Shell {
    Shell::with_vars(std::env::vars_os().collect())
}

#[test]
fn program_is_a_name_or_an_absolute_path_without_shell_expansion() {
    for name in ["codex", "codex.exe"] {
        assert!(super::valid_program(name, false));
        assert!(super::valid_program(name, true));
    }
    assert!(super::valid_program("/opt/CLI tools/codex", false));
    assert!(super::valid_program(r"C:\bin\codex.exe", true));
    assert!(!super::valid_program(r"C:\bin\codex.exe", false));
    assert!(!super::valid_program("/opt/bin/codex", true));
    for bad in [
        "",
        "..",
        "-x",
        "./codex",
        "../bin/codex",
        r"bin\codex",
        "codex --flag",
        "codex\n",
    ] {
        assert!(!super::valid_program(bad, false), "{bad}");
        assert!(!super::valid_program(bad, true), "{bad}");
    }
}

fn receive(session: &mut Session, line: &str) -> Option<Event> {
    session
        .receive(
            &Json::parse(line).unwrap(),
            &Settings::default(),
            &mut Vec::new(),
        )
        .unwrap()
}

#[test]
fn prompt_is_data_and_resume_does_not_replay_history() {
    let mut session = Session::resume("t".into());
    let start = session.start(&Settings::default());
    assert_eq!(start.get("method").unwrap().as_str(), Some("thread/resume"));
    let params = start.get("params").unwrap();
    assert_eq!(params.get("sandbox").unwrap().as_str(), Some("read-only"));
    assert_eq!(
        params.get("approvalPolicy").unwrap().as_str(),
        Some("never")
    );
    let message = "中文\n\"quoted\" \\ $(touch BAD)";
    let line = session.send(message).compact();
    assert_eq!(line.lines().count(), 1);
    let parsed = Json::parse(&line).unwrap();
    let params = parsed.get("params").unwrap();
    assert_eq!(params.get("threadId").unwrap().as_str(), Some("t"));
    let input = params.get("input").unwrap().as_array().unwrap();
    assert_eq!(input.len(), 1);
    assert_eq!(input[0].get("text").unwrap().as_str(), Some(message));
}

#[test]
fn filters_stale_events_and_uses_completed_text_only_when_needed() {
    let mut session = Session::resume("t".into());
    session.send("hi");
    receive(&mut session, r#"{"id":3,"result":{"turn":{"id":"r"}}}"#);
    for (thread, turn, expected) in [
        ("other", "r", None),
        ("t", "old", None),
        ("t", "r", Some(Event::Text("Hi".into()))),
    ] {
        let line = format!(
            r#"{{"method":"item/agentMessage/delta","params":{{"threadId":"{thread}","turnId":"{turn}","itemId":"a","delta":"Hi"}}}}"#
        );
        assert_eq!(receive(&mut session, &line), expected);
    }
    assert_eq!(
        receive(
            &mut session,
            r#"{"method":"item/completed","params":{"threadId":"t","turnId":"r","item":{"type":"agentMessage","id":"a","text":"Hi"}}}"#
        ),
        None
    );
    assert_eq!(
        receive(
            &mut session,
            r#"{"method":"item/completed","params":{"threadId":"t","turnId":"r","item":{"type":"agentMessage","id":"b","text":"Bye"}}}"#
        ),
        Some(Event::Text("\n\nBye".into()))
    );
    assert!(session.stop().is_some());
    assert!(session.stop().is_none());
    assert_eq!(
        receive(
            &mut session,
            r#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"r","status":"interrupted"}}}"#
        ),
        Some(Event::Interrupted)
    );
    assert!(!session.active());
    assert!(session.stop().is_none());
}

#[test]
fn unknown_server_request_is_not_approved() {
    let mut out = Vec::new();
    let msg =
        Json::parse(r#"{"id":"ask","method":"item/commandExecution/requestApproval","params":{}}"#)
            .unwrap();
    Session::default()
        .receive(&msg, &Settings::default(), &mut out)
        .unwrap();
    assert_eq!(out[0].get("id").unwrap().as_str(), Some("ask"));
    assert!(out[0].get("error").is_some());
    assert!(out[0].get("result").is_none());
}

#[cfg(unix)]
mod transport {
    use super::super::worker::{Control, Worker};
    use super::*;
    use std::time::Duration;
    use winc_backend::{Target, remote};

    const FAKE: &str = r#"#!/bin/sh
set -eu
test "$1" = app-server
test -f workspace-marker
expect() {
  IFS= read -r line
  case "$line" in *"$1"*) ;; *) exit 12;; esac
}
expect '"method":"initialize"'
echo '{"id":1,"result":{}}'
expect '"method":"initialized"'
expect '"method":"thread/start"'
echo '{"id":2,"result":{"thread":{"id":"thread"}}}'
expect '"method":"turn/start"'
echo '{"id":3,"result":{"turn":{"id":"first"}}}'
echo '{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"first","itemId":"a","delta":"你好"}}'
expect '"method":"turn/interrupt"'
echo '{"id":4,"result":{}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"first","status":"interrupted"}}}'
expect '"method":"turn/start"'
echo '{"id":5,"result":{"turn":{"id":"next"}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"next","status":"completed"}}}'
IFS= read -r line
"#;

    fn register(target: &Target) {
        let (server_in, client_out) = std::io::pipe().unwrap();
        let (client_in, server_out) = std::io::pipe().unwrap();
        std::thread::spawn(move || {
            let _ = remote::serve(server_in, server_out);
        });
        let conn = remote::Connection::over(client_in, client_out).unwrap();
        remote::register(target.clone(), conn);
    }

    #[test]
    #[ignore = "requires an installed Codex CLI; opens a thread through Winc's loopback server"]
    fn installed_codex_over_remote_transport() {
        let _guard = crate::app::snapshot::remote::remote_test();
        let target = Target::new("winc-chat-cli-test").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let program = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("codex"))
            .find(|path| path.is_file())
            .expect("codex on PATH");
        register(&target);
        let settings = Settings {
            program: program.to_str().unwrap().to_owned(),
            ..Settings::default()
        };
        let workspace = winc_backend::virtual_path(&target, root.as_os_str().as_encoded_bytes());
        let worker = Worker::launch(workspace, test_shell(), settings, String::new(), || {});
        let event = worker.events.recv_timeout(Duration::from_secs(50)).unwrap();
        drop(worker);
        remote::disconnect(&target);
        assert!(
            matches!(event, Event::Thread(ref id) if !id.is_empty()),
            "{event:?}"
        );
    }

    #[test]
    fn interrupt_while_waiting_for_initialize_terminates_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("silent-codex");
        winc_backend::testing::write_script(&program, "#!/bin/sh\ncat >/dev/null\n");
        let settings = Settings {
            program: program.to_str().unwrap().to_owned(),
            ..Settings::default()
        };
        let worker = Worker::launch(
            dir.path().into(),
            test_shell(),
            settings,
            String::new(),
            || {},
        );
        worker
            .commands
            .send(Control::Send("cancel".into()))
            .unwrap();
        worker.commands.send(Control::Interrupt).unwrap();
        assert_eq!(
            worker.events.recv_timeout(Duration::from_secs(4)).unwrap(),
            Event::Interrupted
        );
        assert_eq!(
            worker.events.recv_timeout(Duration::from_secs(4)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    fn run(remote_host: bool) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let program = root.join("codex fixture");
        winc_backend::testing::write_script(&program, FAKE);
        std::fs::write(root.join("workspace-marker"), "").unwrap();
        let target = Target::new("winc-chat-test").unwrap();
        let root = if remote_host {
            register(&target);
            winc_backend::virtual_path(&target, root.as_os_str().as_encoded_bytes())
        } else {
            root
        };
        let settings = Settings {
            program: program.to_str().unwrap().to_owned(),
            ..Settings::default()
        };
        let worker = Worker::launch(root, test_shell(), settings, String::new(), || {});
        let next = || worker.events.recv_timeout(Duration::from_secs(10)).unwrap();
        worker.commands.send(Control::Send("first".into())).unwrap();
        assert_eq!(next(), Event::Thread("thread".into()));
        assert_eq!(next(), Event::Text("你好".into()));
        worker.commands.send(Control::Interrupt).unwrap();
        assert_eq!(next(), Event::Interrupted);
        worker
            .commands
            .send(Control::Send("follow-up".into()))
            .unwrap();
        assert_eq!(next(), Event::Done);
        drop(worker);
        if remote_host {
            assert!(remote::requests(&target) > 0);
            remote::disconnect(&target);
        }
    }

    #[test]
    fn local_conversation() {
        run(false);
    }

    #[test]
    fn remote_conversation() {
        let _guard = crate::app::snapshot::remote::remote_test();
        run(true);
    }

    #[test]
    fn disconnected_remote_never_runs_local_program() {
        let target = Target::new("winc-chat-disconnected").unwrap();
        let root = winc_backend::virtual_path(&target, b"/");
        let worker = Worker::launch(
            root,
            test_shell(),
            Settings {
                program: "/usr/bin/true".into(),
                ..Settings::default()
            },
            String::new(),
            || {},
        );
        let failure = worker.events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(failure,Event::Failed(ref e) if e.starts_with("/usr/bin/true:")),
            "{failure:?}"
        );
    }
}

#[test]
#[ignore = "requires a local Codex CLI; starts a thread without sending any prompts"]
fn installed_codex_handshake() {
    use super::worker::Worker;
    let dir = tempfile::tempdir().unwrap();
    let worker = Worker::launch(
        dir.path().to_owned(),
        test_shell(),
        Settings::default(),
        String::new(),
        || {},
    );
    let event = worker
        .events
        .recv_timeout(std::time::Duration::from_secs(50))
        .unwrap();
    assert!(
        matches!(event,Event::Thread(ref id) if !id.is_empty()),
        "{event:?}"
    );
}

#[test]
fn starting_over_discards_thread_draft_and_old_output() {
    let mut chat = super::Chat::default();
    chat.prompt.set_text("draft");
    chat.accept(Event::Thread("first".into()));
    chat.accept(Event::Text("old".into()));
    chat.accept(Event::Interrupted);
    chat.reset();
    assert!(chat.thread.is_empty());
    assert!(chat.prompt.is_multiline());
    assert!(chat.prompt.text().is_empty());
    assert!(chat.messages.is_empty());
    assert!(!chat.busy());
}

#[test]
fn settings_cannot_cross_hosts() {
    let remote = |host| {
        let target = winc_backend::Target::new(host).unwrap();
        winc_backend::virtual_path(&target, b"/same")
    };
    let a = super::settings_path(&remote("one"));
    let b = super::settings_path(&remote("two"));
    if a.is_some() {
        assert_ne!(a, b);
        assert_ne!(a, super::settings_path(std::path::Path::new("/same")));
    }
}

#[test]
fn early_notifications_and_a_late_reply_do_not_lose_or_restart_a_turn() {
    let mut session = Session::resume("t".into());
    session.send("hi");
    let started = r#"{"method":"turn/started","params":{"threadId":"t","turn":{"id":"r"}}}"#;
    receive(&mut session, started);
    assert!(session.active());
    let delta = r#"{"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"r","itemId":"a","delta":"hello"}}"#;
    assert_eq!(
        receive(&mut session, delta),
        Some(Event::Text("hello".into()))
    );
    let completed = r#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"r","status":"completed"}}}"#;
    assert_eq!(receive(&mut session, completed), Some(Event::Done));
    receive(&mut session, r#"{"id":3,"result":{"turn":{"id":"r"}}}"#);
    assert!(!session.active());
    session.send("next");
    receive(&mut session, started);
    assert!(!session.active());
    receive(&mut session, r#"{"id":4,"result":{"turn":{"id":"next"}}}"#);
    assert!(session.active());
    assert_eq!(receive(&mut session, delta), None);
}
