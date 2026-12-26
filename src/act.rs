//! Real mouse and keyboard input, aimed at elements rather than coordinates.

use crate::{
    browser::{Browser, Evaluated},
    snapshot::{NodeKey, cut},
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Duration;

/// An element that is known to still be in the page.
pub struct Element<'a> {
    browser: &'a Browser,
    tab: i64,
    session: Option<&'a str>,
    object: String,
}

pub struct Gone;

impl<'a> Element<'a> {
    pub async fn find(browser: &'a Browser, tab: i64, key: &'a NodeKey) -> Result<Element<'a>, Gone> {
        let session = key.session.as_deref();
        let params = json!({ "backendNodeId": key.backend, "objectGroup": "carte" });
        let found: Value = browser.cdp(tab, session, "DOM.resolveNode", params).await.map_err(|_| Gone)?;
        let object = found["object"]["objectId"].as_str().ok_or(Gone)?.to_owned();
        let element = Element { browser, tab, session, object };
        // A node that was removed can still be resolved while the page holds on to it.
        match element.call("function () { return this.isConnected }", &[]).await {
            Ok(true) => Ok(element),
            _ => Err(Gone),
        }
    }

    async fn call<T: DeserializeOwned>(&self, function: &str, args: &[Value]) -> Result<T> {
        let args: Vec<_> = args.iter().map(|a| json!({ "value": a })).collect();
        let params = json!({
            "objectId": self.object,
            "functionDeclaration": without_comments(function),
            "arguments": args,
            "returnByValue": true,
        });
        let reply: Evaluated<T> = self.browser.cdp(self.tab, self.session, "Runtime.callFunctionOn", params).await?;
        reply.into_value()
    }

    pub async fn disabled(&self) -> Result<bool> {
        let script = "function () { return this.matches(':disabled') || this.ariaDisabled === 'true' }";
        self.call(script, &[]).await
    }

    /// Scrolls the element into view and returns a point in the window where a
    /// click lands on it.
    pub async fn aim(&self) -> Result<(f64, f64)> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Aim {
            x: Option<f64>,
            y: Option<f64>,
            covering: Option<String>,
            any_area: Option<bool>,
        }
        let object = json!({ "objectId": self.object });
        let mut last = None;
        // An animation may still be carrying it into place, so look more than once.
        for wait in [0, 120, 300, 600] {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let _ = self.browser.run(self.tab, self.session, "DOM.scrollIntoViewIfNeeded", object.clone()).await;
            let aim: Aim = self.call(include_str!("js/aim.js"), &[]).await?;
            if let (Some(x), Some(y)) = (aim.x, aim.y) {
                let (dx, dy) = self.frame_offset().await?;
                return Ok((x + dx, y + dy));
            }
            last = Some(aim);
        }
        match last {
            Some(Aim { covering: Some(what), .. }) => {
                bail!("it is covered by {what}. Deal with that first, for example by closing it.")
            }
            Some(Aim { any_area: Some(true), .. }) => bail!("it is outside the window and can't be scrolled to."),
            _ => bail!("it has no visible area right now. It may be inside something closed."),
        }
    }

    /// The element's place in the document: left, top, width and height.
    pub async fn area(&self) -> Result<[f64; 4]> {
        let object = json!({ "objectId": self.object });
        let _ = self.browser.run(self.tab, self.session, "DOM.scrollIntoViewIfNeeded", object).await;
        let [x, y, w, h]: [f64; 4] = self
            .call("function () { const r = this.getBoundingClientRect(); return [r.x, r.y, r.width, r.height] }", &[])
            .await?;
        let (dx, dy) = self.frame_offset().await?;
        let [sx, sy]: [f64; 2] = self.browser.eval(self.tab, "[scrollX, scrollY]").await?;
        Ok([x + dx + sx, y + dy + sy, w, h])
    }

    /// Where the element's own frame sits in the window.
    async fn frame_offset(&self) -> Result<(f64, f64)> {
        // Frames in the same process: compare where the frame's document sits by
        // its own reckoning with where the session says it sits.
        let own: Vec<f64> = self
            .call(
                "function () { if (window === top) return []; \
                 const r = document.documentElement.getBoundingClientRect(); return [r.left, r.top] }",
                &[],
            )
            .await?;
        let (mut x, mut y) = (0.0, 0.0);
        if let [left, top] = own[..] {
            let params = json!({
                "objectId": self.object,
                "functionDeclaration": "function () { return this.ownerDocument.documentElement }",
            });
            let root: Value = self.browser.cdp(self.tab, self.session, "Runtime.callFunctionOn", params).await?;
            let root = json!({ "objectId": root["result"]["objectId"] });
            let corner = self.corner(self.session, root, "border").await?;
            (x, y) = (corner.0 - left, corner.1 - top);
        }
        // Frames in another process: add the position of each frame on the way up.
        let frames = self.browser.frames(self.tab);
        let mut session = self.session.map(str::to_owned);
        while let Some(frame) = session.as_ref().and_then(|s| frames.iter().find(|f| f.session == *s)) {
            let parent = frame.parent.as_deref();
            let owner: Value =
                self.browser.cdp(self.tab, parent, "DOM.getFrameOwner", json!({ "frameId": frame.frame_id })).await?;
            let corner = self.corner(parent, json!({ "backendNodeId": owner["backendNodeId"] }), "content").await?;
            (x, y) = (x + corner.0, y + corner.1);
            session = frame.parent.clone();
        }
        Ok((x, y))
    }

    async fn corner(&self, session: Option<&str>, node: Value, which: &str) -> Result<(f64, f64)> {
        let model: Value = self.browser.cdp(self.tab, session, "DOM.getBoxModel", node).await?;
        let quad = &model["model"][which];
        Ok((quad[0].as_f64().context("frame has no position")?, quad[1].as_f64().context("frame has no position")?))
    }

    /// Replaces a field's content. Returns what the field holds afterwards.
    pub async fn fill(&self, text: &str) -> Result<String> {
        let kind: String = self.call(include_str!("js/field.js"), &[]).await?;
        match kind.as_str() {
            "text" => {
                if text.is_empty() {
                    press(self.browser, self.tab, "Delete").await?;
                } else {
                    self.browser.run(self.tab, self.session, "Input.insertText", json!({ "text": text })).await?;
                }
                self.call(include_str!("js/value.js"), &[Value::Null]).await
            }
            "set" => {
                let held: String = self.call(include_str!("js/value.js"), &[json!(text)]).await?;
                if held != text {
                    bail!(
                        "the field did not take \"{}\". Dates go in as 2026-12-31, times as 14:30, colours as #rrggbb.",
                        cut(text, 40)
                    );
                }
                Ok(held)
            }
            "select" => self.choose(text).await,
            "disabled" => bail!("the field is disabled."),
            "readonly" => bail!("the field is read-only. If it opens a picker, click it instead."),
            _ => bail!("it isn't something that takes text."),
        }
    }

    pub async fn choose(&self, label: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Chosen {
            chosen: Option<String>,
            error: Option<String>,
            #[serde(default)]
            options: Vec<String>,
        }
        let result: Chosen = self.call(include_str!("js/select.js"), &[json!(label)]).await?;
        match result {
            Chosen { chosen: Some(label), .. } => Ok(label),
            Chosen { options, .. } if !options.is_empty() => {
                bail!("there is no option \"{label}\". The options are: {}.", options.join(" / "))
            }
            Chosen { error: Some(e), .. } if e == "not a native drop-down" => {
                bail!("it isn't a native drop-down. Click it, then pick from what opens.")
            }
            Chosen { error, .. } => bail!("{}", error.unwrap_or_default()),
        }
    }
}

/// `callFunctionOn` wants a bare function, without the comment above it.
fn without_comments(function: &str) -> String {
    function.lines().skip_while(|l| l.starts_with("//")).collect::<Vec<_>>().join("\n")
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mouse {
    Click,
    DoubleClick,
    RightClick,
}

pub async fn hover(browser: &Browser, tab: i64, (x, y): (f64, f64)) -> Result<()> {
    browser.run(tab, None, "Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y })).await
}

pub async fn click(browser: &Browser, tab: i64, at: (f64, f64), how: Mouse) -> Result<()> {
    hover(browser, tab, at).await?;
    let (button, buttons) = if how == Mouse::RightClick { ("right", 2) } else { ("left", 1) };
    for count in 1..=if how == Mouse::DoubleClick { 2 } else { 1 } {
        for (kind, held) in [("mousePressed", buttons), ("mouseReleased", 0)] {
            let params = json!({
                "type": kind, "x": at.0, "y": at.1, "button": button, "buttons": held, "clickCount": count,
            });
            browser.run(tab, None, "Input.dispatchMouseEvent", params).await?;
        }
    }
    Ok(())
}

pub async fn wheel(browser: &Browser, tab: i64, at: (f64, f64), dy: f64) -> Result<()> {
    let params = json!({ "type": "mouseWheel", "x": at.0, "y": at.1, "deltaX": 0, "deltaY": dy });
    browser.run(tab, None, "Input.dispatchMouseEvent", params).await
}

struct Key {
    key: String,
    code: String,
    number: u32,
    text: Option<String>,
}

/// Presses a key or a combination, such as `Enter` or `Control+A`.
pub async fn press(browser: &Browser, tab: i64, combo: &str) -> Result<()> {
    let (modifiers, key) = parse_keys(combo)?;
    let mut params = json!({
        "key": key.key, "code": key.code, "windowsVirtualKeyCode": key.number, "modifiers": modifiers,
    });
    // With Control, Alt or Command held, a key does something but types nothing.
    if let Some(text) = key.text.filter(|_| modifiers & !8 == 0) {
        params["text"] = json!(text);
    }
    // Editing shortcuts are handled by the browser, not the page, and need naming.
    if modifiers & 6 != 0 {
        let command = match key.key.to_ascii_lowercase().as_str() {
            "a" => Some("selectAll"),
            "c" => Some("copy"),
            "x" => Some("cut"),
            "v" => Some("paste"),
            "z" => Some("undo"),
            _ => None,
        };
        if let Some(command) = command {
            params["commands"] = json!([command]);
        }
    }
    params["type"] = json!(if params["text"].is_null() { "rawKeyDown" } else { "keyDown" });
    browser.run(tab, None, "Input.dispatchKeyEvent", params.clone()).await?;
    params["type"] = json!("keyUp");
    if let Some(map) = params.as_object_mut() {
        map.remove("text");
        map.remove("commands");
    }
    browser.run(tab, None, "Input.dispatchKeyEvent", params).await
}

fn parse_keys(combo: &str) -> Result<(u32, Key)> {
    let mut modifiers = 0;
    let mut rest = combo.trim();
    while let Some((first, after)) = rest.split_once('+').filter(|(f, a)| !f.is_empty() && !a.is_empty()) {
        modifiers |= match first.trim().to_ascii_lowercase().as_str() {
            "alt" | "option" => 1,
            "control" | "ctrl" => 2,
            "meta" | "cmd" | "command" => 4,
            "shift" => 8,
            _ => bail!("\"{first}\" is not a modifier key. Use Control, Alt, Shift or Meta."),
        };
        rest = after.trim();
    }
    let named = |key: &str, number| Key { key: key.into(), code: key.into(), number, text: None };
    let key = match rest.to_ascii_lowercase().as_str() {
        "enter" | "return" => Key { text: Some("\r".into()), ..named("Enter", 13) },
        "tab" => named("Tab", 9),
        "escape" | "esc" => named("Escape", 27),
        "backspace" => named("Backspace", 8),
        "delete" => named("Delete", 46),
        "space" | " " => Key { key: " ".into(), code: "Space".into(), number: 32, text: Some(" ".into()) },
        "arrowleft" | "left" => named("ArrowLeft", 37),
        "arrowup" | "up" => named("ArrowUp", 38),
        "arrowright" | "right" => named("ArrowRight", 39),
        "arrowdown" | "down" => named("ArrowDown", 40),
        "home" => named("Home", 36),
        "end" => named("End", 35),
        "pageup" => named("PageUp", 33),
        "pagedown" => named("PageDown", 34),
        lower => {
            let mut chars = rest.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => {
                    let upper = c.to_ascii_uppercase();
                    let code = if c.is_ascii_digit() { format!("Digit{c}") } else { format!("Key{upper}") };
                    let c = if modifiers & 8 != 0 { upper } else { c };
                    Key { key: c.into(), code, number: upper as u32, text: Some(c.into()) }
                }
                (Some(c), None) => Key { key: c.into(), code: String::new(), number: 0, text: Some(c.into()) },
                _ => match lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                    Some(n @ 1..=12) => named(&format!("F{n}"), 111 + n),
                    _ => bail!("\"{rest}\" is not a key I know. Use names like Enter, Escape, ArrowDown or Control+A."),
                },
            }
        }
    };
    Ok((modifiers, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let (modifiers, key) = parse_keys("ctrl+Shift+a").unwrap();
        assert_eq!((modifiers, key.key.as_str(), key.code.as_str()), (10, "A", "KeyA"));
        assert_eq!(parse_keys("+").unwrap().1.key, "+");
        assert_eq!(parse_keys("Control++").unwrap().1.key, "+");
        assert_eq!(parse_keys("f5").unwrap().1.number, 116);
        assert!(parse_keys("Hyper+a").is_err());
        assert!(parse_keys("Entr").is_err());
    }

    #[test]
    fn scripts_are_bare_functions() {
        for script in [
            include_str!("js/aim.js"),
            include_str!("js/field.js"),
            include_str!("js/value.js"),
            include_str!("js/select.js"),
        ] {
            assert!(without_comments(script).starts_with("function ("));
        }
    }
}
