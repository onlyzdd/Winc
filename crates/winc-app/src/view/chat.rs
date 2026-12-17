//! Chat uses the same CPUI fonts, fields, IME and palette as the editor.

use super::*;
use crate::app::Focus;
use crate::app::chat::{Hit, Message, Status};

pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let card = app.chat.card;
    app.chat.hits.clear();
    if app.chat.open && card.w > 0.0 && card.h > 0.0 {
        frame.within(card, |frame| {
            frame.rounded(card, 0.0, app.palette.sidebar_bg);
            let title = Rect::new(card.x + 16.0, card.y, card.w - 32.0, TOP_BAR);
            ui_text(frame, app, title.x, title, "Codex", app.palette.text, title);
            let path = app.chat.root.as_ref().map_or_else(
                || t!("chat-no-folder").to_owned(),
                |root| {
                    winc_backend::display(root).map_or_else(
                        || format!("{} · {}", t!("chat-local"), root.display()),
                        |s| format!("SSH · {s}"),
                    )
                },
            );
            let host = Rect::new(title.x, title.bottom(), title.w, 22.0);
            ui_text_small(
                frame,
                app,
                host.x,
                host,
                &path,
                app.palette.text_muted,
                host,
            );
            let body = Rect::new(
                card.x + 12.0,
                host.bottom() + 8.0,
                card.w - 24.0,
                (card.bottom() - host.bottom() - 20.0).max(0.0),
            );
            if app.chat.editing {
                settings(app, frame, body);
            } else {
                conversation(app, frame, body);
            }
        });
        round_island(app, frame, card);
    }
    let toggle = app.chat.toggle;
    if toggle.w <= 0.0 {
        return;
    }
    let p = &*app.palette;
    let hover = app.pointer.hover == Hover::Chat(Hit::Toggle);
    draw_toggle(frame, p, toggle, toggle, hover, app.chat.open);
    let color = if app.chat.open || app.chat.busy() {
        p.accent
    } else {
        p.text
    };
    icons::sparkle(frame, (toggle.x + 14.0, center(toggle).1), color, toggle);
    ui_text(frame, app, toggle.x + 25.0, toggle, "Chat", color, toggle);
}

fn button(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    hit: Hit,
    label: &str,
    enabled: bool,
    primary: bool,
) {
    if enabled {
        app.chat.hits.push((rect, hit));
    }
    let role = match (primary, hit) {
        (true, Hit::Stop) => ButtonRole::PrimaryDestructive,
        (true, _) => ButtonRole::Primary,
        _ => ButtonRole::Normal,
    };
    draw_action_button(
        app,
        frame,
        rect,
        label,
        role,
        enabled,
        app.pointer.hover == Hover::Chat(hit),
    );
}

fn settings(app: &mut App, frame: &mut Frame<'_>, body: Rect) {
    let mut y = body.y;
    for (hit, label, hint) in [
        (Hit::Program, t!("chat-program"), "codex"),
        (Hit::Model, t!("chat-model"), t!("chat-default")),
    ] {
        let row = Rect::new(body.x, y, body.w, 24.0);
        ui_text_small(frame, app, row.x, row, label, app.palette.text_muted, row);
        let rect = Rect::new(body.x, row.bottom(), body.w, 32.0);
        let focused = app.focus == Focus::Chat && app.chat.model_focus == (hit == Hit::Model);
        field_box(app, frame, rect, app.palette.sidebar_bg, focused, false);
        let mut field = if hit == Hit::Model {
            std::mem::take(&mut app.chat.model)
        } else {
            std::mem::take(&mut app.chat.program)
        };
        let caret = draw_form_field(app, frame, rect.inset(8.0, 0.0), &mut field, hint, focused);
        if focused {
            app.ime.cursor = caret;
        }
        if hit == Hit::Model {
            app.chat.model = field;
        } else {
            app.chat.program = field;
        }
        app.chat.hits.push((rect, hit));
        y = rect.bottom() + 10.0;
    }
    let access = Rect::new(body.x, y, body.w, 30.0);
    let label = if app.chat.access() {
        t!("chat-write")
    } else {
        t!("chat-read")
    };
    button(app, frame, access, Hit::Access, label, true, false);
    let save = Rect::new(body.right() - 84.0, access.bottom() + 16.0, 84.0, 30.0);
    let cancel = Rect::new(save.x - 92.0, save.y, 84.0, save.h);
    button(
        app,
        frame,
        cancel,
        Hit::Cancel,
        t!("chat-cancel"),
        true,
        false,
    );
    button(
        app,
        frame,
        save,
        Hit::Save,
        t!("chat-save"),
        app.chat.root.is_some(),
        true,
    );
    let (note, color) = if app.chat.error.is_empty() {
        (t!("chat-help"), app.palette.text_muted)
    } else {
        (app.chat.error.as_str(), app.palette.error)
    };
    paragraph(app, frame, body, save.bottom() + 12.0, note, color);
}

fn paragraph(app: &App, frame: &mut Frame<'_>, area: Rect, top: f32, text: &str, color: Color) {
    let font = Font::ui(app.fonts.ui);
    for (i, line) in crate::layout::wrap_text(text, area.w, |s| frame.measure(font, s))
        .iter()
        .enumerate()
    {
        let row = Rect::new(area.x, top + i as f32 * 21.0, area.w, 21.0);
        ui_text(frame, app, row.x, row, line, color, area);
    }
}

fn conversation(app: &mut App, frame: &mut Frame<'_>, body: Rect) {
    let busy = app.chat.busy();
    let new = Rect::new(body.x, body.y, 104.0, BUTTON);
    let setup = Rect::new(body.right() - 88.0, body.y, 88.0, BUTTON);
    button(app, frame, new, Hit::New, t!("chat-new"), !busy, false);
    button(
        app,
        frame,
        setup,
        Hit::Settings,
        t!("chat-settings"),
        !busy,
        false,
    );
    let focused = app.focus == Focus::Chat;
    let mut field = std::mem::take(&mut app.chat.prompt);
    let wrap = wrap_area_field(app, frame, body.w - 20.0, &mut field, focused);
    let height = wrap.lines().clamp(2, 5) as f32 * AREA_LINE + 52.0;
    let compose = Rect::new(body.x, body.bottom() - height, body.w, height);
    field_box(app, frame, compose, app.palette.sidebar_bg, focused, false);
    let area = Rect::new(
        compose.x + 10.0,
        compose.y + 10.0,
        compose.w - 20.0,
        height - 52.0,
    );
    let caret = draw_area_field(
        app,
        frame,
        area,
        &mut field,
        wrap,
        t!("chat-prompt"),
        focused,
    );
    if focused {
        app.ime.cursor = caret;
    }
    app.chat.prompt = field;
    app.chat.hits.push((area, Hit::Prompt));
    let action = Rect::new(
        compose.right() - 88.0,
        compose.bottom() - 36.0,
        80.0,
        BUTTON,
    );
    let enabled = app.chat.root.is_some() && !app.chat.prompt.text().trim().is_empty();
    match app.chat.status {
        Status::Running => button(app, frame, action, Hit::Stop, t!("chat-stop"), true, true),
        Status::Stopping => button(
            app,
            frame,
            action,
            Hit::Stop,
            t!("chat-stopping"),
            false,
            false,
        ),
        _ => button(
            app,
            frame,
            action,
            Hit::Send,
            t!("chat-send"),
            enabled,
            true,
        ),
    }
    let mode = Rect::new(area.x, action.y, action.x - area.x - 8.0, action.h);
    let access = if app.chat.access() {
        t!("chat-write")
    } else {
        t!("chat-read")
    };
    ui_text_small(
        frame,
        app,
        mode.x,
        mode,
        access,
        app.palette.text_muted,
        mode,
    );
    let status = Rect::new(body.x + 3.0, compose.y - 30.0, body.w - 6.0, 26.0);
    let note = match app.chat.status {
        Status::Interrupted => t!("chat-stopped"),
        Status::Idle => t!("chat-shortcuts"),
        _ if app.chat.activity.is_empty() => t!("chat-working"),
        _ => &app.chat.activity,
    };
    ui_text_small(
        frame,
        app,
        status.x,
        status,
        note,
        if busy {
            app.palette.accent
        } else {
            app.palette.text_dim
        },
        status,
    );
    let list = Rect::new(
        body.x,
        new.bottom() + 8.0,
        body.w,
        (status.y - new.bottom() - 8.0).max(0.0),
    );
    if list.h > 0.0 {
        if app.chat.messages.is_empty() {
            paragraph(
                app,
                frame,
                list.inset(8.0, 0.0),
                list.y + 16.0,
                t!("chat-welcome"),
                app.palette.text_muted,
            );
        } else {
            transcript(app, frame, list);
        }
    }
}

// Keep byte ranges instead of copying the transcript on each blink or scroll.
fn measure(message: &mut Message, width: f32, size: f32, mut advance: impl FnMut(&str) -> f32) {
    let (old_width, old_size, old_len) = message.measured;
    let mut from = 0;
    if (old_width, old_size) == (width, size) && !message.lines.is_empty() {
        if old_len == message.body.len() {
            return;
        }
        // Deltas are append-only. A line break ends a paragraph permanently,
        // so streaming a code block need only reflow its unfinished last line.
        if let Some(prefix) = message.body.get(..old_len) {
            from = prefix.rfind('\n').map_or(0, |n| n + 1);
        }
    }
    message.measured = (width, size, message.body.len());
    let kept = message.lines.partition_point(|range| range.start < from);
    message.lines.truncate(kept);
    for paragraph in message.body[from..].split('\n') {
        let offset = paragraph.as_ptr() as usize - message.body.as_ptr() as usize;
        if paragraph.is_empty() {
            message.lines.push(offset..offset);
            continue;
        }
        for line in crate::layout::wrap_text(paragraph, width, &mut advance) {
            let start = line.as_ptr() as usize - message.body.as_ptr() as usize;
            message.lines.push(start..start + line.len());
        }
    }
}

fn transcript(app: &mut App, frame: &mut Frame<'_>, list: Rect) {
    let line_h = (app.fonts.ui + 7.0).ceil();
    let width = list.w - 24.0;
    let height = |m: &Message| 44.0 + line_h * m.lines.len() as f32;
    let mut total = 0.0;
    for message in &mut app.chat.messages {
        measure(message, width, app.fonts.ui, |s| {
            frame.measure(Font::ui(app.fonts.ui), s)
        });
        total += height(message);
    }
    app.chat.max_scroll = (total - list.h).max(0.0);
    app.chat.scroll = if app.chat.follow {
        app.chat.max_scroll
    } else {
        app.chat.scroll.min(app.chat.max_scroll)
    };
    let mut y = list.y - app.chat.scroll;
    let p = &*app.palette;
    for (i, message) in app.chat.messages.iter().enumerate() {
        let block = Rect::new(list.x, y, list.w - 5.0, height(message) - 6.0);
        y += height(message);
        if block.bottom() < list.y {
            continue;
        }
        if block.y >= list.bottom() {
            break;
        }
        if message.mine {
            frame.rect_clipped(block, RADIUS_ROW, p.hover, list);
        }
        let title = Rect::new(block.x + 9.0, block.y + 2.0, width, 26.0);
        let who = if message.mine {
            t!("chat-you")
        } else {
            "Codex"
        };
        ui_text_small(
            frame,
            app,
            title.x,
            title,
            who,
            if message.mine { p.text_muted } else { p.accent },
            list,
        );
        let copy = Rect::new(block.right() - 28.0, title.y, 24.0, 24.0);
        if copy.bottom() > list.y && copy.y < list.bottom() {
            let hit = Hit::Copy(i);
            draw_button(
                frame,
                p,
                copy,
                list,
                app.pointer.hover == Hover::Chat(hit),
                false,
            );
            icons::copy(frame, center(copy), p.text_dim, list);
            app.chat.hits.push((copy.intersect(list), hit));
        }
        let start = ((list.y - title.bottom()) / line_h).floor().max(0.0) as usize;
        for (n, range) in message.lines.iter().enumerate().skip(start) {
            let row = Rect::new(title.x, title.bottom() + n as f32 * line_h, width, line_h);
            if row.y >= list.bottom() {
                break;
            }
            ui_text(
                frame,
                app,
                row.x,
                row,
                &message.body[range.clone()],
                if message.error { p.error } else { p.text },
                list,
            );
        }
    }
    if total > list.h {
        let h = (list.h * list.h / total).max(16.0).min(list.h);
        let y = list.y + app.chat.scroll / app.chat.max_scroll * (list.h - h);
        frame.rounded(
            Rect::new(list.right() - 3.0, y, 3.0, h),
            1.5,
            p.text_dim.alpha(0.45),
        );
    }
}

#[test]
fn streamed_chat_wraps_like_the_final_message() {
    let mut message = Message::default();
    let advance = |text: &str| text.chars().count() as f32;
    for (delta, width) in [
        ("第一行\n", 12.0),
        ("a long English word", 12.0),
        ("…\n\n", 12.0),
        ("👩‍💻 完成", 12.0),
        ("", 6.0),
        ("\n", 6.0),
    ] {
        let mut rebuilt = Message::default();
        message.body.push_str(delta);
        rebuilt.body.clone_from(&message.body);
        measure(&mut message, width, 14.0, advance);
        measure(&mut rebuilt, width, 14.0, advance);
        assert_eq!(message.lines, rebuilt.lines);
        for range in &message.lines {
            assert!(message.body.get(range.clone()).is_some());
        }
        measure(&mut message, width, 14.0, |_| panic!("unchanged text"));
    }
}
