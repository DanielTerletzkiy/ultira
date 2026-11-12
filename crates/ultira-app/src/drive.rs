//! Remote control for sandboxed test runs (`ULTIRA_DRIVE=<socket>`, see scripts/sandbox): one JSON
//! request per connection, answered with one JSON line.
//!
//! `{"cmd":"click","x":..,"y":..,"button":"left|right","count":1|2,"mods":"cmd-shift"}`,
//! `move`, `scroll` (`dy` > 0 scrolls the content down), `key` (`"combo":"cmd-k"`; punctuation
//! as is or by name, `cmd-,` = `cmd-comma`),
//! `type` (`"text"`), `wait` (`"ms"`), `shot` (`"path"`), `size`, `quit`, and `notification`
//! (`"tag"`, `"action"`: a click on a logged notification, on one of its actions or, without
//! one, on its body).
//! Coordinates are window points; shots are saved at one pixel per point. Every frame is drawn on
//! demand, so it works while the window is covered or the display sleeps.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use gpui_kit::*;
use serde_json::{Value, json};

use crate::hub::Hub;

/// After input: lets handlers, re-renders and quick background work (the fake services answer in
/// milliseconds) settle before the next command.
const SETTLE: Duration = Duration::from_millis(200);

struct Call {
    request: Value,
    reply: Sender<Value>,
}

pub(crate) fn start(window: &mut Window, cx: &mut Context<Hub>) {
    let Some(path) = std::env::var_os("ULTIRA_DRIVE") else { return };
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("drive: can't listen on {}: {err}", std::path::Path::new(&path).display());
            return;
        }
    };
    let (tx, rx) = mpsc::channel::<Call>();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || serve(stream, tx));
        }
    });
    cx.spawn_in(window, async move |hub, cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(10)).await;
            while let Ok(call) = rx.try_recv() {
                let answer = run(&call.request, &hub, cx).await.unwrap_or_else(|err| json!({ "ok": false, "error": err }));
                let _ = call.reply.send(answer);
            }
        }
    })
    .detach();
}

fn serve(mut stream: UnixStream, tx: Sender<Call>) {
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let answer = match serde_json::from_str::<Value>(&line) {
        Ok(request) => {
            let (reply, answer) = mpsc::channel();
            if tx.send(Call { request, reply }).is_err() {
                json!({ "ok": false, "error": "the app is shutting down" })
            } else {
                answer.recv_timeout(Duration::from_secs(120)).unwrap_or_else(|_| json!({ "ok": false, "error": "no answer from the app" }))
            }
        }
        Err(err) => json!({ "ok": false, "error": format!("bad request: {err}") }),
    };
    let _ = writeln!(stream, "{answer}");
}

fn number(request: &Value, key: &str) -> Result<f32, String> {
    request[key].as_f64().map(|v| v as f32).ok_or_else(|| format!("missing number \"{key}\""))
}

fn modifiers(text: &str) -> Modifiers {
    let mut m = Modifiers::default();
    for part in text.split(['-', '+']).map(str::trim) {
        match part {
            "cmd" | "command" | "super" => m.platform = true,
            "shift" => m.shift = true,
            "alt" | "opt" | "option" => m.alt = true,
            "ctrl" | "control" => m.control = true,
            _ => {}
        }
    }
    m
}

fn ok() -> Value {
    json!({ "ok": true })
}

/// Draws a fresh frame, so hit testing and shots see the current state.
fn redraw(window: &mut Window, cx: &mut App) {
    window.draw(cx).clear(cx);
}

async fn settle(cx: &mut AsyncWindowContext) -> Result<Value, String> {
    cx.background_executor().timer(SETTLE).await;
    cx.update(redraw).map_err(|e| e.to_string())?;
    Ok(ok())
}

fn input(cx: &mut AsyncWindowContext, events: Vec<PlatformInput>) -> Result<(), String> {
    cx.update(|window, cx| {
        for event in events {
            redraw(window, cx);
            window.dispatch_event(event, cx);
        }
    })
    .map_err(|e| e.to_string())
}

/// Presses and releases `stroke`, as a keyboard does: a focused button clicks on the release.
/// Whether something handled the press.
fn press(stroke: Keystroke, window: &mut Window, cx: &mut App) -> bool {
    redraw(window, cx);
    let handled = window.dispatch_keystroke(stroke.clone(), cx);
    redraw(window, cx);
    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke: stroke }), cx);
    handled
}

/// `cmd-comma` → `cmd-,`: punctuation keys by the names people (and other tools) give them.
fn key_names(combo: &str) -> String {
    let (mods, key) = match combo.rsplit_once('-') {
        Some((mods, key)) if !key.is_empty() => (Some(mods), key),
        _ => (None, combo),
    };
    let key = match key.to_ascii_lowercase().as_str() {
        "comma" => ",",
        "period" | "dot" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" | "apostrophe" => "'",
        "backtick" | "grave" => "`",
        "minus" => "-",
        "equal" | "equals" => "=",
        "bracketleft" | "leftbracket" => "[",
        "bracketright" | "rightbracket" => "]",
        "question" => "?",
        _ => key,
    };
    match mods {
        Some(mods) => format!("{mods}-{key}"),
        None => key.to_string(),
    }
}

/// One keystroke for a typed character.
fn char_stroke(c: char) -> Keystroke {
    match c {
        '\n' => Keystroke { modifiers: Modifiers::default(), key: "enter".into(), key_char: Some("\n".into()) },
        '\t' => Keystroke { modifiers: Modifiers::default(), key: "tab".into(), key_char: Some("\t".into()) },
        ' ' => Keystroke { modifiers: Modifiers::default(), key: "space".into(), key_char: Some(" ".into()) },
        c => Keystroke {
            modifiers: Modifiers { shift: c.is_uppercase(), ..Modifiers::default() },
            key: c.to_lowercase().to_string(),
            key_char: Some(c.to_string()),
        },
    }
}

async fn run(request: &Value, hub: &WeakEntity<Hub>, cx: &mut AsyncWindowContext) -> Result<Value, String> {
    let mods = modifiers(request["mods"].as_str().unwrap_or_default());
    match request["cmd"].as_str().unwrap_or_default() {
        "size" => cx
            .update(|window, _| {
                let size = window.viewport_size();
                json!({ "ok": true, "width": f32::from(size.width), "height": f32::from(size.height), "scale": window.scale_factor() })
            })
            .map_err(|e| e.to_string()),
        "wait" => {
            let ms = request["ms"].as_u64().unwrap_or(500).min(60_000);
            cx.background_executor().timer(Duration::from_millis(ms)).await;
            cx.update(redraw).map_err(|e| e.to_string())?;
            Ok(ok())
        }
        "shot" => {
            let path = request["path"].as_str().ok_or("missing \"path\"")?.to_string();
            cx.update(|window, cx| -> Result<Value, String> {
                redraw(window, cx);
                let image = window.render_to_image().map_err(|e| format!("{e:#}"))?;
                let size = window.viewport_size();
                let (width, height) = (f32::from(size.width).round() as u32, f32::from(size.height).round() as u32);
                let image = if image.width() == width { image } else { image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle) };
                image.save(&path).map_err(|e| e.to_string())?;
                Ok(json!({ "ok": true, "path": path, "width": width, "height": height }))
            })
            .map_err(|e| e.to_string())?
        }
        "move" => {
            let position = point(px(number(request, "x")?), px(number(request, "y")?));
            input(cx, vec![PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: mods })])?;
            settle(cx).await
        }
        "click" => {
            let position = point(px(number(request, "x")?), px(number(request, "y")?));
            let button = if request["button"].as_str() == Some("right") { MouseButton::Right } else { MouseButton::Left };
            let clicks = request["count"].as_u64().unwrap_or(1).clamp(1, 3) as usize;
            let mut events = vec![PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: mods })];
            for click_count in 1..=clicks {
                events.push(PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers: mods, click_count, first_mouse: false }));
                events.push(PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers: mods, click_count }));
            }
            input(cx, events)?;
            settle(cx).await
        }
        "scroll" => {
            let position = point(px(number(request, "x")?), px(number(request, "y")?));
            let (dx, dy) = (request["dx"].as_f64().unwrap_or(0.) as f32, request["dy"].as_f64().unwrap_or(0.) as f32);
            let mut events = vec![PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: mods })];
            // Several small steps, like a wheel: some lists only react to whole-event deltas.
            let steps = ((dx.abs().max(dy.abs()) / 60.).ceil() as usize).clamp(1, 40);
            for _ in 0..steps {
                events.push(PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(-dx / steps as f32), px(-dy / steps as f32))),
                    modifiers: mods,
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }));
            }
            input(cx, events)?;
            settle(cx).await
        }
        "key" => {
            let combo = request["combo"].as_str().ok_or("missing \"combo\"")?.to_string();
            let handled = cx
                .update(|window, cx| -> Result<bool, String> {
                    let os = cx.platform_info().os;
                    let stroke = Keystroke::parse_with_os(&key_names(&combo), os).map_err(|e| format!("{e}"))?;
                    Ok(press(stroke, window, cx))
                })
                .map_err(|e| e.to_string())??;
            settle(cx).await?;
            Ok(json!({ "ok": true, "handled": handled }))
        }
        "type" => {
            let text = request["text"].as_str().ok_or("missing \"text\"")?.to_string();
            cx.update(|window, cx| {
                for c in text.chars() {
                    press(char_stroke(c), window, cx);
                }
            })
            .map_err(|e| e.to_string())?;
            settle(cx).await
        }
        "notification" => {
            let tag = request["tag"].as_str().ok_or("missing \"tag\"")?.to_string();
            let response = SystemNotificationResponse { tag: tag.into(), action_id: request["action"].as_str().map(|a| a.to_string().into()) };
            hub.update(cx, |hub, cx| hub.on_notification(response, cx)).map_err(|e| e.to_string())?;
            settle(cx).await
        }
        "quit" => {
            cx.update(|_, cx| cx.quit()).map_err(|e| e.to_string())?;
            Ok(ok())
        }
        other => Err(format!("unknown command {other:?} (click, move, scroll, key, type, wait, shot, size, quit, notification)")),
    }
}

#[cfg(test)]
mod tests {
    use super::key_names;

    #[test]
    fn punctuation_by_name_or_as_is() {
        assert_eq!(key_names("cmd-comma"), "cmd-,");
        assert_eq!(key_names("cmd-,"), "cmd-,");
        assert_eq!(key_names("cmd-shift-BracketLeft"), "cmd-shift-[");
        assert_eq!(key_names("cmd-minus"), "cmd--");
        assert_eq!(key_names("cmd--"), "cmd--");
        assert_eq!(key_names("question"), "?");
        assert_eq!(key_names("shift-tab"), "shift-tab");
        assert_eq!(key_names("enter"), "enter");
    }
}
