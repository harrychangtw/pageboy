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

/// A file input, and what the page calls it by.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct FileField {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub multiple: bool,
    #[serde(default)]
    pub disabled: bool,
}

impl FileField {
    /// Its label's text, else its name, else its id.
    pub fn said(&self) -> String {
        let by = if !self.label.is_empty() {
            ("label", self.label.as_str())
        } else if !self.name.is_empty() {
            ("name", self.name.as_str())
        } else if !self.id.is_empty() {
            ("id", self.id.as_str())
        } else {
            return "the file field".to_owned();
        };
        format!("file field {} \"{}\"", by.0, cut(by.1, 60))
    }
}

impl<'a> Element<'a> {
    pub async fn find(browser: &'a Browser, tab: i64, key: &'a NodeKey) -> Result<Element<'a>, Gone> {
        let session = key.session.as_deref();
        let params = json!({ "backendNodeId": key.backend, "objectGroup": "pageboy" });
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
        let look = || async {
            let _ = self.browser.run(self.tab, self.session, "DOM.scrollIntoViewIfNeeded", object.clone()).await;
            let aim: Aim = self.call(include_str!("js/aim.js"), &[]).await?;
            Ok::<_, anyhow::Error>(match (aim.x, aim.y) {
                (Some(x), Some(y)) => {
                    let (dx, dy) = self.frame_offset().await?;
                    (Some((x + dx, y + dy)), aim)
                }
                _ => (None, aim),
            })
        };
        let mut last = None;
        let mut point = None;
        // An animation may still be carrying it into place, so look more than once.
        for wait in [0, 120, 300, 600] {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let (found, aim) = look().await?;
            let Some(found) = found else {
                last = Some(aim);
                continue;
            };
            // A list may still be scrolling the element into place: the point is good only if it
            // reads the same twice. If it never settles, the last point is used as before.
            point = Some(found);
            let settled = wait > 120 || look().await?.0.is_some_and(|again| Self::near(again, found));
            if settled {
                return Ok(found);
            }
        }
        // If it never settles but is still there and reachable, the last point is used.
        if last.is_none()
            && let Some(point) = point
        {
            return Ok(point);
        }
        match last {
            Some(Aim { covering: Some(what), .. }) => {
                bail!("it is covered by {what}. Deal with that first, for example by closing it.")
            }
            Some(Aim { any_area: Some(true), .. }) => bail!("it is outside the window and can't be scrolled to."),
            _ => bail!("it has no visible area right now. It may be inside something closed."),
        }
    }

    fn near(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5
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

    /// Scrolls the area around the element that scrolls, and says how it sits afterwards.
    pub async fn scroll(&self, way: Way) -> Result<Scrolled> {
        self.call(include_str!("js/scroll.js"), &[json!(way.sign), json!(way.how_name()), json!(way.rows())]).await
    }

    /// Where the element's scroll area sits, after the page has had time to draw what scrolled in.
    pub async fn scrolled(&self) -> Result<Scrolled> {
        self.call(include_str!("js/scroll.js"), &[json!(0), json!("none"), json!(0)]).await
    }

    /// The file inputs this thing stands for, each with what the page calls it.
    pub async fn file_fields(&self) -> Result<Vec<FileField>> {
        self.call(include_str!("js/file-fields.js"), &[json!(-1)]).await
    }

    /// Puts the files on one of those inputs, as if picked by hand. Says
    /// whether it then holds exactly those files, each by name and size.
    pub async fn set_files(&self, at: usize, paths: &[String], expected: &[[Value; 2]]) -> Result<bool> {
        // The input is handed back as an object, which the command that sets files takes.
        let script = without_comments(include_str!("js/file-fields.js"));
        let params =
            json!({ "objectId": self.object, "functionDeclaration": script, "arguments": [json!({ "value": at })] });
        let found: Value = self.browser.cdp(self.tab, self.session, "Runtime.callFunctionOn", params).await?;
        let input = found["result"]["objectId"].as_str().context("the file field is no longer on the page")?;
        // Whatever happens, the page is given up its handle on the input.
        let set = async {
            let params = json!({ "objectId": input, "files": paths });
            self.browser.cdp::<Value>(self.tab, self.session, "DOM.setFileInputFiles", params).await?;
            // A name is compared as it reads, so a name stored in either Unicode form matches.
            let script = "function (expected) { \
                const same = (a, b) => String(a).normalize('NFC') === String(b).normalize('NFC'); \
                return this.files.length === expected.length && Array.from(this.files, (f, n) => \
                    same(f.name, expected[n][0]) && f.size === expected[n][1]).every(Boolean) }";
            let held: Value = self
                .browser
                .cdp(
                    self.tab,
                    self.session,
                    "Runtime.callFunctionOn",
                    json!({ "objectId": input, "functionDeclaration": script, "arguments": [json!({ "value": expected })],
                        "returnByValue": true }),
                )
                .await?;
            held["result"]["value"].as_bool().context("the file field is no longer on the page")
        }
        .await;
        let _ = self.browser.run(self.tab, self.session, "Runtime.releaseObject", json!({ "objectId": input })).await;
        set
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

/// How far to scroll an area: a screen, a number of rows, or to an end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    Screen,
    Rows(u32),
    Edge,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Way {
    /// 1 down, -1 up.
    sign: f64,
    how: How,
}

impl Way {
    /// `down`, `up`, `top`, `bottom`, or `down N` and `up N` with `rows` or `screens` after.
    pub fn parse(words: &str) -> Result<Way> {
        let lower = words.trim().to_lowercase();
        let parts: Vec<_> = lower.split_whitespace().collect();
        let (sign, how) = match parts[..] {
            [way] => match way {
                "down" => (1.0, How::Screen),
                "up" => (-1.0, How::Screen),
                "top" => (-1.0, How::Edge),
                "bottom" => (1.0, How::Edge),
                _ => bail!("scroll goes down, up, top or bottom, not \"{words}\""),
            },
            [way, n] => Way::numbered(way, n, "")?,
            [way, n, unit] if ["row", "rows", "screen", "screens"].contains(&unit) => Way::numbered(way, n, unit)?,
            [way, ..] if ["down", "up"].contains(&way) => {
                bail!("scroll goes down, up, top or bottom, or down or up with a number of rows or screens")
            }
            _ => bail!("scroll goes down, up, top or bottom, not \"{words}\""),
        };
        Ok(Way { sign, how })
    }

    fn numbered(way: &str, count: &str, unit: &str) -> Result<(f64, How)> {
        let sign = match way {
            "down" => 1.0,
            "up" => -1.0,
            _ => bail!("scroll goes down or up by a number, not \"{way} {count}\""),
        };
        let n: u32 = count
            .parse()
            .map_err(|_| anyhow::anyhow!("scroll takes a whole number of rows or screens, not \"{count}\""))?;
        if n == 0 {
            bail!("scroll by 0 moves nothing. Give 1 or more.");
        }
        let how = if unit.starts_with("screen") { How::Screen } else { How::Rows(n) };
        Ok((sign, how))
    }

    fn how_name(&self) -> &'static str {
        match self.how {
            How::Screen => "screen",
            How::Rows(_) => "rows",
            How::Edge => "edge",
        }
    }

    fn rows(&self) -> u32 {
        match self.how {
            How::Rows(n) => n,
            How::Screen | How::Edge => 0,
        }
    }

    /// How the agent asked for it.
    fn said(&self) -> String {
        let way = if self.sign > 0.0 { "down" } else { "up" };
        match self.how {
            How::Screen => way.into(),
            How::Rows(1) => format!("{way} 1 row"),
            How::Rows(n) => format!("{way} {n} rows"),
            How::Edge if self.sign > 0.0 => "bottom".into(),
            How::Edge => "top".into(),
        }
    }

    /// What a scroll by this way came to.
    pub fn describe(&self, was: &Scrolled, now: &Scrolled) -> String {
        let area = now.area();
        let moved = now.top - was.before.unwrap_or(was.top);
        if moved.abs() < 1.0 {
            return if self.how == How::Edge {
                let end = if self.sign > 0.0 { "bottom" } else { "top" };
                let at_end = if self.sign > 0.0 { (now.top - now.most).abs() < 2.0 } else { now.top < 2.0 };
                let there = if at_end {
                    format!("{area} is already at its {end}")
                } else {
                    format!("{area} did not move towards its {end}")
                };
                format!(
                    "It did not move: {there}. It sits at {top} px of {most} px.",
                    top = now.top.max(0.0) as i64,
                    most = now.most.max(0.0) as i64
                )
            } else {
                format!(
                    "It did not move. {area} sits at {top} px of {most} px.",
                    top = now.top.max(0.0) as i64,
                    most = now.most.max(0.0) as i64
                )
            };
        }
        let how = match self.how {
            How::Rows(n) => format!(" ({n} {} at {row:.0} px)", if n == 1 { "row" } else { "rows" }, row = now.row),
            _ => String::new(),
        };
        let (way, far) = if moved < 0.0 { ("up", -moved) } else { ("down", moved) };
        let mut out = format!("Scrolled {} in {area}: {far:.0} px {way}{how}.", self.said());
        if let (Some((_, a)), Some((_, b))) = (&now.first, &now.last) {
            out.push_str(&format!(" In view: \"{a}\" to \"{b}\"."));
        } else {
            let seen = ((now.top + now.height) / (now.most + now.height).max(1.0) * 100.0).min(100.0);
            out.push_str(&format!(" It now sits {seen:.0}% of the way down."));
        }
        out
    }
}

impl Scrolled {
    fn area(&self) -> String {
        self.box_.as_ref().map_or("the page", |b| b.as_str()).to_owned()
    }
}

/// What `scroll.js` hands back.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scrolled {
    /// Why nothing can be scrolled, when nothing can.
    pub why: Option<String>,
    box_: Option<String>,
    /// Where the area was before it was scrolled, in the call that scrolled it.
    before: Option<f64>,
    top: f64,
    most: f64,
    height: f64,
    pub row: f64,
    first: Option<(usize, String)>,
    last: Option<(usize, String)>,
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
    fn scroll_ways() {
        assert_eq!(Way::parse("down").unwrap(), Way { sign: 1.0, how: How::Screen });
        assert_eq!(Way::parse(" Up ").unwrap().sign, -1.0);
        assert_eq!(Way::parse("top").unwrap(), Way { sign: -1.0, how: How::Edge });
        assert_eq!(Way::parse("bottom").unwrap().said(), "bottom");
        for words in ["down 3", "down 3 rows", "DOWN 3 row"] {
            assert_eq!(Way::parse(words).unwrap(), Way { sign: 1.0, how: How::Rows(3) }, "{words}");
        }
        assert_eq!(Way::parse("down 3").unwrap().said(), "down 3 rows");
        assert_eq!(Way::parse("up 2 screens").unwrap().how, How::Screen);
        for words in ["sideways", "down 0", "down x", "top 3", "down -1", "down 1.5", "down 3 pages", ""] {
            assert!(Way::parse(words).is_err(), "{words}");
        }
        let scrolled = |top: f64, first: Option<usize>, last: Option<usize>| Scrolled {
            why: None,
            box_: Some("ul#inbox".into()),
            before: None,
            top,
            most: 2_000.0,
            height: 300.0,
            row: 40.0,
            first: first.map(|n| (n, format!("Mail {n}"))),
            last: last.map(|n| (n, format!("Mail {n}"))),
        };
        let way = Way::parse("down 5").unwrap();
        assert_eq!(
            way.describe(&scrolled(0.0, Some(1), Some(7)), &scrolled(200.0, Some(6), Some(12))),
            "Scrolled down 5 rows in ul#inbox: 200 px down (5 rows at 40 px). In view: \"Mail 6\" to \"Mail 12\"."
        );
        assert_eq!(
            Way::parse("bottom").unwrap().describe(&scrolled(0.0, None, None), &scrolled(2_000.0, None, None)),
            "Scrolled bottom in ul#inbox: 2000 px down. It now sits 100% of the way down."
        );
        assert_eq!(
            Way::parse("down").unwrap().describe(&scrolled(100.0, None, None), &scrolled(100.0, None, None)),
            "It did not move. ul#inbox sits at 100 px of 2000 px."
        );
        assert_eq!(
            Way::parse("top").unwrap().describe(&scrolled(0.0, None, None), &scrolled(0.0, None, None)),
            "It did not move: ul#inbox is already at its top. It sits at 0 px of 2000 px."
        );
        let page = scrolled(300.0, None, None);
        let mut now = scrolled(500.0, None, None);
        now.box_ = None;
        assert!(
            Way::parse("down").unwrap().describe(&page, &now).starts_with("Scrolled down in the page: 200 px down.")
        );
    }

    #[test]
    fn scripts_are_bare_functions() {
        for script in [
            include_str!("js/aim.js"),
            include_str!("js/field.js"),
            include_str!("js/value.js"),
            include_str!("js/select.js"),
            include_str!("js/scroll.js"),
            include_str!("js/file-fields.js"),
        ] {
            assert!(without_comments(script).starts_with("function ("));
        }
    }
}
