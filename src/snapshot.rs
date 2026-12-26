//! Reads a page into lines of text and a list of things that can be used.
//!
//! Two sources are joined on Chrome's node ids. The layout snapshot says what
//! is drawn, where, and in what order. The accessibility tree says what things
//! are and what they're called, as Chrome itself works it out.

use crate::browser::Browser;
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

/// Computed styles to capture. The order matches the constants below.
const STYLES: [&str; 8] =
    ["display", "visibility", "opacity", "cursor", "overflow-x", "overflow-y", "position", "pointer-events"];
const DISPLAY: usize = 0;
const VISIBILITY: usize = 1;
const OPACITY: usize = 2;
const CURSOR: usize = 3;
const OVERFLOW_X: usize = 4;
const OVERFLOW_Y: usize = 5;
const POSITION: usize = 6;
const POINTER_EVENTS: usize = 7;

/// Identifies an element for as long as its document lives.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodeKey {
    pub session: Option<String>,
    pub backend: i64,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub key: NodeKey,
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    pub states: Vec<&'static str>,
    /// The choices of a native drop-down.
    pub options: Vec<String>,
    pub href: Option<String>,
    pub in_view: bool,
    pub in_dialog: bool,
    /// What tells this item from others of the same name, such as its row.
    pub context: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Text(String),
    Item(usize),
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub pieces: Vec<Piece>,
    pub heading: bool,
    pub in_view: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub items: Vec<Item>,
    pub lines: Vec<Line>,
    /// The page is taller than the window.
    pub scrolls: bool,
}

// ---- what Chrome sends ---------------------------------------------------

#[derive(Deserialize)]
struct Raw {
    documents: Vec<Doc>,
    strings: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Doc {
    #[serde(rename = "documentURL")]
    document_url: i64,
    title: i64,
    frame_id: i64,
    nodes: Nodes,
    layout: Layout,
    #[serde(default)]
    scroll_offset_x: f64,
    #[serde(default)]
    scroll_offset_y: f64,
    #[serde(default)]
    content_width: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Nodes {
    parent_index: Vec<i64>,
    node_type: Vec<i64>,
    node_name: Vec<i64>,
    node_value: Vec<i64>,
    backend_node_id: Vec<i64>,
    attributes: Vec<Vec<i64>>,
    #[serde(default)]
    content_document_index: Sparse,
    #[serde(default)]
    is_clickable: Sparse,
}

#[derive(Default, Deserialize)]
struct Sparse {
    index: Vec<usize>,
    #[serde(default)]
    value: Vec<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Layout {
    node_index: Vec<usize>,
    styles: Vec<Vec<i64>>,
    bounds: Vec<[f64; 4]>,
    text: Vec<i64>,
}

#[derive(Deserialize)]
struct AxTree {
    nodes: Vec<AxNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AxNode {
    #[serde(default)]
    ignored: bool,
    #[serde(default)]
    ignored_reasons: Vec<AxProperty>,
    role: Option<AxValue>,
    name: Option<AxValue>,
    value: Option<AxValue>,
    #[serde(default)]
    properties: Vec<AxProperty>,
    #[serde(rename = "backendDOMNodeId")]
    backend: Option<i64>,
}

#[derive(Default, Deserialize)]
struct AxValue {
    #[serde(default)]
    value: Value,
}

#[derive(Deserialize)]
struct AxProperty {
    name: String,
    value: AxValue,
}

impl AxNode {
    fn text(value: &Option<AxValue>) -> String {
        match value.as_ref().map(|v| &v.value) {
            Some(Value::String(s)) => clean(s),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        }
    }

    fn property(&self, name: &str) -> Option<&Value> {
        self.properties.iter().find(|p| p.name == name).map(|p| &p.value.value)
    }

    /// Present in the page but out of use, for example behind a modal dialog.
    fn inert(&self) -> bool {
        self.ignored
            && self.ignored_reasons.iter().any(|r| {
                matches!(
                    r.name.as_str(),
                    "activeModalDialog"
                        | "activeAriaModalDialog"
                        | "activeFullscreenElement"
                        | "inertElement"
                        | "inertSubtree"
                )
            })
    }
}

/// Roles worth offering as an action.
fn is_actionable(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "checkbox"
            | "radio"
            | "switch"
            | "tab"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "option"
            | "slider"
            | "spinbutton"
            | "listbox"
            | "treeitem"
            | "DisclosureTriangle"
            | "ColorWell"
            | "Date"
            | "DateTime"
            | "InputTime"
            | "PopUpButton"
            | "ToggleButton"
            | "textFieldWithComboBox"
            | "popUpButton"
            | "comboBoxSelect"
    )
}

fn plain_role(role: &str) -> &str {
    match role {
        "DisclosureTriangle" => "expander",
        "ColorWell" => "color field",
        "Date" | "DateTime" => "date field",
        "InputTime" => "time field",
        "PopUpButton" | "popUpButton" | "comboBoxSelect" => "combobox",
        "textFieldWithComboBox" => "combobox",
        "ToggleButton" => "button",
        other => other,
    }
}

// ---- capturing -----------------------------------------------------------

pub async fn capture(browser: &Browser, tab: i64) -> Result<Page> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Metrics {
        css_layout_viewport: Viewport,
        css_content_size: Size,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Viewport {
        client_width: f64,
        client_height: f64,
    }
    #[derive(Deserialize)]
    struct Size {
        width: f64,
        height: f64,
    }

    let metrics = browser.cdp::<Metrics>(tab, None, "Page.getLayoutMetrics", json!({}));
    let main = capture_session(browser, tab, None);
    let (metrics, main) = tokio::try_join!(metrics, main)?;

    // Cross-site frames each live in their own process and session.
    let mut frames = HashMap::new();
    for frame in browser.frames(tab) {
        // One that vanishes while being read is simply left out.
        if let Ok(part) = capture_session(browser, tab, Some(frame.session.clone())).await {
            let owner: Result<Value> = browser
                .cdp(tab, frame.parent.as_deref(), "DOM.getFrameOwner", json!({ "frameId": frame.frame_id }))
                .await;
            if let Some(owner) = owner.ok().and_then(|o| o["backendNodeId"].as_i64()) {
                frames.insert(NodeKey { session: frame.parent, backend: owner }, part);
            }
        }
    }

    // Chrome gives snapshot positions in device pixels on dense screens.
    let scale = match main.raw.documents.first() {
        Some(doc) if doc.content_width > 0.0 && metrics.css_content_size.width > 0.0 => {
            doc.content_width / metrics.css_content_size.width
        }
        _ => 1.0,
    };
    let window = Rect {
        x0: 0.0,
        y0: 0.0,
        x1: metrics.css_layout_viewport.client_width * scale,
        y1: metrics.css_layout_viewport.client_height * scale,
    };
    let mut builder = Builder { frames: &frames, window, page: Page::default(), line: Line::default() };
    builder.document(&main, 0, (0.0, 0.0), Inherited::default());
    builder.end_line();
    let mut page = builder.page;
    if let Some(doc) = main.raw.documents.first() {
        page.url = main.string(doc.document_url).to_owned();
        page.title = clean(main.string(doc.title));
    }
    page.scrolls = metrics.css_content_size.height > metrics.css_layout_viewport.client_height * 1.2;
    page.tell_apart();
    Ok(page)
}

struct Part {
    session: Option<String>,
    raw: Raw,
    ax: HashMap<i64, AxNode>,
}

impl Part {
    fn string(&self, index: i64) -> &str {
        usize::try_from(index).ok().and_then(|i| self.raw.strings.get(i)).map_or("", String::as_str)
    }
}

async fn capture_session(browser: &Browser, tab: i64, session: Option<String>) -> Result<Part> {
    let s = session.as_deref();
    let raw: Raw = browser.cdp(tab, s, "DOMSnapshot.captureSnapshot", json!({ "computedStyles": STYLES })).await?;
    let mut part = Part { session: session.clone(), raw, ax: HashMap::new() };
    for doc in &part.raw.documents {
        let frame = part.string(doc.frame_id);
        let tree: Result<AxTree> =
            browser.cdp(tab, s, "Accessibility.getFullAXTree", json!({ "frameId": frame })).await;
        // Without names the layout alone still gives a usable page.
        for node in tree.map(|t| t.nodes).unwrap_or_default() {
            if let Some(backend) = node.backend {
                part.ax.entry(backend).or_insert(node);
            }
        }
    }
    Ok(part)
}

// ---- joining the two -----------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Rect {
    const EVERYTHING: Rect =
        Rect { x0: f64::NEG_INFINITY, y0: f64::NEG_INFINITY, x1: f64::INFINITY, y1: f64::INFINITY };

    fn and(self, o: Rect) -> Rect {
        Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }

    fn empty(self) -> bool {
        self.x1 - self.x0 < 1.0 || self.y1 - self.y0 < 1.0
    }
}

/// What an element passes down to its children.
#[derive(Clone, Copy)]
struct Inherited {
    opacity: f64,
    /// The region ancestors cut their content to.
    clip: Rect,
    /// The same, as it applies to absolutely positioned descendants.
    clip_positioned: Rect,
    in_dialog: bool,
    /// An ancestor's name already says what this text says.
    quiet: bool,
    pointer: bool,
}

impl Default for Inherited {
    fn default() -> Self {
        Inherited {
            opacity: 1.0,
            clip: Rect::EVERYTHING,
            clip_positioned: Rect::EVERYTHING,
            in_dialog: false,
            quiet: false,
            pointer: false,
        }
    }
}

struct Builder<'a> {
    frames: &'a HashMap<NodeKey, Part>,
    window: Rect,
    page: Page,
    line: Line,
}

/// Lookups for one document that would otherwise be repeated scans.
struct Tree<'a> {
    part: &'a Part,
    doc: &'a Doc,
    children: Vec<Vec<usize>>,
    layout_of: HashMap<usize, usize>,
    clickable: BTreeSet<usize>,
    inner_docs: HashMap<usize, usize>,
    /// Position of this document's origin in the window.
    origin: (f64, f64),
}

impl<'a> Tree<'a> {
    fn tag(&self, n: usize) -> &'a str {
        self.part.string(self.doc.nodes.node_name[n])
    }

    fn attr(&self, n: usize, name: &str) -> Option<&'a str> {
        let pairs = self.doc.nodes.attributes.get(n)?.as_chunks::<2>().0;
        pairs.iter().find(|p| self.part.string(p[0]) == name).map(|p| self.part.string(p[1]))
    }

    fn style(&self, n: usize, which: usize) -> &'a str {
        let styles = self.layout_of.get(&n).and_then(|&l| self.doc.layout.styles.get(l));
        styles.and_then(|s| s.get(which)).map_or("", |&i| self.part.string(i))
    }

    fn rect(&self, n: usize) -> Option<Rect> {
        let [x, y, w, h] = *self.doc.layout.bounds.get(*self.layout_of.get(&n)?)?;
        let (x, y) = (x + self.origin.0, y + self.origin.1);
        Some(Rect { x0: x, y0: y, x1: x + w, y1: y + h })
    }

    fn ax(&self, n: usize) -> Option<&'a AxNode> {
        self.part.ax.get(&self.doc.nodes.backend_node_id[n])
    }

    fn role(&self, n: usize) -> String {
        self.ax(n).filter(|a| !a.ignored).map(|a| AxNode::text(&a.role)).unwrap_or_default()
    }

    fn descendants(&self, n: usize) -> impl Iterator<Item = usize> {
        let mut stack = self.children[n].clone();
        std::iter::from_fn(move || {
            let next = stack.pop()?;
            stack.extend(&self.children[next]);
            Some(next)
        })
    }

    /// The drawn text under a node, up to `limit` characters.
    fn text(&self, n: usize, limit: usize) -> String {
        let mut out = String::new();
        self.collect_text(n, limit, &mut out);
        clean(&out)
    }

    fn collect_text(&self, n: usize, limit: usize, out: &mut String) {
        if out.len() > limit {
            return;
        }
        if self.doc.nodes.node_type[n] == 3 {
            if let Some(&l) = self.layout_of.get(&n) {
                out.push_str(self.part.string(self.doc.layout.text[l]));
            }
        } else if let Some(alt) = self.attr(n, "alt").or(self.attr(n, "aria-label")) {
            out.push_str(alt);
            out.push(' ');
        } else {
            for &c in &self.children[n] {
                self.collect_text(c, limit, out);
            }
            out.push(' ');
        }
    }

    /// The best handle for something with no name at all: icon buttons, mostly.
    fn nickname(&self, n: usize) -> String {
        let around = std::iter::once(n).chain(self.descendants(n).take(8));
        for m in around {
            for attr in ["title", "data-tooltip", "data-testid", "id", "name", "href", "class"] {
                if (attr == "href" && self.tag(m) != "use") || (attr == "class" && self.tag(m) == "path") {
                    continue;
                }
                if let Some(v) = self.attr(m, attr).map(clean).filter(|v| !v.is_empty()) {
                    return format!("(no label; {attr} {})", cut(&v, 40));
                }
            }
        }
        "(no label)".into()
    }

    fn options(&self, n: usize) -> Vec<String> {
        self.descendants(n)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|&c| self.tag(c) == "OPTION")
            .map(|c| {
                let text: String =
                    self.descendants(c).map(|t| self.part.string(self.doc.nodes.node_value[t])).collect();
                clean(self.attr(c, "label").unwrap_or(&text))
            })
            .collect()
    }
}

impl Builder<'_> {
    fn document(&mut self, part: &Part, index: usize, at: (f64, f64), inherited: Inherited) {
        let Some(doc) = part.raw.documents.get(index) else { return };
        let mut children = vec![vec![]; doc.nodes.node_type.len()];
        let mut root = None;
        for (n, &parent) in doc.nodes.parent_index.iter().enumerate() {
            match usize::try_from(parent) {
                Ok(parent) => children[parent].push(n),
                Err(_) => root = root.or(Some(n)),
            }
        }
        // Text nodes that wrap have one entry per node, so the first one wins.
        let mut layout_of = HashMap::new();
        for (l, &n) in doc.layout.node_index.iter().enumerate() {
            layout_of.entry(n).or_insert(l);
        }
        let inner = &doc.nodes.content_document_index;
        let tree = Tree {
            part,
            doc,
            children,
            layout_of,
            clickable: doc.nodes.is_clickable.index.iter().copied().collect(),
            inner_docs: inner.index.iter().copied().zip(inner.value.iter().map(|&v| v as usize)).collect(),
            origin: (at.0 - doc.scroll_offset_x, at.1 - doc.scroll_offset_y),
        };
        if let Some(root) = root {
            self.node(&tree, root, inherited);
        }
    }

    fn node(&mut self, tree: &Tree, n: usize, mut inherited: Inherited) {
        match tree.doc.nodes.node_type[n] {
            3 => return self.text_node(tree, n, inherited),
            1 | 9 | 11 => {}
            _ => return,
        }
        let tag = tree.tag(n);
        if matches!(tag, "SCRIPT" | "STYLE" | "NOSCRIPT" | "TEMPLATE" | "HEAD") {
            return;
        }
        if tree.ax(n).is_some_and(AxNode::inert) {
            return;
        }
        let drawn = tree.layout_of.contains_key(&n);
        let rect = tree.rect(n);
        if drawn {
            match tree.style(n, POSITION) {
                "fixed" => inherited.clip = Rect::EVERYTHING,
                "absolute" => inherited.clip = inherited.clip_positioned,
                _ => {}
            }
            inherited.opacity *= tree.style(n, OPACITY).parse().unwrap_or(1.0);
        }
        let role = tree.role(n);
        inherited.in_dialog |= matches!(role.as_str(), "dialog" | "alertdialog") || tag == "DIALOG";

        let display = tree.style(n, DISPLAY);
        let cell = matches!(display, "table-cell");
        let block = drawn && !cell && !display.starts_with("inline") && display != "contents";
        if block || tag == "BR" {
            self.end_line();
        }
        let heading = role == "heading" || matches!(tag, "H1" | "H2" | "H3" | "H4" | "H5" | "H6");
        self.line.heading |= heading;
        if cell {
            self.push_text(" | ");
        }

        if let Some(rect) = rect.filter(|_| drawn) {
            let visible = !rect.and(inherited.clip).empty() && rect.x1 > 0.0 && rect.y1 > -1e6;
            if visible && let Some(item) = self.item(tree, n, &role, &inherited, rect) {
                let name_says_all = {
                    let inner = tree.text(n, 200);
                    inner.len() <= 120 || item.name.contains(&inner)
                };
                let field = matches!(item.role.as_str(), "textbox" | "searchbox" | "combobox" | "listbox");
                let holds_more = tree.descendants(n).any(|d| is_actionable(&tree.role(d)));
                self.line.in_view |= item.in_view;
                self.line.pieces.push(Piece::Item(self.page.items.len()));
                self.page.items.push(item);
                inherited.quiet |= name_says_all || field;
                if field && role != "listbox" || (inherited.quiet && !holds_more) {
                    if block {
                        self.end_line();
                    }
                    return;
                }
            } else if tag == "IMG" && visible && !inherited.quiet && inherited.opacity > 0.05 {
                let name = tree.ax(n).map(|a| AxNode::text(&a.name)).unwrap_or_default();
                if !name.is_empty() {
                    self.push_text(&format!("[image: {}]", cut(&name, 80)));
                }
            }
            // `hidden` cuts content off for good. `auto` and `scroll` don't: it can be scrolled to.
            if !matches!(tag, "HTML" | "BODY") {
                let cuts = |s: &str| matches!(s, "hidden" | "clip");
                let mut clip = Rect::EVERYTHING;
                if cuts(tree.style(n, OVERFLOW_X)) {
                    (clip.x0, clip.x1) = (rect.x0, rect.x1);
                }
                if cuts(tree.style(n, OVERFLOW_Y)) {
                    (clip.y0, clip.y1) = (rect.y0, rect.y1);
                }
                inherited.clip = inherited.clip.and(clip);
            }
            if tree.style(n, POSITION) != "static" {
                inherited.clip_positioned = inherited.clip;
            }
            inherited.pointer = tree.style(n, CURSOR) == "pointer";
        }

        if let Some(&inner) = tree.inner_docs.get(&n) {
            let at = rect.map_or((0.0, 0.0), |r| (r.x0, r.y0));
            self.document(tree.part, inner, at, Inherited { quiet: false, pointer: false, ..inherited });
        } else if tag == "IFRAME" {
            let key = NodeKey { session: tree.part.session.clone(), backend: tree.doc.nodes.backend_node_id[n] };
            if let Some(part) = self.frames.get(&key) {
                let at = rect.map_or((0.0, 0.0), |r| (r.x0, r.y0));
                self.document(part, 0, at, Inherited { quiet: false, pointer: false, ..inherited });
            }
        }
        for &child in &tree.children[n] {
            self.node(tree, child, inherited);
        }
        if block {
            self.end_line();
        }
    }

    fn text_node(&mut self, tree: &Tree, n: usize, inherited: Inherited) {
        let Some(&l) = tree.layout_of.get(&n) else { return };
        if inherited.quiet || inherited.opacity <= 0.05 || tree.style(n, VISIBILITY) != "visible" {
            return;
        }
        let Some(rect) = tree.rect(n) else { return };
        if rect.and(inherited.clip).empty() || rect.x1 <= 0.0 {
            return;
        }
        self.line.in_view |= !rect.and(self.window).empty();
        self.push_text(tree.part.string(tree.doc.layout.text[l]));
    }

    fn item(&self, tree: &Tree, n: usize, role: &str, inherited: &Inherited, rect: Rect) -> Option<Item> {
        let tag = tree.tag(n);
        let input_type = tree.attr(n, "type").unwrap_or_default().to_ascii_lowercase();
        let is_input = matches!(tag, "INPUT" | "SELECT" | "TEXTAREA");
        if tree.style(n, VISIBILITY) != "visible" || rect.and(inherited.clip).empty() {
            return None;
        }
        // Styled checkboxes and file fields are often transparent, yet take the click.
        if inherited.opacity <= 0.05 && !is_input {
            return None;
        }
        let ax = tree.ax(n).filter(|a| !a.ignored);
        let semantic = is_actionable(role) || (is_input && input_type != "hidden");
        // An open drop-down's options are chosen through the drop-down itself.
        if tag == "OPTION" {
            return None;
        }
        if !semantic {
            let pointer = tree.style(n, CURSOR) == "pointer" && !inherited.pointer;
            let window = (self.window.x1 - self.window.x0) * (self.window.y1 - self.window.y0);
            let area = (rect.x1 - rect.x0) * (rect.y1 - rect.y0);
            let listens = tree.clickable.contains(&n) && area < window * 0.4;
            if inherited.quiet || !(pointer || listens) || tree.style(n, POINTER_EVENTS) == "none" {
                return None;
            }
            if tag == "LABEL" {
                // Only worth offering when the field it stands for isn't drawn.
                let named = tree.attr(n, "for");
                let mut fields = tree.children.iter().enumerate().map(|(m, _)| m).filter(|&m| {
                    matches!(tree.tag(m), "INPUT" | "SELECT" | "TEXTAREA")
                        && named.is_some_and(|id| tree.attr(m, "id") == Some(id))
                });
                let inside = tree.descendants(n).find(|&d| tree.tag(d) == "INPUT");
                let field = fields.next().or(inside)?;
                if tree.layout_of.contains_key(&field) {
                    return None;
                }
            } else if tree
                .descendants(n)
                .any(|d| is_actionable(&tree.role(d)) || (!pointer && tree.clickable.contains(&d)))
            {
                return None;
            }
        }

        let role = match (semantic, tag, input_type.as_str()) {
            (_, "INPUT", "file") => "file field".to_owned(),
            (false, _, _) => "clickable".to_owned(),
            (true, "INPUT", _) if role.is_empty() => format!("{input_type} field"),
            _ => plain_role(role).to_owned(),
        };
        let mut name = ax.map(|a| AxNode::text(&a.name)).unwrap_or_default();
        if name.is_empty() {
            name = tree.text(n, 160);
        }
        if name.is_empty() {
            name = tree.attr(n, "placeholder").map(clean).unwrap_or_default();
        }
        if name.is_empty() {
            name = tree.nickname(n);
        }

        let mut states = vec![];
        let on = |p: &str| ax.and_then(|a| a.property(p)).is_some_and(|v| v == true || v == "true");
        for (property, word) in [
            ("checked", "checked"),
            ("selected", "selected"),
            ("pressed", "pressed"),
            ("disabled", "disabled"),
            ("readonly", "read-only"),
            ("required", "required"),
            ("focused", "focused"),
        ] {
            if on(property) {
                states.push(word);
            }
        }
        if let Some(open) = ax.and_then(|a| a.property("expanded")) {
            states.push(if open == true { "open" } else { "closed" });
        }
        if ax.and_then(|a| a.property("invalid")).is_some_and(|v| v != "false" && v != false) {
            states.push("invalid");
        }

        let value = ax.map(|a| AxNode::text(&a.value)).filter(|v| !v.is_empty());
        let takes_text = matches!(role.as_str(), "textbox" | "searchbox" | "combobox" | "spinbutton" | "slider")
            || role.ends_with("field");
        let value = match value {
            // What's in a password field never leaves the browser.
            Some(_) if input_type == "password" => Some("(filled in, hidden)".to_owned()),
            Some(v) if takes_text => Some(cut(&v, 100)),
            _ => None,
        };

        Some(Item {
            key: NodeKey { session: tree.part.session.clone(), backend: tree.doc.nodes.backend_node_id[n] },
            role: if input_type == "password" { "password field".into() } else { role },
            name: cut(&name, 100),
            value,
            states,
            options: if tag == "SELECT" { tree.options(n) } else { vec![] },
            href: tree.attr(n, "href").filter(|_| tag == "A").map(str::to_owned),
            in_view: !rect.and(self.window).empty(),
            in_dialog: inherited.in_dialog,
            context: None,
        })
    }

    fn push_text(&mut self, text: &str) {
        match self.line.pieces.last_mut() {
            Some(Piece::Text(last)) => last.push_str(text),
            _ => self.line.pieces.push(Piece::Text(text.to_owned())),
        }
    }

    fn end_line(&mut self) {
        let mut line = std::mem::take(&mut self.line);
        for piece in &mut line.pieces {
            if let Piece::Text(text) = piece {
                *text = clean(text).trim_matches(['|', ' ']).to_owned();
            }
        }
        line.pieces.retain(|p| !matches!(p, Piece::Text(t) if t.is_empty()));
        // A label next to its field says the same thing twice.
        let names: Vec<_> = line
            .pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Item(i) => Some(self.page.items[*i].name.clone()),
                Piece::Text(_) => None,
            })
            .collect();
        line.pieces.retain(|p| !matches!(p, Piece::Text(t) if names.iter().any(|n| n.trim_end_matches([':', '*', ' ']) == t.trim_end_matches([':', '*', ' ']))));
        if !line.pieces.is_empty() {
            self.page.lines.push(line);
        }
    }
}

impl Page {
    /// Gives items that share a role and name something to tell them apart by:
    /// the nearest text that isn't shared too, such as a table row's.
    fn tell_apart(&mut self) {
        let mut same: HashMap<(String, String), Vec<usize>> = HashMap::new();
        for (i, item) in self.items.iter().enumerate() {
            same.entry((item.role.clone(), item.name.clone())).or_default().push(i);
        }
        let mut line_of = vec![0; self.items.len()];
        for (l, line) in self.lines.iter().enumerate() {
            for piece in &line.pieces {
                if let Piece::Item(i) = piece {
                    line_of[*i] = l;
                }
            }
        }
        let words = |line: &Line| {
            line.pieces.iter().find_map(|p| match p {
                Piece::Text(t) if t.chars().any(char::is_alphanumeric) => Some(cut(t, 60)),
                Piece::Item(i) if self.items[*i].role == "link" => Some(cut(&self.items[*i].name, 60)),
                _ => None,
            })
        };
        let mut contexts = vec![];
        for group in same.values().filter(|g| g.len() > 1) {
            let mut start = 0;
            for &i in group {
                // Look back from the item, but not past the previous one like it.
                let own = line_of[i];
                let found = (start..=own)
                    .rev()
                    .take(12)
                    .find_map(|l| words(&self.lines[l]).filter(|w| *w != self.items[i].name));
                contexts.push((i, found));
                start = own + 1;
            }
        }
        for (i, context) in contexts {
            self.items[i].context = context;
        }
    }

    pub fn line_text(&self, line: &Line) -> String {
        let pieces: Vec<_> = line
            .pieces
            .iter()
            .map(|p| match p {
                Piece::Text(t) => t.clone(),
                Piece::Item(i) => self.items[*i].describe(),
            })
            .collect();
        pieces.join(" ")
    }

    /// The page as plain text, for reading rather than acting.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            if line.heading {
                out.push_str("# ");
            }
            let pieces: Vec<_> = line
                .pieces
                .iter()
                .map(|p| match p {
                    Piece::Text(t) => t.clone(),
                    Piece::Item(i) => match &self.items[*i] {
                        Item { name, value: Some(value), .. } => format!("{name}: {value}"),
                        Item { name, .. } => name.clone(),
                    },
                })
                .collect();
            out.push_str(&pieces.join(" "));
            out.push('\n');
        }
        out
    }

    /// One line as the reader model sees it: text, and everything usable
    /// marked by its number in `items`.
    fn reader_line(&self, line: &Line) -> String {
        let mut text = if line.heading { "# ".to_owned() } else { String::new() };
        for (n, piece) in line.pieces.iter().enumerate() {
            if n > 0 {
                text.push(' ');
            }
            match piece {
                Piece::Text(t) => text.push_str(&cut(t, 400)),
                Piece::Item(i) => text.push_str(&format!("[{i}] {}", self.items[*i].describe())),
            }
        }
        text
    }

    /// The page as the reader model sees it: lines in reading order. Blank lines
    /// are left out, and lines that follow one another with the same words are
    /// given once, with how many times they come, blank lines between them
    /// included.
    pub fn outline(&self) -> Vec<String> {
        let mut out = vec![];
        let mut below = false;
        // The last line kept, and how many in a row it stands for. It is written
        // once the next line is known not to be another copy of it.
        let mut kept: Option<(String, usize)> = None;
        let write = |out: &mut Vec<String>, kept: &mut Option<(String, usize)>| {
            if let Some((text, times)) = kept.take() {
                out.push(if times > 1 { format!("{text} (x{times})") } else { text });
            }
        };
        for line in &self.lines {
            let shown = !out.is_empty() || kept.is_some();
            let marker = if !below && !line.in_view && shown && self.scrolls {
                Some("--- not in the window right now ---")
            } else if below && line.in_view {
                Some("--- in the window ---")
            } else {
                None
            };
            if let Some(marker) = marker {
                write(&mut out, &mut kept);
                out.push(marker.to_owned());
            }
            below = !line.in_view;
            let text = self.reader_line(line);
            if text.trim().is_empty() {
                continue;
            }
            if let Some((_, times)) = kept.as_mut().filter(|(kept, _)| *kept == text) {
                *times += 1;
                continue;
            }
            write(&mut out, &mut kept);
            kept = Some((text, 1));
        }
        write(&mut out, &mut kept);
        out
    }
}

impl Page {
    /// What decides whether a page read again gives the same menu: its title,
    /// address and every line as the reader is given it, blank lines too and
    /// with nothing left out, each with whether it is in the window. Two
    /// captures that print the same here are taken to be the same page.
    pub fn fingerprint(&self) -> String {
        let mut out = format!("{}\n{}\n", self.title, self.url);
        for line in &self.lines {
            if !line.in_view {
                out.push('\u{1e}');
            }
            out.push_str(&self.reader_line(line));
            out.push('\n');
        }
        out
    }
}

impl Item {
    /// How this item differs from how it was: its value, state or choices, and
    /// not what is the same. If it was renamed, the whole is given.
    pub fn changed(&self, now: &Item) -> String {
        if self.role != now.role || self.name != now.name {
            return now.settled();
        }
        let mut out = format!("{} \"{}\"", now.role, now.name);
        if self.value != now.value {
            match &now.value {
                Some(value) => out.push_str(&format!(" = \"{value}\"")),
                None => out.push_str(" is cleared"),
            }
        }
        if self.states != now.states {
            match &now.states[..] {
                [] => out.push_str(" has no state now"),
                states => out.push_str(&format!(" ({})", states.join(", "))),
            }
        }
        if self.options != now.options {
            if now.options.is_empty() {
                out.push_str(" has no choices now");
            } else {
                out.push(' ');
                out.push_str(&list(&now.options));
            }
        }
        out
    }

    /// The description without what comes and goes by itself.
    pub fn settled(&self) -> String {
        let states = self.states.iter().copied().filter(|s| *s != "focused").collect();
        Item { states, ..self.clone() }.describe()
    }

    /// For example: `textbox "Email" = "a@b.c" (required)`.
    pub fn describe(&self) -> String {
        let mut out = format!("{} \"{}\"", self.role, self.name);
        if let Some(value) = &self.value {
            out.push_str(&format!(" = \"{value}\""));
        }
        if !self.states.is_empty() {
            out.push_str(&format!(" ({})", self.states.join(", ")));
        }
        if !self.options.is_empty() {
            out.push(' ');
            out.push_str(&list(&self.options));
        }
        out
    }
}

/// The choices of a drop-down, for example `[Small / Medium / and 2 more]`.
fn list(options: &[String]) -> String {
    let shown: Vec<_> = options.iter().take(12).map(|o| cut(o, 30)).collect();
    let more = options.len().saturating_sub(12);
    if more > 0 { format!("[{} / and {more} more]", shown.join(" / ")) } else { format!("[{}]", shown.join(" / ")) }
}

/// Collapses runs of white space, and drops characters that only confuse.
pub fn clean(text: &str) -> String {
    let visible: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{ad}'))
        .filter(|c| !matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{e0000}'..='\u{e007f}'))
        .collect();
    visible.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn cut(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

/// `cut`, but what is cut ends at a sentence or line's end, or at a word's end
/// when no sentence ends late enough. With neither in the last half, which is
/// usual for Chinese and Japanese, it is cut where `cut` would cut it.
pub fn cut_at_end(text: &str, limit: usize) -> String {
    let Some((at, _)) = text.char_indices().nth(limit) else {
        return text.to_owned();
    };
    let head = &text[..at];
    format!("{}…", head[..best_end(head, limit)].trim_end())
}

/// Where text longer than `limit` characters ends best once cut to `head`, its
/// first `limit` characters: after a sentence or line that ends in the last
/// half, else after a word that does, else at the limit, which can leave half
/// a word. The answer is a byte offset on a character's boundary.
pub fn best_end(head: &str, limit: usize) -> usize {
    let late = |at: usize| head[..at].chars().count() >= limit / 2;
    ["\n", ". "]
        .iter()
        .filter_map(|sep| head.rfind(sep).filter(|at| late(*at + sep.len() - 1)).map(|at| at + sep.len() - 1))
        .max()
        .or_else(|| head.rfind(' ').filter(|at| late(*at)))
        .unwrap_or(head.len())
}
