//! Offscreen pointer, layout and text input checks. No model calls.

use super::*;
use crate::app::chat::Hit;

fn press(app: &mut App, hit: Hit) {
    paint(app);
    let rect = if hit == Hit::Toggle {
        app.chat.toggle
    } else {
        app.chat
            .hits
            .iter()
            .find(|(_, h)| *h == hit)
            .expect("visible chat control")
            .0
    };
    let point = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    assert_eq!(app.chat.target(point.0, point.1), Some(hit));
    click(app, point);
    paint(app);
}

#[test]
fn chat_is_a_separate_workspace_panel() {
    let root = sample_folder("chat-panel");
    let mut app = app_with(&root, false);
    paint(&mut app);
    let editor = app.layout.editor;
    assert!(app.layout.tabs.right() <= app.chat.toggle.x);
    press(&mut app, Hit::Toggle);
    assert!(app.chat.open);
    assert_eq!(app.focus, Focus::Chat);
    assert!(app.layout.editor.right() < app.chat.card.x);
    assert_eq!(app.chat.root.as_deref(), app.editor.root());
    press(&mut app, Hit::Prompt);
    app.edit_field(|field| field.insert("代码\nreview"));
    press(&mut app, Hit::Settings);
    assert!(app.chat.editing);
    press(&mut app, Hit::Model);
    app.edit_field(|field| field.insert("test-model"));
    assert!(app.chat.model.text().contains("test-model"));
    let write = app.chat.write;
    press(&mut app, Hit::Access);
    assert_ne!(app.chat.write, write);
    press(&mut app, Hit::Cancel);
    press(&mut app, Hit::Toggle);
    assert!(!app.chat.open);
    assert_eq!(app.layout.editor.w, editor.w);
    assert_ne!(app.focus, Focus::Chat);
    press(&mut app, Hit::Toggle);
    assert_eq!(app.chat.prompt.text(), "代码\nreview");
    press(&mut app, Hit::New);
    assert!(app.chat.prompt.text().is_empty());
    assert!(app.chat.messages.is_empty());
}

#[cfg(unix)]
#[test]
fn chat_targets_the_connected_host() {
    let _guard = remote::remote_test();
    let target = remote::loopback("chat-panel-host");
    let dir = sample_folder("chat-remote").canonicalize().unwrap();
    let root = winc_backend::virtual_path(&target, dir.as_os_str().as_encoded_bytes());
    let mut app = blank_app(true);
    app.config.remote_enabled = Some(true);
    app.open_folder(&root);
    press(&mut app, Hit::Toggle);
    assert_eq!(app.chat.root.as_deref(), Some(root.as_path()));
    assert!(app.chat.open);
    winc_backend::remote::disconnect(&target);
}
