//! `pageboy connect`: lets an agent on a server use the browser on this computer.
//!
//! This program does the work of `pageboy mcp`, for tool calls that come in over
//! an SSH connection it makes itself. The extension holds who is in control. It
//! refuses requests from before control last changed hands, and it is asked again
//! before each answer leaves this computer.

use crate::{
    browser::Browser, config::Config, link::Link, mcp::render, proxy, session::Session, tools::REMOTE, tools::Tools,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io::Read,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{Mutex, mpsc},
    task::JoinHandle,
};

/// The version of what the two computers say to each other.
pub const WIRE: u64 = 1;
/// How often this computer says that it is still there.
pub const BEAT: Duration = Duration::from_secs(5);
/// The longest line taken from the server. Tool calls are short.
const LINE: u64 = 1 << 20;
/// The most calls that may wait for the one that runs.
const QUEUE: usize = 16;
const SOON: Duration = Duration::from_secs(5);

const HANDOFF: &str = "handoff_required: the user is in control of the browser, on their own computer. Nothing can be \
read or done until they hand control back there. A call that was under way may have been partly done, and is not done \
again. Tell the user, and check now and then with handoff_status.";
const REREAD: &str = "reread_required: control has changed hands, so the page may be another one now. Call menu or \
open first. Old menu numbers are gone.";
const BUSY: &str = "busy: too many calls are waiting already.";
const UNAVAILABLE: &str = "This tool is not available when the browser is on another computer.";
const CONTROL: &str = "agent_in_control: you are in control of the browser.";

/// Who is in control, as the extension last said.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Pending,
    Active,
    Paused,
}

#[derive(Debug, Deserialize)]
struct Request {
    id: Option<u64>,
    #[serde(default)]
    tool: String,
    #[serde(default)]
    args: Value,
    cancel: Option<u64>,
}

struct Call {
    id: u64,
    tool: String,
    args: Value,
}

struct Running {
    id: u64,
    task: JoinHandle<()>,
}

/// An answer that is ready, for the stretch of control in which it was asked for.
struct Done {
    id: u64,
    epoch: u64,
    tool: String,
    /// None if the extension did not let it go.
    result: Option<Value>,
}

/// One agent's session. All of it runs in one task, so nothing here happens at the same time as anything else.
struct Bridge {
    link: Arc<Link>,
    config: Config,
    code: String,
    phase: Phase,
    epoch: u64,
    browser: Option<Arc<Browser>>,
    tools: Option<Arc<Mutex<Tools>>>,
    last_number: u32,
    /// Control has come back, and the agent has not read a page since.
    reread: bool,
    running: Option<Running>,
    queue: VecDeque<Call>,
    done: mpsc::UnboundedSender<Done>,
    out: mpsc::UnboundedSender<Value>,
}

fn said(text: &str, error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": error })
}

impl Bridge {
    fn answer(&self, id: u64, result: Value) {
        let _ = self.out.send(json!({ "id": id, "result": result }));
    }

    fn status(&self) -> String {
        match self.phase {
            Phase::Pending => format!(
                "approval_required: the user has to allow this session in the browser on their own computer. Tell them \
                 its code, {}, and check now and then with handoff_status.",
                self.code
            ),
            Phase::Paused => HANDOFF.to_owned(),
            Phase::Active if self.reread => format!("{CONTROL} {REREAD}"),
            Phase::Active => CONTROL.to_owned(),
        }
    }

    async fn request(&mut self, request: Request) -> Result<()> {
        if let Some(id) = request.cancel {
            self.queue.retain(|c| c.id != id);
            if self.running.as_ref().is_some_and(|r| r.id == id) {
                self.abort().await;
                self.pump();
            }
            return Ok(());
        }
        let Some(id) = request.id else { return Ok(()) }; // from a newer version
        match request.tool.as_str() {
            "handoff_status" => self.answer(id, said(&self.status(), false)),
            "request_handoff" if self.phase == Phase::Active => {
                let ask = json!({ "op": "remote_handoff", "reason": request.args["reason"] });
                self.link.call::<Value>(ask, SOON).await?;
                self.answer(id, said(HANDOFF, false));
            }
            "request_handoff" => self.answer(id, said(&self.status(), false)),
            tool if !REMOTE.contains(&tool) => self.answer(id, said(UNAVAILABLE, true)),
            _ if self.phase != Phase::Active => self.answer(id, said(&self.status(), true)),
            _ if self.queue.len() >= QUEUE => self.answer(id, said(BUSY, true)),
            _ => {
                self.queue.push_back(Call { id, tool: request.tool, args: request.args });
                self.pump();
            }
        }
        Ok(())
    }

    /// Starts the next call, if none is running.
    fn pump(&mut self) {
        while self.running.is_none()
            && let Some(Call { id, tool, args }) = self.queue.pop_front()
        {
            let (Phase::Active, Some(tools)) = (self.phase, self.tools.clone()) else {
                self.answer(id, said(&self.status(), true));
                continue;
            };
            if self.reread && matches!(tool.as_str(), "act" | "motion" | "look") {
                self.answer(id, said(REREAD, true));
                continue;
            }
            let (link, epoch, done) = (self.link.clone(), self.epoch, self.done.clone());
            let task = tokio::spawn(async move {
                let args = if args.is_null() { json!({}) } else { args };
                let result = render(tools.lock().await.call(&tool, args).await);
                // The user may have taken over since the page was read. The extension knows, so it has the last word.
                let released = link.call::<Value>(json!({ "op": "release", "epoch": epoch }), SOON).await;
                let _ = done.send(Done { id, epoch, tool, result: released.is_ok().then_some(result) });
            });
            self.running = Some(Running { id, task });
        }
    }

    fn done(&mut self, Done { id, epoch, tool, result }: Done) {
        if self.running.as_ref().is_none_or(|r| r.id != id) {
            return; // it was stopped, and has been answered
        }
        self.running = None;
        let result = result.filter(|_| self.phase == Phase::Active && self.epoch == epoch);
        if let Some(result) = &result
            && matches!(tool.as_str(), "menu" | "open")
            && result["isError"] != true
        {
            self.reread = false;
        }
        self.answer(id, result.unwrap_or_else(|| said(HANDOFF, true)));
        self.pump();
    }

    /// Stops the call that is running, and returns once nothing of it is left.
    async fn abort(&mut self) -> Option<u64> {
        let Running { id, task } = self.running.take()?;
        task.abort();
        let _ = task.await;
        Some(id)
    }

    /// Stops everything, and gives what was waiting this answer.
    async fn stop(&mut self, answer: &str) {
        let ids: Vec<_> = self.abort().await.into_iter().chain(self.queue.drain(..).map(|c| c.id)).collect();
        for id in ids {
            self.answer(id, said(answer, true));
        }
        if let Some(tools) = self.tools.take() {
            self.last_number = tools.lock().await.last_number();
        }
        self.browser = None;
    }

    /// The extension says that control has changed hands.
    async fn turn(&mut self, phase: &str, epoch: u64) -> Result<()> {
        match phase {
            "paused" => {
                self.phase = Phase::Paused;
                self.epoch = epoch;
                self.stop(HANDOFF).await;
                self.link.call::<Value>(json!({ "op": "remote_stopped", "epoch": epoch }), SOON).await?;
            }
            "active" => {
                self.reread = self.phase == Phase::Paused;
                self.phase = Phase::Active;
                self.epoch = epoch;
                let browser = Browser::remote(self.link.clone(), epoch);
                let tools = Tools::with(self.config.clone(), browser.clone(), Session::after(self.last_number))?;
                self.tools = Some(Arc::new(Mutex::new(tools)));
                self.browser = Some(browser);
            }
            _ => bail!("The session was ended in the browser."),
        }
        Ok(())
    }
}

/// Reads one line of at most `LINE` bytes. None at the end.
async fn line(from: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<String>> {
    let mut held = vec![];
    from.take(LINE).read_until(b'\n', &mut held).await?;
    if held.pop() != Some(b'\n') {
        ensure!((held.len() as u64) < LINE - 1, "the server sent a line that is too long");
        return Ok(None);
    }
    Ok(Some(String::from_utf8(held).context("the server sent something that is not text")?))
}

/// What the server says about itself, made fit to be shown: it could say anything.
fn plain(text: &str) -> String {
    let shown = text.chars().filter(|c| c.is_ascii_graphic() || *c == ' ' || (c.is_alphanumeric() && !c.is_ascii()));
    let shown: Vec<_> = shown.collect();
    // The end of a path says more than its start.
    shown[shown.len().saturating_sub(120)..].iter().collect()
}

/// Four digits that the agent and the control page both show, so that the user can tell which agent it is.
fn code() -> Result<String> {
    let mut bytes = [0; 4];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:04}", u32::from_ne_bytes(bytes) % 10_000))
}

/// Both go into a command line, one here and one on the server.
fn check(server: &str, program: &str) -> Result<()> {
    let fine = |s: &str, more: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
    ensure!(
        !server.is_empty() && !server.starts_with('-') && fine(server, "@._-:[]%"),
        "\"{server}\" is not a server's name. Give it as you would to ssh; other settings go in ~/.ssh/config."
    );
    ensure!(
        !program.is_empty() && !program.starts_with('-') && fine(program, "/._-~+"),
        "\"{program}\" is not a path of letters, digits and / . _ - ~ +"
    );
    Ok(())
}

const SSH: &[&str] = &[
    "-T",
    "-e",
    "none",
    // A host whose key is not known, or has changed, is refused, whatever ~/.ssh/config says.
    "-oStrictHostKeyChecking=yes",
    // The server gets this one channel and nothing else of this computer.
    "-oClearAllForwardings=yes",
    "-oForwardAgent=no",
    "-oForwardX11=no",
    "-oTunnel=no",
    "-oPermitLocalCommand=no",
    "-oRemoteCommand=none",
    // A connection of its own, which ends with this program.
    "-oControlMaster=no",
    "-oControlPath=none",
    "-oServerAliveInterval=5",
    "-oServerAliveCountMax=3",
];

/// The user, host and port that ssh makes of the server's name.
async fn identity(server: &str) -> Result<String> {
    let out = Command::new("ssh").args(["-G", "--", server]).output().await.context("could not start ssh")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let of: HashMap<_, _> = text.lines().filter_map(|l| l.split_once(' ')).collect();
    let part = |name: &str| of.get(name).copied().unwrap_or("?");
    Ok(format!("{server} ({}@{}, port {})", part("user"), part("hostname"), part("port")))
}

pub async fn connect(server: &str, program: &str) -> Result<()> {
    check(server, program)?;
    let config = Config::load()?;
    drop(Tools::new(config.clone())?); // wrong model settings are told now, rather than to the agent
    let (events, incoming) = mpsc::unbounded_channel();
    let link = Arc::new(Link::connect(events).await?);
    ensure!(
        link.remote_ready,
        "The extension or the program Chrome started is older than this one. Reload the extension in \
         chrome://extensions, then try again."
    );
    let host = identity(server).await?;
    println!("Connecting to {host} ...");
    let mut ssh = Command::new("ssh")
        .args(SSH)
        .args(["--", server, &format!("{program} remote-listen")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("could not start ssh")?;
    let to = ssh.stdin.take().context("ssh has an input")?;
    let from = BufReader::new(ssh.stdout.take().context("ssh has an output")?);
    let served = tokio::select! {
        r = serve(link, incoming, config, &host, from, to) => r,
        r = tokio::signal::ctrl_c() => { r?; println!(); Ok(()) }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), ssh.wait()).await;
    println!("Disconnected. Run this again for a new session.");
    served
}

async fn serve(
    link: Arc<Link>,
    mut events: mpsc::UnboundedReceiver<crate::link::Event>,
    config: Config,
    host: &str,
    mut from: impl AsyncBufRead + Unpin + Send + 'static,
    mut to: impl AsyncWriteExt + Unpin + Send + 'static,
) -> Result<()> {
    // Anything a login script prints comes before this line, and is passed over.
    let greeting = async {
        for _ in 0..100 {
            let text = line(&mut from).await?.context(
                "The server ended the connection. Is pageboy installed there? If it isn't on the PATH, give --program.",
            )?;
            if let Ok(greeting) = serde_json::from_str::<Value>(&text)
                && greeting["listening"].is_u64()
            {
                ensure!(greeting["listening"] == WIRE, "The server's pageboy is another version. Update both.");
                return Ok(());
            }
        }
        bail!("The server answered with something else than pageboy.")
    };
    greeting.await?;

    let (out, mut outbox) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut beat = tokio::time::interval(BEAT);
        loop {
            let message = tokio::select! {
                message = outbox.recv() => match message { Some(m) => m, None => return },
                _ = beat.tick() => json!({ "beat": true }),
            };
            if to.write_all(format!("{message}\n").as_bytes()).await.is_err() || to.flush().await.is_err() {
                return;
            }
        }
    });
    let (heard, mut lines) = mpsc::channel(QUEUE);
    let reader = tokio::spawn(async move {
        loop {
            let next = line(&mut from).await;
            let last = !matches!(next, Ok(Some(_)));
            if heard.send(next).await.is_err() || last {
                return;
            }
        }
    });
    println!("Connected. Waiting for an agent there to use Pageboy (`pageboy mcp --remote`). Ctrl+C disconnects.");
    let result = session(link, &mut events, config, host, &mut lines, out).await;
    reader.abort();
    // The last answers go out, unless the server does not take them.
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

type Heard = mpsc::Receiver<Result<Option<String>>>;

async fn session(
    link: Arc<Link>,
    events: &mut mpsc::UnboundedReceiver<crate::link::Event>,
    config: Config,
    host: &str,
    lines: &mut Heard,
    out: mpsc::UnboundedSender<Value>,
) -> Result<()> {
    const GONE: &str = "The server ended the connection.";
    const CLOSED: &str = "The connection to the browser has closed.";
    let first = loop {
        tokio::select! {
            line = lines.recv() => break line.context(GONE)??.context(GONE)?,
            event = events.recv() => drop(event.context(CLOSED)?),
        }
    };
    let hello: Value = serde_json::from_str(&first).context("the agent's first message can't be read")?;
    ensure!(hello["hello"] == WIRE, "The agent's pageboy is another version. Update both.");
    let code = code()?;
    let label = plain(hello["folder"].as_str().unwrap_or_default());
    let start = json!({ "op": "remote_start", "host": host, "label": label, "code": code });
    link.call::<Value>(start, SOON).await?;
    println!("An agent wants to use this browser. Its code is {code}. Allow it in the window Chrome has opened.");

    let (done, mut finished) = mpsc::unbounded_channel();
    let mut bridge = Bridge {
        link,
        config,
        code,
        phase: Phase::Pending,
        epoch: 0,
        browser: None,
        tools: None,
        last_number: 0,
        reread: false,
        running: None,
        queue: VecDeque::new(),
        done,
        out,
    };
    let result = async {
        loop {
            tokio::select! {
                // Control changing hands comes before anything else that is waiting.
                biased;
                event = events.recv() => {
                    let event = event.context(CLOSED)?;
                    if event.event == "remote" {
                        bridge.turn(&event.phase, event.epoch).await?;
                    } else if let Some(browser) = &bridge.browser {
                        browser.hear(event);
                    }
                }
                Some(done) = finished.recv() => bridge.done(done),
                line = lines.recv() => match line.context(GONE)?? {
                    Some(line) => {
                        bridge.request(serde_json::from_str(&line).context("the agent sent a message that can't be read")?).await?
                    }
                    None => bail!("The agent's session on the server has ended."),
                },
            }
        }
    }
    .await;
    bridge.stop(proxy::DISCONNECTED).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::Lines,
        net::{
            UnixStream,
            unix::{OwnedReadHalf, OwnedWriteHalf},
        },
    };

    /// The other two ends: the extension, which each test plays by hand, and the agent on the server.
    struct Ends {
        requests: Lines<BufReader<OwnedReadHalf>>,
        replies: OwnedWriteHalf,
        agent: mpsc::Sender<Result<Option<String>>>,
        answers: mpsc::UnboundedReceiver<Value>,
        session: JoinHandle<Result<()>>,
    }

    impl Ends {
        async fn start() -> Ends {
            let (here, there) = UnixStream::pair().unwrap();
            let (read, mut replies) = there.into_split();
            let mut requests = BufReader::new(read).lines();
            replies.write_all(b"{\"welcome\":\"c1\",\"remote\":1}\n").await.unwrap();
            let (events, mut incoming) = mpsc::unbounded_channel();
            let link = tokio::spawn(Link::start(here, events));
            let hello: Value = serde_json::from_str(&requests.next_line().await.unwrap().unwrap()).unwrap();
            let ok = json!({ "id": hello["id"], "ok": { "protocol": 1, "remote": 1 } });
            replies.write_all(format!("{ok}\n").as_bytes()).await.unwrap();
            let link = Arc::new(link.await.unwrap().unwrap());
            assert!(link.remote_ready);
            let (agent, mut lines) = mpsc::channel(QUEUE);
            let (out, answers) = mpsc::unbounded_channel();
            let session =
                tokio::spawn(
                    async move { session(link, &mut incoming, Config::default(), "dev", &mut lines, out).await },
                );
            let mut ends = Ends { requests, replies, agent, answers, session };
            ends.says(json!({ "hello": WIRE, "folder": "/work/\u{202e}shop" })).await;
            let start = ends.asked("remote_start").await;
            assert_eq!(start["label"], "/work/shop", "a character that turns text around was shown");
            assert_eq!(start["code"].as_str().unwrap().len(), 4);
            ends.reply(&start, json!({})).await;
            ends
        }

        async fn says(&self, message: Value) {
            self.agent.send(Ok(Some(message.to_string()))).await.unwrap();
        }

        async fn calls(&self, id: u64, tool: &str, args: Value) {
            self.says(json!({ "id": id, "tool": tool, "args": args })).await;
        }

        /// The next request to the extension, which must be this one.
        async fn asked(&mut self, op: &str) -> Value {
            let line = tokio::time::timeout(SOON, self.requests.next_line()).await.expect(op).unwrap().unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["op"], op, "{request}");
            request
        }

        async fn reply(&mut self, to: &Value, ok: Value) {
            self.send(json!({ "id": to["id"], "ok": ok })).await;
        }

        async fn send(&mut self, message: Value) {
            self.replies.write_all(format!("{message}\n").as_bytes()).await.unwrap();
        }

        async fn turn(&mut self, phase: &str, epoch: u64) {
            self.send(json!({ "event": "remote", "phase": phase, "epoch": epoch })).await;
            if phase == "paused" {
                let stopped = self.asked("remote_stopped").await;
                assert_eq!(stopped["epoch"], epoch);
                self.reply(&stopped, json!({})).await;
            }
        }

        async fn answer(&mut self, id: u64) -> String {
            let answer = tokio::time::timeout(SOON, self.answers.recv()).await.expect("an answer").unwrap();
            assert_eq!(answer["id"], id, "{answer}");
            answer["result"]["content"][0]["text"].as_str().unwrap().to_owned()
        }

        /// Goes on until the bridge has worked through all that was sent before.
        async fn settled(&mut self, id: u64) -> String {
            self.calls(id, "handoff_status", json!({})).await;
            self.answer(id).await
        }
    }

    fn tabs(title: &str) -> Value {
        json!([{ "tab": 7, "title": title, "url": "https://shop.example/", "active": true }])
    }

    #[tokio::test]
    async fn nothing_is_done_before_the_user_allows_it() {
        let mut ends = Ends::start().await;
        ends.calls(1, "tabs", json!({})).await;
        assert!(ends.answer(1).await.starts_with("approval_required"));
        ends.calls(2, "request_handoff", json!({})).await;
        assert!(ends.answer(2).await.starts_with("approval_required"));
        // Neither reached the extension: the next thing it is asked comes after consent, with the number for it.
        ends.turn("active", 1).await;
        while !ends.settled(3).await.starts_with("agent_in_control") {}
        ends.calls(4, "tabs", json!({})).await;
        let list = ends.asked("tabs_list").await;
        assert_eq!(list["epoch"], 1);
        ends.reply(&list, tabs("Cart")).await;
        let release = ends.asked("release").await;
        assert_eq!(release["epoch"], 1);
        ends.reply(&release, json!({})).await;
        assert!(ends.answer(4).await.contains("Cart"));
    }

    async fn active() -> Ends {
        let mut ends = Ends::start().await;
        ends.turn("active", 1).await;
        while !ends.settled(0).await.starts_with("agent_in_control") {}
        ends
    }

    #[tokio::test]
    async fn a_reply_that_comes_after_the_user_took_over_is_dropped() {
        let mut ends = active().await;
        ends.calls(1, "tabs", json!({})).await;
        ends.calls(2, "tabs", json!({})).await; // waits for the first
        let late = ends.asked("tabs_list").await;
        ends.turn("paused", 2).await;
        ends.reply(&late, tabs("SECRET")).await;
        for id in [1, 2] {
            assert_eq!(ends.answer(id).await, HANDOFF);
        }
        // The one that waited was never started, and nothing starts now.
        ends.calls(3, "open", json!({ "url": "shop.example", "goal": "x" })).await;
        assert_eq!(ends.answer(3).await, HANDOFF);
        assert_eq!(ends.settled(4).await, HANDOFF);
        ends.turn("active", 3).await;
        while !ends.settled(5).await.starts_with("agent_in_control") {}
        // The agent has to read the page again first, and nothing from before is done after all.
        for tool in ["act", "motion", "look"] {
            ends.calls(6, tool, json!({ "steps": [{ "pick": 1 }] })).await;
            assert_eq!(ends.answer(6).await, REREAD);
        }
        ends.calls(7, "tabs", json!({})).await;
        assert_eq!(ends.asked("tabs_list").await["epoch"], 3);
    }

    #[tokio::test]
    async fn an_answer_the_extension_does_not_release_stays_here() {
        let mut ends = active().await;
        ends.calls(1, "tabs", json!({})).await;
        let list = ends.asked("tabs_list").await;
        ends.reply(&list, tabs("SECRET")).await;
        // The user takes over just now, and this program has not heard of it yet.
        let release = ends.asked("release").await;
        ends.send(json!({ "id": release["id"], "error": "handoff_required" })).await;
        assert_eq!(ends.answer(1).await, HANDOFF);
    }

    #[tokio::test]
    async fn the_agent_can_ask_for_a_handoff_and_not_for_control() {
        let mut ends = active().await;
        ends.calls(1, "request_handoff", json!({ "reason": "login" })).await;
        let ask = ends.asked("remote_handoff").await;
        assert_eq!(ask["reason"], "login");
        ends.reply(&ask, json!({})).await;
        ends.turn("paused", 2).await;
        assert_eq!(ends.answer(1).await, HANDOFF);
        // Whatever it calls, the extension is not asked anything until the user hands back.
        for tool in
            ["request_handoff", "resume", "grant", "remote_start", "release", "tabs", "js", "upload", "download"]
        {
            ends.calls(2, tool, json!({ "epoch": 3, "phase": "active" })).await;
            let said = ends.answer(2).await;
            assert!(said == HANDOFF || said == UNAVAILABLE, "{tool}: {said}");
        }
        assert!(ends.requests.next_line().now_or_never().is_none(), "the extension was asked for something");
    }

    #[tokio::test]
    async fn a_cancelled_call_is_stopped_and_the_next_one_runs() {
        let mut ends = active().await;
        ends.calls(1, "tabs", json!({})).await;
        ends.calls(2, "tabs", json!({})).await;
        ends.asked("tabs_list").await;
        ends.says(json!({ "cancel": 1 })).await;
        let second = ends.asked("tabs_list").await;
        ends.reply(&second, tabs("Two")).await;
        let release = ends.asked("release").await;
        ends.reply(&release, json!({})).await;
        assert!(ends.answer(2).await.contains("Two"));
    }

    #[tokio::test]
    async fn a_session_that_ends_is_not_taken_up_again() {
        // Ended in the browser, by a lost browser, and by the server.
        for how in 0..3 {
            let mut ends = active().await;
            ends.calls(1, "tabs", json!({})).await;
            ends.asked("tabs_list").await;
            match how {
                0 => ends.turn("ended", 1).await,
                1 => ends.replies.shutdown().await.unwrap(),
                _ => ends.agent.send(Ok(None)).await.unwrap(),
            }
            assert_eq!(ends.answer(1).await, proxy::DISCONNECTED);
            assert!(ends.session.await.unwrap().is_err());
            assert!(ends.answers.recv().await.is_none());
        }
    }

    #[tokio::test]
    async fn too_many_calls_are_refused() {
        let mut ends = active().await;
        for id in 1..=QUEUE as u64 + 2 {
            ends.calls(id, "tabs", json!({})).await;
        }
        assert_eq!(ends.answer(QUEUE as u64 + 2).await, BUSY);
    }

    trait NowOrNever: Future + Sized {
        fn now_or_never(self) -> Option<Self::Output> {
            let mut pinned = std::pin::pin!(self);
            match pinned.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
                std::task::Poll::Ready(out) => Some(out),
                std::task::Poll::Pending => None,
            }
        }
    }
    impl<F: Future> NowOrNever for F {}

    #[tokio::test]
    async fn lines_from_the_server_are_limited() {
        assert_eq!(line(&mut &b"one\ntwo"[..]).await.unwrap().unwrap(), "one");
        assert!(line(&mut &b""[..]).await.unwrap().is_none());
        assert!(line(&mut &b"cut off"[..]).await.unwrap().is_none());
        let long = vec![b'x'; LINE as usize + 5];
        assert!(line(&mut &long[..]).await.is_err());
        assert!(line(&mut &b"\xff\n"[..]).await.is_err());
    }

    #[test]
    fn a_server_name_can_not_be_an_option_or_a_command() {
        for good in ["dev", "me@dev.example", "me@[::1]", "10.0.0.2"] {
            assert!(check(good, "~/.cargo/bin/pageboy").is_ok(), "{good}");
        }
        for bad in ["", "-oProxyCommand=x", "dev;ls", "dev x", "$(x)", "ssh://dev/`x`"] {
            assert!(check(bad, "pageboy").is_err(), "{bad}");
        }
        for bad in ["", "-x", "pageboy; ls", "a b", "$HOME/x", "`x`", "a'b"] {
            assert!(check("dev", bad).is_err(), "{bad}");
        }
    }
}
