//! Tabs, debugger calls, and what the browser has told us about them.

use crate::link::{Event, Link};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, broadcast, mpsc};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Deserialize)]
pub struct Tab {
    pub tab: i64,
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct Dialog {
    pub kind: String,
    pub message: String,
}

/// A cross-site iframe. Chrome runs it in another process, with its own session.
#[derive(Clone, Debug)]
pub struct Frame {
    pub session: String,
    pub parent: Option<String>,
    pub frame_id: String,
}

#[derive(Default)]
struct TabState {
    prepared: bool,
    frames: Vec<Frame>,
    dialog: Option<Dialog>,
    loading: bool,
    /// Counts new documents and in-page address changes in the main frame.
    navigations: u64,
    main_frame: Option<String>,
}

#[derive(Default)]
struct State {
    tabs: HashMap<i64, TabState>,
    /// Tabs that pages opened since anyone last asked.
    opened: Vec<(i64, i64, String)>,
    /// Tabs taken away while in use, with the reason.
    lost: HashMap<i64, String>,
}

pub struct Browser {
    link: tokio::sync::Mutex<Option<Arc<Link>>>,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
    events: broadcast::Sender<Arc<Event>>,
    inbox: mpsc::UnboundedSender<Event>,
    /// Set for a remote session: which stretch of the agent's control this is for. The connection it was made
    /// with is then the only one it uses, since a new one would need the user's consent.
    epoch: Option<u64>,
}

impl Browser {
    pub fn new() -> Arc<Browser> {
        Browser::start(None, None)
    }

    /// A browser for one stretch of a remote agent's control. Its events are passed on with `hear`.
    pub fn remote(link: Arc<Link>, epoch: u64) -> Arc<Browser> {
        Browser::start(Some(link), Some(epoch))
    }

    pub fn hear(&self, event: Event) {
        let _ = self.inbox.send(event);
    }

    fn start(link: Option<Arc<Link>>, epoch: Option<u64>) -> Arc<Browser> {
        let (inbox, mut incoming) = mpsc::unbounded_channel();
        let browser = Arc::new(Browser {
            link: tokio::sync::Mutex::new(link),
            state: Default::default(),
            changed: Default::default(),
            events: broadcast::channel(1024).0,
            inbox,
            epoch,
        });
        let weak = Arc::downgrade(&browser);
        tokio::spawn(async move {
            while let Some(event) = incoming.recv().await {
                let Some(browser) = weak.upgrade() else { return };
                browser.note(&event);
                let _ = browser.events.send(Arc::new(event));
                browser.changed.notify_waiters();
            }
        });
        browser
    }

    async fn link(&self) -> Result<Arc<Link>> {
        let mut link = self.link.lock().await;
        if let Some(link) = link.as_ref().filter(|l| l.alive()) {
            return Ok(link.clone());
        }
        if self.epoch.is_some() {
            bail!("The remote session is over.");
        }
        self.state.lock().unwrap().tabs.clear();
        // Chrome restarts the extension's worker now and then. It reconnects
        // within a second or two, so give it that before giving up.
        let had_one = link.take().is_some();
        let deadline = Instant::now() + Duration::from_secs(if had_one { 5 } else { 2 });
        loop {
            match Link::connect(self.inbox.clone()).await {
                Ok(new) => return Ok(link.insert(Arc::new(new)).clone()),
                Err(e) if Instant::now() > deadline => return Err(e),
                Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
            }
        }
    }

    pub async fn ask<T: DeserializeOwned>(&self, mut request: Value) -> Result<T> {
        if let Some(epoch) = self.epoch {
            request["epoch"] = json!(epoch);
        }
        self.link().await?.call(request, CALL_TIMEOUT).await
    }

    // ---- tabs ----

    pub async fn tabs(&self) -> Result<Vec<Tab>> {
        self.ask(json!({ "op": "tabs_list" })).await
    }

    pub async fn open_tab(&self) -> Result<Tab> {
        self.ask(json!({ "op": "tab_open", "url": "about:blank" })).await
    }

    pub async fn show(&self, tab: i64) -> Result<Tab> {
        self.ask(json!({ "op": "tab_show", "tab": tab })).await
    }

    pub async fn close(&self, tab: i64) -> Result<()> {
        let _: Value = self.ask(json!({ "op": "tab_close", "tab": tab })).await?;
        self.state.lock().unwrap().tabs.remove(&tab);
        Ok(())
    }

    pub fn take_opened(&self, opener: i64) -> Vec<(i64, String)> {
        let mut state = self.state.lock().unwrap();
        let (mine, rest) = std::mem::take(&mut state.opened).into_iter().partition(|o| o.1 == opener);
        state.opened = rest;
        mine.into_iter().map(|(tab, _, url)| (tab, url)).collect()
    }

    // ---- debugger ----

    /// Sends one debugger command to a tab's main session, or to a frame's.
    pub async fn cdp<T: DeserializeOwned>(
        &self,
        tab: i64,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<T> {
        self.prepare(tab).await?;
        self.raw(tab, session, method, params).await
    }

    pub async fn run(&self, tab: i64, session: Option<&str>, method: &str, params: Value) -> Result<()> {
        self.cdp::<Value>(tab, session, method, params).await.map(drop)
    }

    async fn raw<T: DeserializeOwned>(
        &self,
        tab: i64,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<T> {
        let mut request = json!({ "op": "cdp", "tab": tab, "method": method, "params": params });
        if let Some(session) = session {
            request["session"] = json!(session);
        }
        let result = self.ask(request).await;
        if let (Err(_), Some(why)) = (&result, self.state.lock().unwrap().lost.get(&tab)) {
            bail!("Tab {tab} is no longer available: {why}.");
        }
        result
    }

    /// Turns on what the harness needs in a tab, the first time it is used.
    async fn prepare(&self, tab: i64) -> Result<()> {
        self.link().await?;
        if self.state.lock().unwrap().tabs.get(&tab).is_some_and(|t| t.prepared) {
            return Ok(());
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Tree {
            frame_tree: Node,
        }
        #[derive(Deserialize)]
        struct Node {
            frame: Id,
        }
        #[derive(Deserialize)]
        struct Id {
            id: String,
        }
        {
            let mut state = self.state.lock().unwrap();
            state.lost.remove(&tab);
            state.tabs.insert(tab, TabState { prepared: true, ..Default::default() });
        }
        let setup = async {
            let _: Value = self.raw(tab, None, "Page.enable", json!({})).await?;
            let tree: Tree = self.raw(tab, None, "Page.getFrameTree", json!({})).await?;
            // Pages then behave as if their window had the focus, even when it doesn't.
            let _: Value =
                self.raw(tab, None, "Emulation.setFocusEmulationEnabled", json!({ "enabled": true })).await?;
            self.follow_frames(tab, None).await?;
            anyhow::Ok(tree.frame_tree.frame.id)
        };
        match setup.await {
            Ok(id) => {
                self.with(tab, |t| t.main_frame = Some(id));
                Ok(())
            }
            Err(e) => {
                self.state.lock().unwrap().tabs.remove(&tab);
                Err(e).with_context(|| format!("could not take control of tab {tab}"))
            }
        }
    }

    async fn follow_frames(&self, tab: i64, session: Option<&str>) -> Result<()> {
        let params = json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true });
        self.raw::<Value>(tab, session, "Target.setAutoAttach", params).await.map(drop)
    }

    // ---- what the browser told us ----

    fn note(self: &Arc<Self>, event: &Event) {
        let mut state = self.state.lock().unwrap();
        match event.event.as_str() {
            "tab_opened" => state.opened.push((event.tab, event.opener.unwrap_or_default(), event.url.clone())),
            "tab_shared" => drop(state.lost.remove(&event.tab)),
            "tab_gone" => {
                state.tabs.remove(&event.tab);
                state.lost.insert(event.tab, "it was closed, or you stopped sharing it".into());
            }
            "detached" => {
                state.tabs.remove(&event.tab);
            }
            "cdp" => {
                let Some(tab) = state.tabs.get_mut(&event.tab) else { return };
                if let Some(frame) = tab.note(event) {
                    let (browser, id) = (self.clone(), event.tab);
                    tokio::spawn(async move { browser.follow_frames(id, Some(&frame)).await });
                }
            }
            _ => {}
        }
    }

    fn with<T: Default>(&self, tab: i64, f: impl FnOnce(&mut TabState) -> T) -> T {
        self.state.lock().unwrap().tabs.get_mut(&tab).map(f).unwrap_or_default()
    }

    pub fn events(&self) -> broadcast::Receiver<Arc<Event>> {
        self.events.subscribe()
    }

    pub fn dialog(&self, tab: i64) -> Option<Dialog> {
        self.with(tab, |t| t.dialog.clone())
    }

    pub fn navigations(&self, tab: i64) -> u64 {
        self.with(tab, |t| t.navigations)
    }

    pub fn frames(&self, tab: i64) -> Vec<Frame> {
        self.with(tab, |t| t.frames.clone())
    }

    pub fn main_frame(&self, tab: i64) -> Option<String> {
        self.with(tab, |t| t.main_frame.clone())
    }

    /// Runs `work`, but stops waiting if a dialog opens: a page with a dialog
    /// up answers nothing until the dialog is dealt with.
    pub async fn unless_dialog<T>(&self, tab: i64, work: impl Future<Output = Result<T>>) -> Result<Option<T>> {
        tokio::pin!(work);
        loop {
            let changed = self.changed.notified();
            if self.dialog(tab).is_some() {
                return Ok(None);
            }
            tokio::select! {
                result = &mut work => return result.map(Some),
                _ = changed => {}
            }
        }
    }

    /// Waits until the page has loaded and stopped changing, within reason.
    pub async fn settle(&self, tab: i64) -> Result<()> {
        self.settle_for(tab, Duration::from_millis(150)).await
    }

    /// The same, with a say in how long the page has to hold still.
    pub async fn settle_for(&self, tab: i64, quiet: Duration) -> Result<()> {
        let script = include_str!("js/quiet.js").replace("QUIET", &quiet.as_millis().to_string());
        let deadline = Instant::now() + Duration::from_secs(10);
        // A click that navigates takes a moment to say so.
        tokio::time::sleep(quiet / 3).await;
        while Instant::now() < deadline {
            let loading = async {
                while self.with(tab, |t| t.loading) && Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Ok(())
            };
            if self.unless_dialog(tab, loading).await?.is_none() {
                return Ok(());
            }
            let before = self.navigations(tab);
            let quiet = self.run(tab, None, "Runtime.evaluate", json!({ "expression": script, "awaitPromise": true }));
            match self.unless_dialog(tab, quiet).await {
                Ok(None) => return Ok(()),
                Ok(Some(())) if self.navigations(tab) == before && !self.with(tab, |t| t.loading) => {
                    return Ok(());
                }
                // The document was replaced under us, so wait for the new one.
                Ok(Some(())) => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        Ok(())
    }

    pub async fn navigate(&self, tab: i64, url: &str) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Outcome {
            error_text: Option<String>,
        }
        let outcome = self.cdp::<Outcome>(tab, None, "Page.navigate", json!({ "url": url }));
        if let Some(Outcome { error_text: Some(error) }) = self.unless_dialog(tab, outcome).await? {
            bail!("The page did not load ({error}).");
        }
        self.settle(tab).await
    }

    /// Moves through the tab's history: -1 is back, 1 is forward.
    pub async fn travel(&self, tab: i64, step: i64) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct History {
            current_index: i64,
            entries: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: i64,
        }
        let history: History = self.cdp(tab, None, "Page.getNavigationHistory", json!({})).await?;
        let entry = usize::try_from(history.current_index + step).ok().and_then(|i| history.entries.get(i));
        let Some(entry) = entry else { bail!("There is no page to go to in that direction.") };
        self.run(tab, None, "Page.navigateToHistoryEntry", json!({ "entryId": entry.id })).await?;
        self.settle(tab).await
    }

    pub async fn answer_dialog(&self, tab: i64, accept: bool, text: Option<&str>) -> Result<Dialog> {
        let dialog = self.dialog(tab).context("There is no dialog open in this tab.")?;
        let mut params = json!({ "accept": accept });
        if let Some(text) = text {
            params["promptText"] = json!(text);
        }
        self.run(tab, None, "Page.handleJavaScriptDialog", params).await?;
        self.with(tab, |t| t.dialog = None);
        Ok(dialog)
    }

    pub async fn eval<T: DeserializeOwned>(&self, tab: i64, expression: &str) -> Result<T> {
        let reply: Evaluated<T> =
            self.cdp(tab, None, "Runtime.evaluate", json!({ "expression": expression, "returnByValue": true })).await?;
        reply.into_value()
    }
}

/// What `Runtime.evaluate` and `Runtime.callFunctionOn` return.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evaluated<T> {
    result: Remote<T>,
    exception_details: Option<Value>,
}

#[derive(Deserialize)]
struct Remote<T> {
    value: Option<T>,
}

impl<T> Evaluated<T> {
    pub fn into_value(self) -> Result<T> {
        if let Some(details) = self.exception_details {
            let text = details["exception"]["description"].as_str().or(details["text"].as_str());
            bail!(
                "the page raised an error: {}",
                crate::snapshot::cut(text.unwrap_or("unknown").lines().next().unwrap_or("unknown"), 300)
            );
        }
        self.result.value.context("the page returned nothing")
    }
}

impl TabState {
    /// Returns the session of a frame that has just been attached.
    fn note(&mut self, event: &Event) -> Option<String> {
        let p = &event.params;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let main = event.session.is_none()
            && match event.method.as_str() {
                "Page.frameNavigated" => p["frame"]["parentId"].is_null(),
                _ => self.main_frame.as_deref().is_none_or(|id| p["frameId"] == id),
            };
        match event.method.as_str() {
            "Page.javascriptDialogOpening" => {
                self.dialog = Some(Dialog { kind: text(&p["type"]), message: text(&p["message"]) })
            }
            "Page.javascriptDialogClosed" => self.dialog = None,
            "Page.frameStartedLoading" | "Page.frameStartedNavigating" if main => self.loading = true,
            "Page.frameStoppedLoading" if main => self.loading = false,
            "Page.navigatedWithinDocument" if main => self.navigations += 1,
            "Page.frameNavigated" if main => {
                self.navigations += 1;
                self.main_frame = p["frame"]["id"].as_str().map(str::to_owned);
            }
            "Target.attachedToTarget" if p["targetInfo"]["type"] == "iframe" => {
                let session = text(&p["sessionId"]);
                self.frames.push(Frame {
                    session: session.clone(),
                    parent: event.session.clone(),
                    frame_id: text(&p["targetInfo"]["targetId"]),
                });
                return Some(session);
            }
            "Target.detachedFromTarget" => {
                self.frames.retain(|f| p["sessionId"] != f.session.as_str());
            }
            _ => {}
        }
        None
    }
}
