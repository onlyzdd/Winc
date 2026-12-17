//! Native Codex chat. The workspace path (including the SSH target) is the
//! conversation boundary. No process, file lookup or login at editor startup.

mod protocol;
mod worker;

use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;

use cpui_render::Rect;
use sha2::{Digest, Sha256};
use winc_config::Json;
use winc_i18n::t;
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use super::{App, Focus, UserEvent};
use crate::field::TextField;
use crate::theme::{BUTTON, ISLAND_GAP, TAB_GAP};
use protocol::{Event, Settings};
use worker::{Control, Worker};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    Toggle,
    Settings,
    New,
    Prompt,
    Program,
    Model,
    Access,
    Save,
    Cancel,
    Send,
    Stop,
    Copy(usize),
    Panel,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) enum Status {
    #[default]
    Idle,
    Running,
    Stopping,
    Interrupted,
}

#[derive(Default)]
pub(crate) struct Message {
    pub mine: bool,
    pub body: String,
    pub error: bool,
    pub lines: Vec<std::ops::Range<usize>>,
    pub measured: (f32, f32, usize),
}

impl Message {
    fn new(mine: bool, body: String, error: bool) -> Self {
        Self {
            mine,
            body,
            error,
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub(crate) struct Chat {
    pub open: bool,
    pub card: Rect,
    pub toggle: Rect,
    pub hits: Vec<(Rect, Hit)>,
    pub root: Option<PathBuf>,
    pub messages: Vec<Message>,
    pub prompt: TextField,
    pub program: TextField,
    pub model: TextField,
    pub editing: bool,
    pub model_focus: bool,
    pub write: bool,
    pub error: String,
    pub activity: String,
    pub status: Status,
    pub scroll: f32,
    pub max_scroll: f32,
    pub follow: bool,
    settings: Settings,
    worker: Option<Worker>,
    thread: String,
}

fn settings_path(root: &Path) -> Option<PathBuf> {
    let name = winc_backend::locate(root).map_or_else(
        || "local".to_owned(),
        |location| {
            format!(
                "ssh-{:x}",
                Sha256::digest(location.target.as_str().as_bytes())
            )
        },
    );
    Some(
        winc_config::config_path()?
            .with_file_name("chat")
            .join(format!("{name}.json")),
    )
}

fn windows_host(root: &Path) -> bool {
    winc_backend::locate(root).map_or(cfg!(windows), |at| {
        winc_backend::remote::host(&at.target).is_some_and(winc_backend::remote::Host::is_windows)
    })
}

// Resolve only bare program names and paths absolute on the host running Codex.
// In particular, a Windows drive path is a relative path on a Unix host.
fn valid_program(program: &str, windows: bool) -> bool {
    if program.is_empty() || program.starts_with('-') || program.chars().any(char::is_control) {
        return false;
    }
    if program.contains(['/', '\\', ':']) {
        return if windows {
            winc_backend::host_path::from_windows_text(program).is_some()
        } else {
            program.starts_with('/')
        };
    }
    program != "." && program != ".." && !program.contains(char::is_whitespace)
}

fn load_settings(root: &Path) -> Option<Settings> {
    let value = Json::parse(&winc_backend::fs::read_to_string(settings_path(root)?).ok()?)?;
    Some(Settings {
        program: value
            .get("program")?
            .as_str()
            .filter(|p| valid_program(p, windows_host(root)))?
            .to_owned(),
        model: value.get("model")?.as_str()?.to_owned(),
        write: value.get("workspaceWrite").and_then(Json::as_bool) == Some(true),
    })
}

impl Chat {
    pub fn busy(&self) -> bool {
        matches!(self.status, Status::Running | Status::Stopping)
    }

    pub fn access(&self) -> bool {
        if self.editing {
            self.write
        } else {
            self.settings.write
        }
    }

    pub fn target(&self, x: f32, y: f32) -> Option<Hit> {
        if self.toggle.w > 0.0 && self.toggle.contains(x, y) {
            return Some(Hit::Toggle);
        }
        if !self.open || !self.card.contains(x, y) {
            return None;
        }
        Some(
            self.hits
                .iter()
                .find(|(r, _)| r.contains(x, y))
                .map_or(Hit::Panel, |(_, h)| *h),
        )
    }

    fn reset(&mut self) {
        self.worker = None;
        self.thread.clear();
        self.messages.clear();
        self.prompt = TextField::multiline();
        self.program = TextField::default();
        self.model = TextField::default();
        self.model_focus = false;
        self.write = false;
        self.activity.clear();
        self.status = Status::Idle;
        self.follow = true;
        self.scroll = 0.0;
        self.max_scroll = 0.0;
        self.error.clear();
        self.hits.clear();
        self.editing = false;
    }

    fn save(&mut self) -> Result<(), String> {
        let root = self.root.as_deref().ok_or(t!("chat-no-folder"))?;
        let path = settings_path(root).ok_or(t!("chat-no-folder"))?;
        let program = self.program.text().trim();
        if !valid_program(program, windows_host(root)) {
            return Err(t!("chat-invalid").to_owned());
        }
        let settings = Settings {
            program: program.to_owned(),
            model: self.model.text().trim().to_owned(),
            write: self.write,
        };
        let value = Json::object([
            ("program", Json::String(settings.program.clone())),
            ("model", Json::String(settings.model.clone())),
            ("workspaceWrite", Json::Bool(settings.write)),
        ]);
        winc_config::files::write_atomic(&path, &value.write(0)).map_err(|e| e.to_string())?;
        if self.settings != settings {
            self.worker = None;
            self.settings = settings;
        }
        self.editing = false;
        self.error.clear();
        Ok(())
    }

    fn accept(&mut self, event: Event) {
        match event {
            Event::Thread(id) => self.thread = id,
            Event::Activity(command) => self.activity = command,
            Event::Text(delta) => {
                if let Some(last) = self.messages.last_mut()
                    && !last.mine
                    && !last.error
                {
                    last.body.push_str(&delta);
                } else {
                    self.messages.push(Message::new(false, delta, false));
                }
            }
            Event::Done => self.status = Status::Idle,
            Event::Interrupted => self.status = Status::Interrupted,
            Event::Failed(error) => {
                self.messages.push(Message::new(false, error, true));
                self.status = Status::Idle;
            }
        }
        if !self.busy() {
            self.activity.clear();
        }
    }

    fn drain(&mut self) {
        while let Some(worker) = &self.worker {
            match worker.events.try_recv() {
                Ok(event) => self.accept(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    if self.busy() {
                        self.accept(Event::Failed(t!("chat-disconnected").into()));
                    }
                }
            }
        }
    }
}

impl App {
    fn chat_root(&self) -> Option<&Path> {
        let file = self.editor.active().and_then(|d| d.path.as_deref());
        if let Some(workspace) = &self.editor.workspace {
            if let Some(folder) = file.and_then(|p| workspace.folder_of(p)) {
                return Some(folder);
            }
            if let Some(path) = file
                && (winc_backend::is_remote(path) || winc_backend::is_remote(&workspace.root))
                && winc_backend::locate(path).map(|at| at.target)
                    != winc_backend::locate(&workspace.root).map(|at| at.target)
            {
                return path.parent();
            }
            return Some(&workspace.root);
        }
        file.and_then(Path::parent).filter(|p| p.is_absolute())
    }

    fn sync_chat_root(&mut self) {
        if self.chat.root.as_deref() != self.chat_root() {
            self.chat.reset();
            self.chat.root = self.chat_root().map(Path::to_owned);
            self.chat.settings = self
                .chat
                .root
                .as_deref()
                .and_then(load_settings)
                .unwrap_or_default();
        }
    }

    /// Reserve the right column before terminal docks and editor panes split the remaining area.
    pub(super) fn place_chat(&mut self) {
        if self.chat.open {
            self.sync_chat_root();
        } else if self.chat.root.is_some() && self.chat.root.as_deref() != self.chat_root() {
            self.chat = Chat::default();
        }
        let chat = &mut self.chat;
        chat.card = Rect::default();
        if !chat.open || self.window.settings_only {
            return;
        }
        let l = &mut self.layout;
        let w = (l.window.w * 0.32)
            .round()
            .clamp(326.0, 560.0)
            .min(l.editor.w);
        chat.card = Rect::new(
            l.editor.right() - w,
            l.top_bar.y,
            w,
            l.editor.bottom() - l.top_bar.y,
        );
        // In narrow windows the card floats so wrapping still has a usable editor width.
        if l.editor.w - w - ISLAND_GAP >= 280.0 {
            for rect in [&mut l.top_bar, &mut l.tabs, &mut l.editor, &mut l.text] {
                rect.w = (rect.w - w - ISLAND_GAP).max(0.0);
            }
            l.search.x -= w + ISLAND_GAP;
        }
    }

    pub(super) fn place_chat_toggle(&mut self) {
        if self.window.settings_only {
            self.chat.toggle = Rect::default();
            return;
        }
        let l = &mut self.layout;
        let end = if l.controls.w > 0.0 {
            l.controls.x - TAB_GAP
        } else {
            l.window.right() - crate::theme::ISLAND_MARGIN - 8.0
        };
        self.chat.toggle = Rect::new(
            end - 62.0,
            l.top_bar.y + (crate::theme::TOP_BAR - BUTTON) / 2.0,
            62.0,
            BUTTON,
        );
        l.tabs.w = l
            .tabs
            .w
            .min((self.chat.toggle.x - TAB_GAP - l.tabs.x).max(0.0));
    }

    pub(super) fn chat_ready(&mut self) {
        self.chat.drain();
        if self.chat.open {
            self.request_redraw();
        }
    }

    fn send_chat(&mut self) {
        self.sync_chat_root();
        self.chat.drain();
        let chat = &mut self.chat;
        let Some(root) = chat.root.clone() else {
            return;
        };
        let message = chat.prompt.text().trim().to_owned();
        if message.is_empty() || chat.busy() || chat.editing {
            return;
        }
        if chat.worker.is_none() {
            let proxy = self.link.proxy.clone();
            let shell = self.format.formatter.shell().clone();
            chat.worker = Some(Worker::launch(
                root,
                shell,
                chat.settings.clone(),
                chat.thread.clone(),
                move || {
                    if let Some(proxy) = &proxy {
                        let _ = proxy.send_event(UserEvent::ChatReady);
                    }
                },
            ));
        }
        if let Some(worker) = &chat.worker
            && worker.commands.send(Control::Send(message.clone())).is_ok()
        {
            chat.messages.push(Message::new(true, message, false));
            chat.prompt = TextField::multiline();
            chat.status = Status::Running;
            chat.follow = true;
        } else {
            chat.worker = None;
            chat.accept(Event::Failed(t!("chat-disconnected").into()));
        }
    }

    pub(super) fn chat_click(&mut self, hit: Hit) {
        let (x, y) = self.pointer.mouse;
        match hit {
            Hit::Toggle => {
                self.chat.open = !self.chat.open;
                if self.chat.open {
                    self.sync_chat_root();
                    self.set_focus(Focus::Chat);
                } else if self.focus == Focus::Chat {
                    self.set_focus(Focus::Editor);
                }
                self.relayout();
            }
            Hit::Prompt | Hit::Program | Hit::Model => {
                self.chat.model_focus = hit == Hit::Model;
                self.set_focus(Focus::Chat);
                self.click_field(x, y);
            }
            Hit::Settings if !self.chat.busy() => {
                let chat = &mut self.chat;
                chat.program.set_text(&chat.settings.program);
                chat.model.set_text(&chat.settings.model);
                chat.write = chat.settings.write;
                chat.model_focus = false;
                chat.editing = true;
                chat.error.clear();
                self.set_focus(Focus::Chat);
            }
            Hit::Access => self.chat.write = !self.chat.write,
            Hit::Save => {
                if let Err(e) = self.chat.save() {
                    self.chat.error = e;
                }
                self.set_focus(Focus::Chat);
            }
            Hit::Cancel => {
                self.chat.editing = false;
                self.chat.error.clear();
                self.set_focus(Focus::Chat);
            }
            Hit::New if !self.chat.busy() => {
                self.chat.reset();
                self.set_focus(Focus::Chat);
            }
            Hit::Copy(index) => {
                if let Some(message) = self.chat.messages.get(index) {
                    self.set_clipboard(message.body.clone(), false);
                }
            }
            Hit::Send => {
                self.send_chat();
                self.set_focus(Focus::Chat);
            }
            Hit::Stop if self.chat.status == Status::Running => {
                if let Some(worker) = &self.chat.worker {
                    let _ = worker.commands.send(Control::Interrupt);
                    self.chat.status = Status::Stopping;
                }
            }
            _ => {}
        }
        self.request_redraw();
    }

    pub(super) fn on_key_chat(&mut self, event: &KeyEvent, base: &str, cmd: bool) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) if self.chat.editing => self.chat_click(Hit::Cancel),
            Key::Named(NamedKey::Escape) if self.chat.busy() => self.chat_click(Hit::Stop),
            Key::Named(NamedKey::Escape) => self.chat_click(Hit::Toggle),
            Key::Named(NamedKey::Tab) if self.chat.editing => {
                self.chat.model_focus = !self.chat.model_focus;
                self.request_redraw();
            }
            Key::Named(NamedKey::Enter) if self.chat.editing => self.chat_click(Hit::Save),
            Key::Named(NamedKey::Enter) if self.pointer.modifiers.shift_key() => {
                self.edit_field(|field| field.insert("\n"))
            }
            Key::Named(NamedKey::Enter) if !event.repeat => self.chat_click(Hit::Send),
            Key::Named(NamedKey::Enter) => {}
            _ => self.on_key_field(event, base, cmd),
        }
    }
}

#[cfg(test)]
mod tests;
