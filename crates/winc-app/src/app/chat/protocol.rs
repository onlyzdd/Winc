//! Codex app-server v2 (JSON lines). One instance serves one workspace conversation.
//! Keep transport and UI out of this state machine so late notifications can be tested.

use winc_config::Json;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    pub program: String,
    pub model: String,
    pub write: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            program: "codex".into(),
            model: String::new(),
            write: false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Event {
    Thread(String),
    Text(String),
    Activity(String),
    Done,
    Interrupted,
    Failed(String),
}

fn string(s: &str) -> Json {
    Json::String(s.to_owned())
}

fn text<'a>(value: &'a Json, key: &str) -> &'a str {
    value.get(key).and_then(Json::as_str).unwrap_or_default()
}

fn request(id: u32, method: &str, params: Json) -> Json {
    Json::object([
        ("id", Json::Number(id.into())),
        ("method", string(method)),
        ("params", params),
    ])
}

pub(super) fn initialize() -> Json {
    let info = Json::object([
        ("name", string("winc")),
        ("version", string(env!("CARGO_PKG_VERSION"))),
    ]);
    request(1, "initialize", Json::object([("clientInfo", info)]))
}

#[derive(Default)]
pub(super) struct Session {
    pub thread: String,
    turn: String,
    previous_turn: String,
    next: u32,
    pending: Option<u32>,
    interrupt: Option<u32>,
    streamed: String,
}

impl Session {
    pub fn resume(thread: String) -> Self {
        Self {
            thread,
            ..Self::default()
        }
    }

    pub fn active(&self) -> bool {
        !self.turn.is_empty()
    }

    pub fn start(&self, settings: &Settings) -> Json {
        let mut params = vec![
            (
                "sandbox",
                string(if settings.write {
                    "workspace-write"
                } else {
                    "read-only"
                }),
            ),
            ("approvalPolicy", string("never")),
        ];
        if !settings.model.is_empty() {
            params.push(("model", string(&settings.model)));
        }
        let method = if self.thread.is_empty() {
            "thread/start"
        } else {
            params.push(("threadId", string(&self.thread)));
            "thread/resume"
        };
        request(2, method, Json::object(params))
    }

    pub fn send(&mut self, message: &str) -> Json {
        self.next += 1;
        self.pending = Some(self.next + 2);
        self.streamed.clear();
        let input = Json::object([("type", string("text")), ("text", string(message))]);
        request(
            self.next + 2,
            "turn/start",
            Json::object([
                ("threadId", string(&self.thread)),
                ("input", Json::Array(vec![input])),
            ]),
        )
    }

    pub fn stop(&mut self) -> Option<Json> {
        if self.turn.is_empty() || self.interrupt.is_some() {
            return None;
        }
        self.next += 1;
        self.interrupt = Some(self.next + 2);
        Some(request(
            self.next + 2,
            "turn/interrupt",
            Json::object([
                ("threadId", string(&self.thread)),
                ("turnId", string(&self.turn)),
            ]),
        ))
    }

    /// Process one message. Never accept an elevation or tool request implicitly.
    pub fn receive(
        &mut self,
        msg: &Json,
        settings: &Settings,
        out: &mut Vec<Json>,
    ) -> Result<Option<Event>, String> {
        let method = text(msg, "method");
        if let Some(id) = msg.get("id") {
            if !method.is_empty() {
                let error = Json::object([
                    ("code", Json::Number(-32601.0)),
                    ("message", string("Unsupported client request")),
                ]);
                out.push(Json::object([("id", id.clone()), ("error", error)]));
                return Ok(None);
            }
            let Some(id) = id.as_number() else {
                return Ok(None);
            };
            let pending = self.pending.map(f64::from) == Some(id);
            let interrupt = self.interrupt.map(f64::from) == Some(id);
            if !pending && !interrupt && id != 1.0 && id != 2.0 {
                return Ok(None);
            }
            if let Some(error) = msg.get("error") {
                return Err(text(error, "message").to_owned());
            }
            let result = msg.get("result").ok_or("Invalid Codex response")?;
            if id == 1.0 {
                out.push(Json::object([("method", string("initialized"))]));
                out.push(self.start(settings));
            } else if id == 2.0 {
                let thread = result
                    .get("thread")
                    .map(|t| text(t, "id"))
                    .filter(|s| !s.is_empty())
                    .ok_or("Missing Codex thread id")?;
                if !self.thread.is_empty() && thread != self.thread {
                    return Err("Unexpected Codex thread".into());
                }
                self.thread = thread.to_owned();
                return Ok(Some(Event::Thread(self.thread.clone())));
            } else if pending {
                self.pending = None;
                let turn = result
                    .get("turn")
                    .map(|t| text(t, "id"))
                    .filter(|s| !s.is_empty())
                    .ok_or("Missing Codex turn id")?;
                if self.active() && turn != self.turn {
                    return Err("Unexpected Codex turn".into());
                }
                self.turn = turn.to_owned();
            }
            return Ok(None);
        }

        let Some(p) = msg.get("params") else {
            return Ok(None);
        };
        if self.thread.is_empty() || text(p, "threadId") != self.thread {
            return Ok(None);
        }
        // A notification can be in the pipe before the reply to turn/start.
        // Do not drop the first tokens or revive a turn that has already ended.
        if method == "turn/started" && self.pending.is_some() && !self.active() {
            if let Some(id) = p.get("turn").map(|t| text(t, "id"))
                && !id.is_empty()
                && id != self.previous_turn
            {
                self.turn = id.to_owned();
            }
            return Ok(None);
        }
        if method == "turn/completed" {
            let turn = p.get("turn").ok_or("Missing Codex turn")?;
            if self.turn.is_empty() || text(turn, "id") != self.turn {
                return Ok(None);
            }
            self.previous_turn = std::mem::take(&mut self.turn);
            self.pending = None;
            self.interrupt = None;
            return Ok(Some(match text(turn, "status") {
                "completed" => Event::Done,
                "interrupted" => Event::Interrupted,
                _ => Event::Failed(
                    turn.get("error")
                        .map(|e| text(e, "message"))
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Codex turn failed")
                        .to_owned(),
                ),
            }));
        }
        if self.turn.is_empty() || text(p, "turnId") != self.turn {
            return Ok(None);
        }
        match method {
            "item/agentMessage/delta" => {
                let id = text(p, "itemId");
                let separator = if !self.streamed.is_empty() && self.streamed != id {
                    "\n\n"
                } else {
                    ""
                };
                self.streamed = id.to_owned();
                Ok(Some(Event::Text(format!(
                    "{separator}{}",
                    text(p, "delta")
                ))))
            }
            "item/completed" | "item/started" => {
                let Some(item) = p.get("item") else {
                    return Ok(None);
                };
                match (method, text(item, "type")) {
                    ("item/started", "commandExecution") => {
                        Ok(Some(Event::Activity(text(item, "command").into())))
                    }
                    ("item/completed", "agentMessage") if self.streamed != text(item, "id") => {
                        let sep = if self.streamed.is_empty() { "" } else { "\n\n" };
                        self.streamed = text(item, "id").to_owned();
                        Ok(Some(Event::Text(format!("{sep}{}", text(item, "text")))))
                    }
                    ("item/completed", "commandExecution") => {
                        Ok(Some(Event::Activity(String::new())))
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }
}
