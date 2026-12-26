//! Drives a real browser with the real extension, over MCP, the way an agent does.
//!
//! Needs Chrome for Testing or Chromium, as ordinary Chrome no longer loads
//! extensions from the command line:
//!
//!     PAGEBOY_TEST_CHROME=/path/to/chrome cargo test -- --ignored
//!
//! The reader and vision models are stand-ins that follow fixed rules.

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const PAGEBOY: &str = env!("CARGO_BIN_EXE_pageboy");

// ---- pages and stand-in models --------------------------------------------

fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || answer(stream));
        }
    });
    port
}

fn answer(mut stream: TcpStream) -> Option<()> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let mut length = 0;
    let mut cookie = String::new();
    let mut origin = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        if line.trim().is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().ok()?;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("origin:") {
            origin = v.trim().to_owned();
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("cookie:") {
            cookie = v.trim().to_owned();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let path = first.split(' ').nth(1)?;
    // Files for `download` to fetch: one needs the cookie that login.html sets.
    let mut extra_headers = String::new();
    let (status, kind, out) = if path == "/login.html" {
        extra_headers.push_str("Set-Cookie: pageboy=let-in; Path=/\r\n");
        (
            "200 OK",
            "text/html; charset=utf-8",
            fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pages/login.html")).ok()?,
        )
    } else if path.starts_with("/files/") {
        if path == "/files/away" {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{}/files/report.txt\r\nContent-Length: 0\r\n\
                 Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Credentials: true\r\nConnection: close\r\n\r\n",
                stream.local_addr().ok()?.port()
            );
            return stream.write_all(head.as_bytes()).ok();
        }
        let known = path == "/files/report.txt" || path == "/files/big.bin" || path == "/files/stream.bin";
        if !known {
            ("404 Not Found", "text/plain", b"no such file".to_vec())
        } else if !cookie.contains("pageboy=let-in") {
            ("403 Forbidden", "text/plain", b"sign in first".to_vec())
        } else {
            let big = path.ends_with("big.bin") || path.ends_with("stream.bin");
            extra_headers.push_str("Content-Disposition: attachment; filename=\"Report.txt\"\r\n");
            // Let a fetch that was sent on from another site be read, as a file server often does.
            if !origin.is_empty() {
                extra_headers.push_str(&format!("Access-Control-Allow-Origin: {origin}\r\n"));
                extra_headers.push_str("Access-Control-Allow-Credentials: true\r\n");
            }
            ("200 OK", "application/octet-stream", if big { vec![b'x'; 2 << 20] } else { REPORT.to_vec() })
        }
    } else if path.ends_with("/chat/completions") || path.ends_with("/v1/messages") {
        let request: Value = serde_json::from_slice(&body).ok()?;
        ASKED.lock().unwrap().push(request.to_string());
        if request["model"] == "slow" {
            thread::sleep(Duration::from_millis(1500));
        }
        let (status, text) = stand_in(&request);
        let reply = if path.ends_with("/v1/messages") {
            json!({ "content": [{ "type": "thinking", "thinking": "hm" }, { "type": "text", "text": text }] })
        } else {
            json!({ "choices": [{ "message": { "content": text } }] })
        };
        (status, "application/json", reply.to_string().into_bytes())
    } else if path.ends_with(".json") {
        // The way a JSON API answers, which Chrome shows in its JSON view.
        (
            "200 OK",
            "application/json",
            fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pages/data.json")).ok()?,
        )
    } else {
        let name = path.trim_start_matches('/').split(['?', '#']).next()?;
        match fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pages").join(name)) {
            Ok(bytes) => ("200 OK", "text/html; charset=utf-8", bytes),
            Err(_) => ("404 Not Found", "text/plain", b"no such page".to_vec()),
        }
    };
    // `stream.bin` comes with no length, in parts, as a large download often does.
    let length = if path == "/files/stream.bin" { String::new() } else { format!("Content-Length: {}\r\n", out.len()) };
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{length}{extra_headers}Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(&out).ok()
}

/// Every request a stand-in model was sent.
static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 1 once the reader stand-in called `flaky` has been asked a question: its first answer is empty.
static FLAKY: AtomicU32 = AtomicU32::new(0);

/// Picks lines that share a word with the goal, with the slips real models make.
fn stand_in(request: &Value) -> (&'static str, String) {
    let last = request["messages"].as_array().and_then(|m| m.last()).cloned().unwrap_or_default();
    let blocks = last["content"].as_array().cloned().unwrap_or_default();
    let pictures = blocks.iter().filter(|b| b["type"] != "text").count();
    if pictures > 0 {
        return ("200 OK", format!("The stand-in saw {pictures} picture."));
    }
    let text = last["content"].as_str().or(blocks.first().and_then(|b| b["text"].as_str())).unwrap_or_default();
    match request["model"].as_str() {
        Some("prose") => return ("200 OK", "Sure! You should click the big button.".into()),
        Some("down") => return ("503 Service Unavailable", "busy".into()),
        // It answers the first question with nothing, as a server on a self-hosted model sometimes does.
        Some("flaky") if text.contains("Question:") && FLAKY.swap(1, Ordering::Relaxed) == 0 => {
            return ("200 OK", String::new());
        }
        _ => {}
    }
    if text.contains("Question:") {
        let total = text.lines().find(|l| l.contains("Total")).unwrap_or("nothing");
        return ("200 OK", format!("It says: {total}"));
    }
    let ask = text.split("</page>").nth(1).unwrap_or_default();
    let wanted = ask.split("for this: ").nth(1).or(ask.split("goal: ").nth(1)).unwrap_or_default();
    let wanted: Vec<_> =
        wanted.lines().next().unwrap_or_default().split(' ').filter(|w| w.len() > 3).map(str::to_lowercase).collect();
    let mut picks = vec![json!({ "id": 9999, "note": "not on the page" })];
    for part in text.split("</page>").next().unwrap_or_default().split('[').skip(1) {
        if let Some((id, rest)) = part.split_once("] ")
            && let Ok(id) = id.parse::<u32>()
            && wanted.iter().any(|w| rest.to_lowercase().contains(w))
        {
            picks.push(json!({ "id": id, "note": "" }));
        }
    }
    let answer = json!({ "summary": "Read by the stand-in.", "picks": picks, "missing": "" });
    ("200 OK", format!("<think>maybe {{this}}</think>\n```json\n{answer}\n```"))
}

const REPORT: &[u8] = b"Quarterly report, only for a tab that is signed in.\n";

/// The end of the browser's error output, to say why it never started the native program.
fn tail(text: &str) -> String {
    const LINES: usize = 20;
    const CHARS: usize = 4000;
    let lines: Vec<&str> = text.lines().collect();
    let last = lines[lines.len().saturating_sub(LINES)..].join("\n");
    let chars: Vec<char> = last.chars().collect();
    let end: String = chars[chars.len().saturating_sub(CHARS)..].iter().collect();
    if end.trim().is_empty() { "(the browser wrote nothing to its error output)".to_owned() } else { end }
}

// ---- the browser and the agent's end ---------------------------------------

struct World {
    home: PathBuf,
    chrome: Child,
    port: u16,
    user: Option<User>,
}

impl World {
    fn new(config: &str) -> World {
        World::start(config, false)
    }

    /// With `piped`, Chrome also takes orders from a `User`, over two named pipes in the test's folder.
    fn start(config: &str, piped: bool) -> World {
        let chrome = std::env::var("PAGEBOY_TEST_CHROME").expect("PAGEBOY_TEST_CHROME names the browser to test with");
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("pageboy-test-{}-{n}", std::process::id()));
        let profile = home.join("profile");
        fs::create_dir_all(&profile).unwrap();
        let port = serve();
        // Chrome starts the native program from the test's own folder. Started from a folder under Documents, macOS
        // has been seen to hold it at its first file read.
        fs::copy(PAGEBOY, home.join("pageboy")).unwrap();
        let config = config.replace("PORT", &port.to_string()).replace("HOME", &home.to_string_lossy());
        fs::write(home.join("config.toml"), &config).unwrap();
        let installed = Command::new(home.join("pageboy"))
            .args(["install", "--profile"])
            .arg(&profile)
            .env("PAGEBOY_HOME", &home)
            .stdout(Stdio::null())
            .status();
        assert!(installed.unwrap().success());

        let log_path = home.join("chrome.log");
        let log = fs::File::create(&log_path).unwrap();
        let mut command = Command::new(if piped { "sh" } else { &chrome });
        if piped {
            let pipes = [home.join("to-chrome"), home.join("from-chrome")];
            assert!(Command::new("mkfifo").args(&pipes).status().unwrap().success());
            command.args(["-c", r#"to=$1 from=$2; shift 2; exec "$@" 3<"$to" 4>"$from""#, "sh"]).args(&pipes);
            command.arg(&chrome).arg("--remote-debugging-pipe");
        }
        command
            .args(["--no-first-run", "--no-default-browser-check", "--no-proxy-server"])
            .args(["--disable-background-networking", "--disable-component-update", "--window-size=1200,900"])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg(format!("--load-extension={}/extension", env!("CARGO_MANIFEST_DIR")))
            // No window unless `PAGEBOY_TEST_CHROME_ARGS=--headed` asks for one, as someone may be using this computer.
            .args(match std::env::var("PAGEBOY_TEST_CHROME_ARGS").as_deref() {
                Ok("--headed") => vec![],
                // Other flags keep the default, unless they say how the window is shown.
                Ok(args) if args.split_whitespace().any(|f| f.starts_with("--headless")) => {
                    args.split_whitespace().map(str::to_owned).collect()
                }
                Ok(args) => args.split_whitespace().chain(["--headless=new"]).map(str::to_owned).collect(),
                Err(_) => vec!["--headless=new".to_owned()],
            })
            .arg("about:blank")
            .env("PAGEBOY_HOME", &home)
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .process_group(0);
        let mut chrome = command.spawn().unwrap();
        let user = piped.then(|| User::new(&home));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if fs::read_dir(home.join("run")).map_or(0, |d| d.count()) > 0 {
                break;
            }
            if let Some(status) = chrome.try_wait().unwrap() {
                let log = fs::read_to_string(&log_path).unwrap_or_default();
                let _ = fs::remove_dir_all(&home);
                panic!(
                    "the browser stopped before the extension started the native program ({status}); error output:\n{}",
                    tail(&log)
                );
            }
            if Instant::now() >= deadline {
                let _ = Command::new("kill").args(["-TERM", "--", &format!("-{}", chrome.id())]).status();
                let _ = chrome.wait();
                let log = fs::read_to_string(&log_path).unwrap_or_default();
                let _ = fs::remove_dir_all(&home);
                panic!("the extension never started the native program; error output:\n{}", tail(&log));
            }
            thread::sleep(Duration::from_millis(50));
        }
        World { home, chrome, port, user }
    }

    fn agent(&self) -> Agent {
        self.agent_in(&self.home, &["mcp"])
    }

    /// An agent on the server, which has a home of its own.
    fn far_agent(&self) -> Agent {
        self.agent_in(&self.home.join("server"), &["mcp", "--remote"])
    }

    fn agent_in(&self, home: &Path, args: &[&str]) -> Agent {
        let mut process = Command::new(self.home.join("pageboy"))
            .args(args)
            .env("PAGEBOY_HOME", home)
            .env("NO_PROXY", "*")
            .env("TEST_KEY", "k")
            // Search asks this page of ours, never Google.
            .env("PAGEBOY_SEARCH_URL", format!("http://127.0.0.1:{}/ai.html?q={{q}}", self.port))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = process.stdin.take().unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let mut agent = Agent { process, input, output, next: 0, told: String::new() };
        let hello = agent.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
        assert_eq!(hello["serverInfo"]["name"], "pageboy");
        agent
    }

    fn url(&self, page: &str) -> String {
        format!("http://127.0.0.1:{}/{page}", self.port)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // The whole group, as Chrome is many processes.
        let _ = Command::new("kill").args(["-TERM", "--", &format!("-{}", self.chrome.id())]).status();
        let _ = self.chrome.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}

struct Agent {
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
    /// All that it was ever answered.
    told: String,
}

impl Agent {
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.ask(method, params);
        self.answer()
    }

    fn ask(&mut self, method: &str, params: Value) {
        self.next += 1;
        let request = json!({ "jsonrpc": "2.0", "id": self.next, "method": method, "params": params });
        writeln!(self.input, "{request}").unwrap();
    }

    fn answer(&mut self) -> Value {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        self.told.push_str(&line);
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], self.next, "{reply}");
        reply["result"].clone()
    }

    fn raw(&mut self, tool: &str, args: Value) -> Value {
        self.request("tools/call", json!({ "name": tool, "arguments": args }))
    }

    fn call(&mut self, tool: &str, args: Value) -> String {
        let result = self.raw(tool, args);
        let text = text_of(&result);
        assert_ne!(result["isError"], true, "{tool} failed: {text}");
        println!("--- {tool}\n{text}");
        text
    }

    fn fails(&mut self, tool: &str, args: Value) -> String {
        let result = self.raw(tool, args);
        let text = text_of(&result);
        assert_eq!(result["isError"], true, "{tool} should have failed: {text}");
        text
    }

    /// The number a menu gives to the first entry that contains `what`.
    fn find(&mut self, what: &str) -> u32 {
        let menu = self.call("menu", json!({ "look_for": what }));
        number(&menu, what)
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn text_of(result: &Value) -> String {
    let texts = result["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str());
    texts.collect::<Vec<_>>().join("\n")
}

fn number(menu: &str, what: &str) -> u32 {
    let line = menu.lines().find(|l| l.contains(what) && l.starts_with(|c: char| c.is_ascii_digit()));
    let line = line.unwrap_or_else(|| panic!("no entry with {what} in:\n{menu}"));
    line.split(' ').next().unwrap().parse().unwrap()
}

macro_rules! assert_has {
    ($text:expr, $($part:expr),+ $(,)?) => {{
        let text = &$text;
        $(assert!(text.contains($part), "expected {:?} in:\n{text}", $part);)+
    }};
}

const READER: &str =
    "[reader]\nbase_url = \"http://127.0.0.1:PORT/v1\"\nmodel = \"good\"\napi_key_env = \"TEST_KEY\"\n";

// ---- tests -----------------------------------------------------------------

#[test]
#[ignore = "needs a browser"]
fn shopping() {
    let world = World::new("");
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "take the red mug out" }));
    assert_has!(menu, "Mug Shop", "(in: Red mug", "Add gift wrap", "[Small / Medium / Large]", "open-cart");
    assert!(!menu.contains("closed drawer") && !menu.contains("Not displayed"), "{menu}");

    // Three buttons have the same name. The right one goes, and its number with it.
    let remove = number(&menu, "(in: Red mug");
    assert_has!(agent.call("act", json!({ "steps": [{ "pick": remove }] })), "Total: $28.00", "still work");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": remove }] })), "no longer on the page");
    assert_has!(agent.call("read", json!({})), "Blue mug", "Green mug");

    let size = number(&menu, "\"Size\"");
    assert_has!(agent.call("act", json!({ "steps": [{ "pick": size, "text": "large" }] })), "Size L");
    let refused = agent.fails("act", json!({ "steps": [{ "pick": size, "do": "select", "text": "Huge" }] }));
    assert_has!(refused, "Small / Medium / Large");
    let later = agent.find("Pay later");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": later }] })), "disabled");

    // A dialog blocks the page until it's answered.
    let empty = number(&menu, "Empty cart");
    assert_has!(agent.call("act", json!({ "steps": [{ "pick": empty }] })), "confirm dialog", "Empty the whole cart?");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": size }] })), "confirm dialog");
    let kept = agent.call("act", json!({ "steps": [{ "do": "dialog", "text": "dismiss" }] }));
    assert_has!(kept, "Kept the cart");

    // Something covered isn't clicked through whatever covers it.
    let subscribe = agent.find("Subscribe");
    let opened = agent.call("act", json!({ "steps": [{ "pick": subscribe }] }));
    let checkout = number(&menu, "Checkout");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": checkout }] })), "covered by div#modal");
    agent.call("act", json!({ "steps": [{ "pick": number(&opened, "No thanks") }] }));
    let next = agent.call("act", json!({ "steps": [{ "pick": checkout }, { "pick": size }] }));
    assert_has!(next, "form.html", "weren't done", "Place order");
}

#[test]
#[ignore = "needs a browser"]
fn forms() {
    let world = World::new("");
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("form.html"), "goal": "order" }));
    assert!(!menu.contains("hunter2"), "a password got out: {menu}");
    let at = |what| number(&menu, what);
    let result = agent.call(
        "act",
        json!({ "steps": [
            { "pick": at("Full name"), "text": "Ada 張" },
            { "pick": at("Email").to_string(), "text": "ada@example.com" },
            { "pick": at("Password"), "text": "s3cret!" },
            { "pick": at("Date"), "text": "2026-12-31" },
            { "pick": at("Notes"), "text": "one\ntwo" },
            { "pick": at("Gift message"), "text": "Happy 🎂" },
            { "pick": at("I agree") },
            { "pick": at("Fast") },
            { "pick": at("Place order") },
        ] }),
    );
    assert_has!(result, "Order received", "Ada 張", "7 chars", "2026-12-31", "\"agree\":true", "(checked)");
    assert!(!result.contains("s3cret"), "a password got out: {result}");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": at("Date"), "text": "soon" }] })), "2026-12-31");
    assert!(!agent.call("read", json!({})).contains("s3cret"));
    let cleared = json!({ "steps": [{ "pick": at("Notes"), "text": "" }, { "pick": at("Email"), "do": "press", "text": "Control+A" }, { "do": "press", "text": "Backspace" }] });
    agent.call("act", cleared);
    let after = agent.call("menu", json!({}));
    assert!(!after.contains("ada@example.com") && !after.contains("one two"), "{after}");
}

#[test]
#[ignore = "needs a browser"]
fn frames_and_shadow_roots() {
    let world = World::new("");
    let mut agent = world.agent();
    // The second frame is on another site, so it runs in another process.
    let menu = agent.call("open", json!({ "url": world.url("frames.html"), "goal": "pay" }));
    for (button, says) in [
        ("Pay same", "same by a real click"),
        ("Pay other", "other by a real click"),
        ("Shadow button", "Shadow clicked"),
    ] {
        assert_has!(agent.call("act", json!({ "steps": [{ "pick": number(&menu, button) }] })), says);
    }
    let name = number(&menu, "(in: Inside other");
    agent.call("act", json!({ "steps": [{ "pick": name, "text": "Ada" }] }));
    assert_has!(agent.call("read", json!({})), "Card name: Ada");
}

#[test]
#[ignore = "needs a browser"]
fn tabs_and_addresses() {
    let world = World::new("[sites]\nblock = [\"localhost\"]\n");
    let mut agent = world.agent();
    assert_has!(agent.call("tabs", json!({})), "No tabs are shared");
    assert_has!(agent.fails("menu", json!({})), "Use open first");
    let shop = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "order" }));
    let link = number(&shop, "Order form");
    let form = agent.call("act", json!({ "steps": [{ "pick": link }] }));
    assert_has!(form, "opened a new tab", "Place order");
    // Numbers belong to one tab, and say so when used in another.
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": link }] })), "Switch with tabs first");
    let first = shop.lines().next().unwrap().rsplit(' ').next().unwrap().to_owned();
    let list = agent.call("tabs", json!({ "switch_to": first }));
    assert_eq!(list.lines().count(), 2, "{list}");
    assert_has!(agent.call("open", json!({ "url": "reload", "goal": "x" })), "Mug Shop");
    assert_has!(agent.fails("open", json!({ "url": "forward", "goal": "x" })), "no page to go to");
    let bottom = agent.call("act", json!({ "steps": [{ "do": "scroll", "text": "bottom" }] }));
    assert_has!(bottom, "100% of the way");
    for bad in ["file:///etc/passwd", "javascript:alert(1)//://", "chrome://settings"] {
        assert_has!(agent.fails("open", json!({ "url": bad, "goal": "x" })), "Only http and https");
    }
    let blocked = format!("localhost:{}/shop.html", world.port);
    assert_has!(agent.fails("open", json!({ "url": blocked, "goal": "x" })), "block list");
    // Being sent there by another page is no way in either.
    assert_has!(agent.fails("open", json!({ "url": world.url("bounce.html"), "goal": "x" })), "block list");
    assert_has!(agent.fails("look", json!({})), "block list");
    agent.call("open", json!({ "url": world.url("shop.html"), "goal": "x" }));
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": 1, "button": "left" }] })), "unknown field `button`");

    // A second agent has the same browser, and a current tab of its own.
    let mut other = world.agent();
    assert_has!(other.fails("menu", json!({})), "none is chosen");
    other.call("open", json!({ "url": world.url("form.html"), "goal": "x" }));
    assert_has!(agent.call("menu", json!({})), "Mug Shop");
}

#[test]
#[ignore = "needs a browser"]
fn search() {
    let world = World::new("");
    let mut agent = world.agent();
    let shop = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "order" }));
    let a = tab_of(&shop);

    // The reply is waited for until it has stopped growing, and comes without chips or the list's notes.
    let answer = agent.call("search", json!({ "query": "rust & tokio: 教學" }));
    let source = |title: &str, id: char| format!("{title}: http://127.0.0.1:{}/goto?url={id}", world.port);
    assert_has!(
        answer,
        "Tokio is the standard runtime for Rust.",
        "It gives an executor and a driver for I/O.",
        "Start with cargo add tokio.",
        "The main macro sets it up.",
        &format!(
            "\n\nSources:\n{}\n{}\n{}\n{}\n{}",
            source("Tutorial | Tokio - An asynchronous Rust runtime", 'b'),
            source("Rustify", 'd'),
            source("A gentle introduction to Tokio - Rust", 'e'),
            source("A guide with no title.", 'f'),
            source("The Rust programming language", 'c')
        )
    );
    assert!(answer.contains("Tokio is the standard runtime"), "a term of the sentence was lost: {answer}");
    for leftover in ["An asynchronous runtime for", "Show all", "Copy code", "\nTokio.rs\n", "\n+1\n"] {
        assert!(!answer.contains(leftover), "{leftover} is left in:\n{answer}");
    }
    assert!(!answer.contains("AI Mode reply") && !answer.contains("Ask the user"), "{answer}");
    // A tab of its own, as no tab was named, and the query arrived as it was written.
    assert_eq!(agent.call("js", json!({ "code": "document.title" })), "AI Mode - rust & tokio: 教學");
    assert_has!(agent.call("read", json!({ "tab": a })), "Mug Shop");

    // A named tab is used, as `open` does, and a tab that isn't shared is refused.
    agent.call("search", json!({ "query": "second", "tab": a }));
    assert_eq!(agent.call("js", json!({ "tab": a, "code": "document.title" })), "AI Mode - second");
    assert_has!(agent.fails("search", json!({ "query": "x", "tab": a + 500 })), "isn't shared with you");

    // What stands in the way of an answer is named, and nothing is clicked for it.
    assert!(agent.fails("search", json!({ "query": "ask for consent" })).starts_with("Google showed a consent page"));
    assert_has!(agent.fails("search", json!({ "query": "" })), "query is empty");
    let long: String = std::iter::repeat_n('q', 501).collect();
    assert_has!(agent.fails("search", json!({ "query": long })), "501 characters long");
}

/// The id of the tab a menu's first line ends with.
fn tab_of(answer: &str) -> u32 {
    answer.lines().next().unwrap().rsplit(' ').next().unwrap().parse().unwrap()
}

#[test]
#[ignore = "needs a browser"]
fn explicit_tabs() {
    let world = World::new("");
    let mut agent = world.agent();
    let shop = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "order" }));
    let a = tab_of(&shop);
    // With a tab shared, an open with no new_tab leaves that tab alone.
    let form = agent.call("open", json!({ "url": world.url("form.html"), "goal": "order" }));
    let b = tab_of(&form);
    assert_ne!(a, b);
    let list = agent.call("tabs", json!({}));
    assert_eq!(list.lines().count(), 2, "{list}");
    assert_has!(list, &format!("{a} \"Mug Shop\""), &format!("{b} (current)"));
    assert_has!(agent.call("read", json!({})), "Delivery");
    // A call with tab works in that page, and stays there for the calls after it.
    let in_shop = agent.call("read", json!({ "tab": a }));
    assert_has!(in_shop, &format!("Mug Shop ({})", world.url("shop.html")));
    assert_has!(agent.call("read", json!({})), "Mug Shop");
    assert_has!(agent.call("menu", json!({})), "Mug Shop");
    let wrong = agent.fails("read", json!({ "tab": a + 1000 }));
    let listed = [a, b].iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
    assert_has!(wrong, &format!("Tab {} isn't shared with you. Shared tabs: {listed}.", a + 1000));
    for tool in ["menu", "act", "read", "look", "motion"] {
        let args = if tool == "act" {
            json!({ "steps": [{ "pick": 1 }], "tab": a + 1000 })
        } else {
            json!({ "tab": a + 1000 })
        };
        assert_has!(agent.fails(tool, args), "isn't shared with you");
    }

    // A second agent has no tab chosen among several, until it names one.
    let mut other = world.agent();
    assert_has!(other.fails("menu", json!({})), &format!("Several tabs are shared ({listed}) and none is chosen"));
    assert_has!(other.fails("read", json!({})), "give tab");
    assert_has!(other.call("read", json!({ "tab": b })), "Delivery");
    assert_has!(other.call("read", json!({})), "Delivery");

    // A named tab is loaded into, with new_tab false or left out; true opens a new tab anyway.
    let c = tab_of(
        &agent.call("open", json!({ "url": world.url("shop.html"), "goal": "order", "tab": b, "new_tab": false })),
    );
    assert_eq!(c, b);
    assert_eq!(tab_of(&agent.call("open", json!({ "url": world.url("form.html"), "goal": "order", "tab": a }))), a);
    assert_has!(agent.call("read", json!({ "tab": a })), "Delivery");
    assert_has!(agent.call("read", json!({})), "Delivery");
    // With no tab named, false keeps the current one, and a new tab is opened otherwise.
    assert_eq!(
        tab_of(&agent.call("open", json!({ "url": world.url("shop.html"), "goal": "order", "new_tab": false }))),
        a
    );
    let e = tab_of(&agent.call("open", json!({ "url": world.url("form.html"), "goal": "order" })));
    let f = tab_of(
        &agent.call("open", json!({ "url": world.url("shop.html"), "goal": "order", "tab": a, "new_tab": true })),
    );
    assert!([a, b, e].iter().all(|t| *t != f));
    assert!([a, b].iter().all(|t| *t != e));
    assert_eq!(agent.call("tabs", json!({})).lines().count(), 4);
    // A call that names a tab that isn't shared closes nothing.
    assert_has!(agent.fails("tabs", json!({ "close": e, "switch_to": a + 1000 })), "isn't shared with you");
    assert_has!(agent.fails("tabs", json!({ "close": a + 1000 })), "Shared tabs: ");
    assert_has!(agent.fails("tabs", json!({ "close": e, "switch_to": e })), "can't be the one worked in");
    assert_eq!(agent.call("tabs", json!({})).lines().count(), 4);

    // tabs with tab chooses as switch_to does, and back, forward and reload follow that tab.
    assert_has!(agent.call("tabs", json!({ "tab": b })), &format!("{b} (current)"));
    assert_has!(agent.fails("tabs", json!({ "switch_to": b, "tab": b })), "not both");
    assert_eq!(tab_of(&agent.call("open", json!({ "url": "back", "goal": "order" }))), b);
    assert_has!(agent.call("open", json!({ "url": "forward", "goal": "order" })), "Mug Shop");
    assert_eq!(tab_of(&agent.call("open", json!({ "url": "reload", "goal": "order", "tab": f }))), f);
    assert_has!(agent.call("read", json!({})), "Mug Shop");
    assert_eq!(agent.call("tabs", json!({})).lines().count(), 4);
    // A path is read in the tab that is named.
    agent.call("open", json!({ "url": world.url("data.json"), "goal": "find a total", "tab": b, "new_tab": false }));
    assert_has!(agent.call("read", json!({ "tab": b, "path": "/total" })), "400");
    assert_has!(agent.call("read", json!({ "tab": a })), "Mug Shop");
    assert_eq!(agent.call("tabs", json!({})).lines().count(), 4);
    for tab in [a, b, e, f] {
        agent.call("tabs", json!({ "close": tab }));
    }
}

#[test]
#[ignore = "needs a browser"]
fn a_lost_connection_comes_back() {
    let world = World::new("");
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "x" }));
    // The sockets are named after the process that Chrome started.
    let socket = fs::read_dir(world.home.join("run")).unwrap().next().unwrap().unwrap().path();
    let host = socket.file_stem().unwrap().to_str().unwrap().to_owned();
    assert!(Command::new("kill").arg(&host).status().unwrap().success());
    let deadline = Instant::now() + Duration::from_secs(15);
    let step = json!({ "steps": [{ "pick": number(&menu, "gift wrap") }] });
    loop {
        // The tab is still shared, and the numbers still mean the same things.
        let result = agent.raw("act", step.clone());
        if result["isError"] != true {
            assert_has!(text_of(&result), "Gift wrap added");
            return;
        }
        assert!(Instant::now() < deadline, "{}", text_of(&result));
    }
}

#[test]
#[ignore = "needs a browser"]
fn the_reader_model() {
    let world = World::new(READER);
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "checkout" }));
    assert_has!(menu, "Read by the stand-in.", "\"Checkout\"", "more not listed");
    assert!(!menu.contains("Remove") && !menu.contains("9999") && !menu.contains("simple rules"), "{menu}");
    let again = agent.call("menu", json!({ "look_for": "the terms page" }));
    assert_has!(again, "\"Terms\"");
    assert!(!again.contains("Checkout"), "{again}");
    assert_has!(agent.call("read", json!({ "question": "What is the total?" })), "It says: 3 items. Total: $42.00");
}

#[test]
#[ignore = "needs a browser"]
fn a_reader_that_fails_is_replaced_by_rules() {
    for model in ["prose", "down"] {
        let world = World::new(&READER.replace("good", model));
        let mut agent = world.agent();
        let menu = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "checkout" }));
        assert_has!(menu, "\"Checkout\"", "simple rules", "the reader failed");
    }
}

#[test]
#[ignore = "needs a browser"]
fn json_and_long_reads() {
    let world = World::new("");
    let mut agent = world.agent();
    agent.call("open", json!({ "url": world.url("data.json"), "goal": "find a report" }));
    let name = agent.call("read", json!({ "path": "/files/7/name" }));
    assert_has!(name, "report-007.csv");
    let one = agent.call("read", json!({ "path": "/files/12" }));
    assert_has!(one, "\"size\": 1444", "\"rows\": 132");
    let all = agent.call("read", json!({ "path": "", "max_chars": 30_000 }));
    assert_has!(all, "\"files\": [", "read on with from: 30000");
    let next = agent.call("read", json!({ "path": "", "from": 30_000, "max_chars": 50_000 }));
    assert_has!(next, "\"total\": 400", "\"next\": null");
    assert!(!next.contains("read on with"), "{next}");
    let small = agent.call("read", json!({ "path": "/total" }));
    assert!(small.contains(&format!("({})\n\n400", world.url("data.json"))), "{small}");
    assert_has!(agent.fails("read", json!({ "path": "/files/400" })), "\"400\" is not in", "array of 400");
    assert_has!(agent.fails("read", json!({ "path": "/nada" })), "has 4 keys: files, total, next, note");
    // What the page holds comes back as the server sent it, spaces and all.
    let kept = agent.call("read", json!({ "path": "/note" }));
    assert!(kept.ends_with("\n\nkept: two  spaces, a\u{a0}gap, a\ttab and a\u{200b}dotless i"), "{kept:?}");
    assert_has!(agent.fails("read", json!({ "path": "", "max_chars": 5 })), "between 1,000 and");
    assert_has!(agent.fails("read", json!({ "max_chars": "many" })), "not a whole number");
    assert_has!(agent.fails("read", json!({ "question": "how many?", "path": "" })), "not both");
    agent.call("open", json!({ "url": world.url("shop.html"), "goal": "order" }));
    assert_has!(agent.fails("read", json!({ "path": "/files" })), "path /files", "not JSON");
}

#[test]
#[ignore = "needs a browser"]
fn a_question_whose_first_answer_was_empty_is_asked_again() {
    let world = World::new(&READER.replace("good", "flaky"));
    let mut agent = world.agent();
    agent.call("open", json!({ "url": world.url("shop.html"), "goal": "checkout" }));
    assert_has!(agent.call("read", json!({ "question": "What is the total?" })), "It says: 3 items. Total: $42.00");
}

#[test]
#[ignore = "needs a browser"]
fn pictures() {
    let vision = "[agent]\nsees_images = false\n[vision]\napi = \"anthropic\"\nbase_url = \"http://127.0.0.1:PORT\"\nmodel = \"eyes\"\n";
    let world = World::new("");
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "checkout" }));
    for args in [json!({}), json!({ "full_page": true }), json!({ "pick": number(&menu, "Checkout") })] {
        let result = agent.raw("look", args);
        assert_eq!(result["content"][0]["mimeType"], "image/jpeg", "{result}");
    }
    drop((agent, world));

    // An agent that can't see gets words in their place.
    let world = World::new(vision);
    let mut agent = world.agent();
    agent.call("open", json!({ "url": world.url("shop.html"), "goal": "checkout" }));
    assert_has!(agent.call("look", json!({})), "stand-in saw 1 picture");
}

#[test]
#[ignore = "needs a browser"]
fn motion() {
    let world = World::new("");
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("motion.html"), "goal": "check the animations" }));
    let mut watch = |button: &str| {
        let step = json!({ "pick": number(&menu, &format!("\"{button}\"")) });
        agent.call("motion", json!({ "step": step, "ms": 1000 }))
    };
    let drawer = watch("Open menu");
    assert_has!(
        drawer,
        "nav#drawer",
        "moves right 280 px",
        "ease-out",
        "CSS transition on transform, 400 ms",
        "\"Orders\""
    );
    assert!(!drawer.contains("a \"Orders\""), "links move with the drawer: {drawer}");
    assert_has!(watch("Save"), "div#toast \"Saved\"", "fades in from 0% to 100%", "linear");
    assert_has!(watch("Jump"), "div#ball", "moves right 160 px", "single jump");
    assert_has!(watch("Spring"), "div#ball", "springy, overshooting", "wobbling");
    assert_has!(watch("Stutter"), "frames dropped while moving");
    assert_has!(watch("Draw"), "No element moved", "canvas");
    assert_has!(watch("Tint"), "animates backgroundColor over 500 ms");
    assert_has!(watch("Nothing"), "Nothing moved");
    let strip = agent.raw("motion", json!({ "step": { "pick": number(&menu, "Draw") }, "ms": 600, "frames": true }));
    assert_eq!(strip["content"][1]["type"], "image", "{}", text_of(&strip));
}

#[test]
#[ignore = "needs a browser"]
fn scripts_and_downloads() {
    let world = World::new("[download]\ndir = \"HOME/out\"\nmax_mb = 1\n[sites]\nblock = [\"localhost\"]\n");
    let mut agent = world.agent();
    let shop = agent.call("open", json!({ "url": world.url("shop.html"), "goal": "x" }));
    let a = tab_of(&shop);

    // JavaScript: values of each kind, a promise, an error and the cap on length.
    assert_eq!(agent.call("js", json!({ "code": "1 + 1" })), "2");
    assert_eq!(
        agent.call("js", json!({ "code": "({ total: 28, note: 'six/seven', paid: true, none: null })" })),
        r#"{"total":28,"note":"six/seven","paid":true,"none":null}"#
    );
    assert_eq!(agent.call("js", json!({ "code": "Promise.resolve('later')" })), "later");
    assert_eq!(agent.call("js", json!({ "code": "document.title" })), "Mug Shop");
    assert_eq!(
        agent.call("js", json!({ "code": "(() => { const a = {}; a.self = a; return a })()" })),
        "[object Object]"
    );
    assert_eq!(agent.call("js", json!({ "code": "undefined" })), "undefined");
    assert_has!(
        agent.fails("js", json!({ "code": "nothingHere()" })),
        "The page raised:",
        "ReferenceError",
        "nothingHere"
    );
    let cut = agent.call("js", json!({ "code": "'字'.repeat(50)", "max_chars": "10" }));
    assert_eq!(
        cut,
        "字字字字字字字字字字\n(Cut at 10 characters; the whole value is 50 long. Ask for less, or give max_chars up to 20000.)"
    );
    let default_cut = agent.call("js", json!({ "code": "'x'.repeat(5000)" }));
    assert!(
        default_cut
            .starts_with(&format!("{}\n(Cut at 4000 characters; the whole value is 5000 long.", "x".repeat(4000))),
        "{default_cut}"
    );
    // A broken half of a character is replaced, not refused.
    assert_eq!(agent.call("js", json!({ "code": "'\\ud800ok'" })), "\u{fffd}ok");
    // It changes nothing in the page's address, and the block list still holds.
    let list = agent.call("tabs", json!({}));
    assert!(list.contains("shop.html"), "{list}");
    assert_has!(
        agent.fails("download", json!({ "url": format!("http://localhost:{}/files/report.txt", world.port) })),
        "block list"
    );

    // Downloads: signed out, the file is refused and nothing is written.
    let out = world.home.join("out");
    assert_has!(agent.fails("download", json!({ "url": "/files/report.txt" })), "403 Forbidden", "Nothing was saved");
    assert!(!out.exists());

    // Signed in, the page's cookie goes with the fetch.
    let form = agent.call("open", json!({ "url": world.url("login.html"), "goal": "x" }));
    let b = tab_of(&form);
    assert_has!(agent.fails("download", json!({ "url": "/files/none.zip" })), "answered 404");
    assert_has!(
        agent.fails("download", json!({ "url": "/files/big.bin" })),
        "2097152 bytes, over the limit of 1 MB set by [download] max_mb",
        "Nothing was saved"
    );
    // With no length given, the bytes are counted as they arrive.
    assert_has!(
        agent.fails("download", json!({ "url": "/files/stream.bin" })),
        "over the limit of 1 MB set by [download] max_mb",
        "Nothing was saved"
    );
    // A fetch the server sends on to another site is stopped by the browser itself unless that site lets it be
    // read. Either way nothing is saved.
    let away = agent.fails("download", json!({ "url": "/files/away" }));
    assert!(away.contains("could not fetch") || away.contains("sent the fetch on to http://localhost"), "{away}");
    // js and download take a tab, as the other tools do, and a tab that is not shared is refused.
    assert_eq!(agent.call("js", json!({ "code": "document.title", "tab": a })), "Mug Shop");
    assert_eq!(agent.call("js", json!({ "code": "document.title" })), "Mug Shop");
    assert_eq!(agent.call("js", json!({ "code": "document.title", "tab": b })), "Signed in");
    assert_has!(agent.fails("js", json!({ "code": "1", "tab": a + 1000 })), "isn't shared with you");
    assert_has!(agent.fails("js", json!({ "code": "1", "tab": "seven" })), "\"seven\" is not a tab id");
    assert_has!(
        agent.fails("download", json!({ "url": "/files/report.txt", "tab": a + 1000 })),
        "isn't shared with you"
    );
    let saved = agent.call("download", json!({ "url": "/files/report.txt", "tab": b }));
    let saved = saved.strip_prefix("Saved ").unwrap().split(" (").next().unwrap().to_owned();
    assert!(saved.ends_with("/out/Report.txt"), "{saved}");
    assert_eq!(fs::read(&saved).unwrap(), REPORT);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // The same file again is kept beside the first.
    let again = agent.call("download", json!({ "url": world.url("files/report.txt") }));
    assert!(again.contains("/out/Report-2.txt ("), "{again}");
    let files: Vec<_> = fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(files.len(), 2, "{files:?}");
}

#[test]
#[ignore = "needs a browser"]
fn locators_and_scrolling() {
    let world = World::new("");
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("list.html"), "goal": "read the mail" }));
    assert_has!(menu, "Mail 1: Invoice 42", "Mail 12: Server down");

    let reload = agent.find("Reload");
    let redrawn = agent.call(
        "act",
        json!({ "steps": [
            { "pick": reload },
            { "locator": { "role": "button", "name": "Mail 8: Team lunch" } },
        ] }),
    );
    assert_has!(redrawn, "Clicked button \"Mail 8: Team lunch\"", "Opened Mail 8");
    let typed =
        agent.call("act", json!({ "steps": [{ "locator": { "text": "Reload" }, "do": "press", "text": "Enter" }] }));
    assert_has!(typed, "Pressed Enter");

    // Too many or none: say what is close, with menu numbers, and never guess.
    // A part found in more than one of the rows that are on the page names none of them: no guess.
    let many = agent.fails("act", json!({ "steps": [{ "locator": { "text": "Mail 1" } }] }));
    assert_has!(many, "things match text \"Mail 1\", so one must be named more closely", "button \"Mail 10:");
    let none = agent.fails("act", json!({ "steps": [{ "locator": { "name": "Mail 500" } }] }));
    assert_has!(none, "Nothing on the page matches", "Closest:");
    assert_has!(agent.fails("act", json!({ "steps": [{ "locator": {} }] })), "needs a role, a name or a text");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": 1, "locator": { "text": "x" } }] })), "not both");

    // Two screens down the list, then a row that was not on the page before.
    let at = |locator: &str, text: &str| json!({ "locator": { "text": locator }, "do": "scroll", "text": text });
    let down = agent.call("act", json!({ "steps": [at("Mail 2:", "top"), at("Mail 2:", "down 2 screens")] }));
    println!("--- two screens: {down}");
    assert_has!(down, "Scrolled down in div#inbox", "px down");
    let later = agent.call("act", json!({ "steps": [{ "locator": { "name": "Mail 11: Holiday photos" } }] }));
    assert_has!(later, "button \"Mail 11: Holiday photos\"", "Opened Mail 11");

    // To the end, where the last rows are only once it has scrolled.
    let bottom = agent.call(
        "act",
        json!({ "steps": [
            at("Mail 11", "bottom"),
            { "locator": { "role": "button", "text": "Mail 97: " } },
        ] }),
    );
    assert_has!(bottom, "Scrolled bottom in div#inbox", "button \"Mail 97:", "Opened Mail 97");
    let again = agent.call("act", json!({ "steps": [at("Mail 97", "bottom")] }));
    assert_has!(again, "already at its bottom");

    // Rows, counted from the top, and a step back up.
    let rows = agent.call(
        "act",
        json!({ "steps": [
            at("Mail 97", "top"),
            { "locator": { "text": "Mail 3:" }, "do": "scroll", "text": "down 3 rows" },
            { "locator": { "text": "Mail 4:" }, "do": "scroll", "text": "up 1" },
        ] }),
    );
    assert_has!(
        rows,
        "Scrolled down 3 rows in div#inbox",
        "120 px down (3 rows at 40 px)",
        "Scrolled up 1 row in div#inbox",
        "40 px up"
    );
    assert_has!(agent.fails("act", json!({ "steps": [at("Mail 3:", "sideways")] })), "scroll goes");
    assert_has!(agent.fails("act", json!({ "steps": [at("Mail 3:", "down 0")] })), "by 0 moves nothing");

    // Something outside any list: nothing around it scrolls, and the page does not either.
    let stuck =
        agent.fails("act", json!({ "steps": [{ "locator": { "name": "Archive" }, "do": "scroll", "text": "down" }] }));
    assert_has!(stuck, "Archive\" sits in nothing that scrolls", "the page does not scroll either");
}

#[test]
#[ignore = "needs a browser"]
fn uploads() {
    let world = World::new("");
    let mut agent = world.agent();
    let menu = agent.call("open", json!({ "url": world.url("upload.html"), "goal": "apply for the job" }));
    let tab = tab_of(&menu);
    let page = |agent: &mut Agent| {
        let text = agent.call("read", json!({}));
        text.rsplit("events: ").next().unwrap().trim().to_owned()
    };
    assert_eq!(page(&mut agent), "0 input, 0 change");
    // The files are on this Mac, in the test's own folder.
    let cv = world.home.join("cv.txt");
    let letter = world.home.join("letter.txt");
    fs::write(&cv, "Curriculum").unwrap();
    fs::write(&letter, "Dear Sir").unwrap();
    let cv = cv.to_string_lossy().into_owned();
    let letter = letter.to_string_lossy().into_owned();
    let vitae = agent.find("Curriculum vitae");
    assert_has!(
        agent.call("upload", json!({ "files": [cv], "pick": vitae, "tab": tab })),
        "Attached cv.txt (10 bytes) to file field label \"Curriculum vitae\"."
    );
    assert_eq!(page(&mut agent), "1 input, 1 change");

    // A field that is not drawn, behind its label: the label stands for it.
    let menu = agent.call("menu", json!({ "look_for": "Covering letter" }));
    let pick = number(&menu, "Covering letter");
    assert_has!(
        agent.call("upload", json!({ "files": [letter], "pick": pick })),
        "Attached letter.txt (8 bytes) to file field label \"Covering letter\"."
    );
    assert_eq!(page(&mut agent), "2 input, 2 change");

    // Several files on a field that takes them.
    let many =
        agent.call("upload", json!({ "files": [cv, letter], "locator": { "role": "file field", "name": "Photos" } }));
    assert_has!(many, "Attached cv.txt (10 bytes), letter.txt (8 bytes) to file field label \"Photos\".");
    // The page's own text says which files it now sees, and that each field told it twice.
    assert_has!(
        agent.call("read", json!({})),
        "cv: cv.txt (10 bytes)",
        "photos: cv.txt (10 bytes), letter.txt (8 bytes)",
        "letter: letter.txt (8 bytes)"
    );

    // A name stored in another Unicode form is still the same file.
    let decomposed = world.home.join("Re\u{301}sume\u{301}.txt");
    fs::write(&decomposed, "x").unwrap();
    let decomposed = decomposed.to_string_lossy().into_owned();
    assert_has!(
        agent.call("upload", json!({ "files": [decomposed], "locator": { "name": "Photos" } })),
        format!(
            "Attached {} (1 bytes) to file field label \"Photos\".",
            Path::new(&decomposed).file_name().unwrap().to_string_lossy()
        )
        .as_str()
    );

    // Refusals: nothing reaches the page.
    let off = agent.fails("upload", json!({ "files": [cv], "locator": { "name": "Older files" } }));
    assert_has!(off, "file field label \"Older files\" is disabled.");
    let one = agent.fails("upload", json!({ "files": [cv, letter], "pick": pick }));
    assert_has!(one, "file field label \"Covering letter\" takes one file, and 2 were given.");
    let both = agent.fails("upload", json!({ "files": [cv], "pick": pick, "locator": { "name": "Photos" } }));
    assert_has!(both, "not both");
    let neither = agent.fails("upload", json!({ "files": [cv] }));
    assert_has!(neither, "needs a pick or a locator");
    // A button in a form with four file fields could mean any of them.
    let many = agent.fails("upload", json!({ "files": [cv], "locator": { "name": "Send again" } }));
    assert_has!(many, "could mean 4 file fields", "file field label \"Photos\"", "Give a locator on the one to use");
    // Something in no form, with nothing above it that holds a file field: the page itself is not searched.
    let outside = agent.fails("upload", json!({ "files": [cv], "locator": { "name": "Help" } }));
    assert_has!(outside, "stands for no file field");
    for (files, why) in [
        (json!([]), "files is empty"),
        (json!(["cv.txt"]), "is not a full path"),
        (json!(["/no/such/file.txt"]), "is not there"),
        (json!([world.home.to_string_lossy()]), "is a folder, not a file"),
    ] {
        assert_has!(agent.fails("upload", json!({ "files": files, "pick": pick })), why);
    }
    assert_eq!(page(&mut agent), "4 input, 4 change");
}

// ---- Remote Mode -----------------------------------------------------------

/// The person at the computer: presses buttons on the control page and types in pages, through Chrome itself.
struct User {
    to: fs::File,
    from: BufReader<fs::File>,
    next: u64,
}

impl User {
    fn new(home: &Path) -> User {
        // In the order in which the shell opens them.
        let to = fs::OpenOptions::new().write(true).open(home.join("to-chrome")).unwrap();
        let from = BufReader::new(fs::File::open(home.join("from-chrome")).unwrap());
        User { to, from, next: 0 }
    }

    fn cdp(&mut self, session: Option<&str>, method: &str, params: Value) -> Value {
        self.next += 1;
        let mut request = json!({ "id": self.next, "method": method, "params": params });
        if let Some(session) = session {
            request["sessionId"] = json!(session);
        }
        write!(self.to, "{request}\0").unwrap();
        loop {
            let mut reply = vec![];
            self.from.read_until(0, &mut reply).unwrap();
            assert_eq!(reply.pop(), Some(0), "Chrome closed its pipe");
            let reply: Value = serde_json::from_slice(&reply).unwrap();
            if reply["id"] == self.next {
                assert!(reply["error"].is_null(), "{method}: {reply}");
                return reply["result"].clone();
            }
        }
    }

    /// Runs `script` in the page whose address ends in `page`, once there is one, and returns its value.
    fn run(&mut self, page: &str, script: &str) -> Value {
        let target = wait_for(page, || {
            let targets = self.cdp(None, "Target.getTargets", json!({}));
            let mut pages = targets["targetInfos"].as_array().unwrap().iter();
            pages.find(|t| t["url"].as_str().unwrap().ends_with(page)).map(|t| t["targetId"].clone())
        });
        let session = self.cdp(None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true }));
        let session = session["sessionId"].as_str().unwrap().to_owned();
        let ask = json!({ "expression": script, "awaitPromise": true, "returnByValue": true, "userGesture": true });
        let reply = self.cdp(Some(&session), "Runtime.evaluate", ask);
        assert!(reply["exceptionDetails"].is_null(), "{script}: {reply}");
        // The page may have closed itself, and its session with it.
        if !script.contains("allow") {
            self.cdp(None, "Target.detachFromTarget", json!({ "sessionId": session }));
        }
        reply["result"]["value"].clone()
    }

    fn types(&mut self, page: &str, text: &str) {
        self.run(page, &format!("document.getElementById('code').value = '{text}'"));
    }

    /// Waits until the control page's heading says this.
    fn sees(&mut self, heading: &str) {
        wait_for(heading, || {
            let said = self.run("control.html", "document.querySelector('main').innerText");
            said.as_str().unwrap().contains(heading).then_some(())
        });
    }

    fn control(&mut self) -> String {
        self.run("control.html", "document.body.innerText").as_str().unwrap().to_owned()
    }

    fn presses(&mut self, button: &str) {
        self.run("control.html", &format!("document.getElementById('{button}').click()"));
    }

    /// Stops the extension's worker, as Chrome does when it crashes or is idle.
    fn stops_the_worker(&mut self) {
        let targets = self.cdp(None, "Target.getTargets", json!({}));
        let mut pages = targets["targetInfos"].as_array().unwrap().iter();
        let page = pages.find(|t| t["url"].as_str().unwrap().ends_with("control.html")).unwrap();
        let ask = json!({ "targetId": page["targetId"], "flatten": true });
        let session = self.cdp(None, "Target.attachToTarget", ask)["sessionId"].as_str().unwrap().to_owned();
        self.cdp(Some(&session), "ServiceWorker.enable", json!({}));
        self.cdp(Some(&session), "ServiceWorker.stopAllWorkers", json!({}));
        self.cdp(None, "Target.detachFromTarget", json!({ "sessionId": session }));
    }

    /// How many tabs a debugger of the extension is attached to.
    fn attached(&mut self) -> u64 {
        let count = "chrome.debugger.getTargets()
            .then((all) => Promise.all(all.filter((t) => t.tabId).map((t) => chrome.debugger
                .sendCommand({ tabId: t.tabId }, 'Runtime.evaluate', { expression: '1' }).then(() => 1, () => 0))))
            .then((all) => all.reduce((a, b) => a + b, 0))";
        self.run("control.html", count).as_u64().unwrap()
    }
}

fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < deadline, "waited too long for {what}");
        thread::sleep(Duration::from_millis(30));
    }
}

/// `pageboy connect`, with a stand-in for ssh that runs the server's end on this machine.
struct Connection {
    process: Child,
    said: Arc<Mutex<String>>,
}

impl Connection {
    fn new(world: &World) -> Connection {
        let bin = world.home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let ssh = "#!/bin/sh\nif [ \"$1\" = -G ]; then printf 'user me\\nhostname dev.example\\nport 22\\n'; exit; fi\n\
             PAGEBOY_HOME='HOME/server' exec 'HOME/pageboy' remote-listen\n";
        fs::write(bin.join("ssh"), ssh.replace("HOME/", &format!("{}/", world.home.display()))).unwrap();
        assert!(Command::new("chmod").arg("+x").arg(bin.join("ssh")).status().unwrap().success());
        let mut process = Command::new(world.home.join("pageboy"))
            .args(["connect", "dev"])
            .env("PAGEBOY_HOME", &world.home)
            .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()))
            .env("NO_PROXY", "*")
            .env("TEST_KEY", "k")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let said = Arc::new(Mutex::new(String::new()));
        let outputs: [Box<dyn Read + Send>; 2] =
            [Box::new(process.stdout.take().unwrap()), Box::new(process.stderr.take().unwrap())];
        for output in outputs {
            let said = said.clone();
            thread::spawn(move || {
                for line in BufReader::new(output).lines().map_while(Result::ok) {
                    said.lock().unwrap().push_str(&format!("{line}\n"));
                }
            });
        }
        let connection = Connection { process, said };
        connection.says("Waiting for an agent");
        connection
    }

    fn says(&self, what: &str) {
        wait_for(what, || self.said.lock().unwrap().contains(what).then_some(()));
    }

    fn ends(&mut self) {
        wait_for("the connection to end", || self.process.try_wait().unwrap());
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Waits until the extension is connected again, and returns the tabs that an agent on this computer has.
fn comes_back(world: &World) -> String {
    wait_for("the extension to come back", || {
        let list = world.agent().raw("tabs", json!({}));
        (list["isError"] != true).then(|| text_of(&list))
    })
}

/// An agent on the server that the user has allowed.
fn allowed(world: &World, user: &mut User) -> (Connection, Agent) {
    let connection = Connection::new(world);
    let mut agent = world.far_agent();
    assert_has!(agent.fails("tabs", json!({})), "approval_required");
    user.sees("Allow this agent");
    user.presses("main");
    user.sees("agent is in control");
    (connection, agent)
}

#[test]
#[ignore = "needs a browser"]
fn remote_sign_in() {
    const CANARY: &str = "canary-5b1f0c";
    let mut world = World::start(READER, true);
    let mut user = world.user.take().unwrap();
    // Without a connection the agent is told what to do, and its tools are listed all the same.
    let mut agent = world.far_agent();
    let listed = agent.request("tools/list", json!({})).to_string();
    assert_has!(listed, "request_handoff", "handoff_status", "\"open\"");
    assert!(!listed.contains("\"upload\"") && !listed.contains("\"download\"") && !listed.contains("\"js\""));
    assert_has!(agent.fails("tabs", json!({})), "not_connected", "pageboy connect");

    let mut connection = Connection::new(&world);
    let refused = agent.fails("open", json!({ "url": world.url("signin.html"), "goal": "sign in" }));
    let code = refused.split("its code, ").nth(1).expect("a code")[..4].to_owned();
    user.sees("Allow this agent");
    assert_has!(user.control(), code.as_str(), "dev (me@dev.example, port 22)");
    assert_has!(agent.call("handoff_status", json!({})), "approval_required");
    user.presses("main");
    user.sees("agent is in control");
    for tool in ["js", "upload", "download"] {
        assert_has!(agent.fails(tool, json!({ "code": "1", "url": "x", "files": ["/etc/passwd"] })), "not available");
    }

    let menu = agent.call("open", json!({ "url": world.url("signin.html"), "goal": "sign in" }));
    let pick = number(&menu, "Sign-in code");
    assert_has!(user.control(), "In use by the agent. Sign in", "127.0.0.1");
    assert_eq!(user.attached(), 1);
    // An agent on this computer has to wait its turn.
    let mut near = world.agent();
    assert_has!(near.fails("tabs", json!({})), "on another computer");

    assert_has!(agent.call("request_handoff", json!({ "reason": "login" })), "handoff_required");
    user.sees("Safe to type");
    assert_has!(user.control(), "asks you to sign in");
    assert_eq!(user.attached(), 0, "a debugger is still attached");
    let asked = ASKED.lock().unwrap().len();
    // The user types, and signs in with another window, while the agent keeps trying.
    user.types("signin.html", CANARY);
    user.run("signin.html", "document.querySelector('button').click()");
    user.types("oauth.html", CANARY);
    wait_for("the new window on the list", || user.control().contains("allow access").then_some(()));
    let ticked = "[...document.querySelectorAll('#tabs input')].map((b) => b.checked).join()";
    assert_eq!(user.run("control.html", ticked), "true,false", "the sign-in window was going to the agent");
    for (tool, args) in [
        ("tabs", json!({})),
        ("read", json!({})),
        ("look", json!({})),
        ("menu", json!({})),
        ("act", json!({ "steps": [{ "pick": pick, "text": "x" }] })),
        ("open", json!({ "url": world.url("form.html"), "goal": "x" })),
    ] {
        assert_has!(agent.fails(tool, args), "handoff_required");
    }
    assert!(near.fails("read", json!({})).contains("on another computer"));
    user.run("oauth.html", "document.getElementById('allow').click()");
    user.run("login.html", "1");
    // Signed in, moved on, and the window closed. None of that gives control back, and nor does asking.
    assert_has!(agent.call("handoff_status", json!({})), "handoff_required");
    assert_has!(agent.call("request_handoff", json!({})), "handoff_required");
    user.sees("Safe to type");
    assert_eq!(user.attached(), 0);
    assert_eq!(ASKED.lock().unwrap().len(), asked, "a model was asked meanwhile");

    user.presses("main");
    user.sees("agent is in control");
    assert_has!(agent.call("handoff_status", json!({})), "agent_in_control", "reread_required");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": pick }] })), "reread_required");
    assert_has!(agent.call("menu", json!({ "goal": "see the account" })), "Signed in");
    assert_has!(agent.call("read", json!({})), "You are signed in.");
    assert_has!(agent.fails("act", json!({ "steps": [{ "pick": pick }] })), "was never on a menu");

    let said = connection.said.lock().unwrap().clone();
    for (place, text) in
        [("an answer", &agent.told), ("a model's request", &ASKED.lock().unwrap().join("\n")), ("the output", &said)]
    {
        assert!(!text.contains(CANARY), "what the user typed is in {place}");
        assert!(!text.contains("allow access") && !text.contains("oauth"), "the sign-in window is in {place}");
    }

    // Disconnecting ends it for good: the tabs are taken back, and a new connection needs consent anew.
    user.presses("disconnect");
    connection.ends();
    assert_has!(agent.fails("tabs", json!({})), "not_connected");
    assert_has!(near.call("tabs", json!({})), "No tabs are shared");
    let _again = Connection::new(&world);
    assert_has!(agent.fails("read", json!({})), "approval_required");
}

#[test]
#[ignore = "needs a browser"]
fn remote_takeover_in_the_middle() {
    let config = READER.replace("good", "slow");
    let mut world = World::start(&config, true);
    let mut user = world.user.take().unwrap();
    let (_connection, mut agent) = allowed(&world, &mut user);
    let menu = agent.call("open", json!({ "url": world.url("counter.html"), "goal": "count up" }));
    let pick = number(&menu, "Count up");
    let count = "Number(document.getElementById('n').textContent)";

    // Two of a hundred clicks, and then the user takes over.
    let steps: Vec<_> = (0..100).map(|_| json!({ "pick": pick })).collect();
    agent.ask("tools/call", json!({ "name": "act", "arguments": { "steps": steps } }));
    wait_for("two clicks", || (user.run("counter.html", count).as_u64().unwrap() >= 2).then_some(()));
    user.presses("main");
    user.sees("Safe to type");
    let clicked = user.run("counter.html", count).as_u64().unwrap();
    let stopped = agent.answer();
    assert_has!(text_of(&stopped), "handoff_required");
    assert!(!stopped.to_string().contains("Clicked"), "{stopped}");
    // Longer than a click takes: there are none any more.
    thread::sleep(Duration::from_millis(700));
    assert_eq!(user.run("counter.html", count).as_u64().unwrap(), clicked);
    assert!(clicked < 100);

    // A page that has moved to another site since the list was drawn is not handed back unseen.
    let stale = "chrome.runtime.sendMessage({ ask: 'state' }).then(({ ok }) => chrome.runtime.sendMessage(
        { ask: 'grant', tabs: [{ id: ok.tabs[0].id, origin: 'https://elsewhere.example' }] })).then((r) => r.error)";
    let refused = user.run("control.html", stale);
    assert_eq!(refused, "A tab has moved to another site. Check the list again.");
    user.sees("Safe to type");
    user.presses("main");
    user.sees("agent is in control");
    assert_eq!(user.run("counter.html", count).as_u64().unwrap(), clicked, "clicks were done after all");

    // A reader's answer, and a screenshot, that come too late.
    let asked = ASKED.lock().unwrap().len();
    agent.ask("tools/call", json!({ "name": "menu", "arguments": { "goal": "another goal" } }));
    wait_for("the reader", || (ASKED.lock().unwrap().len() > asked).then_some(()));
    user.presses("main");
    let late = agent.answer();
    assert_has!(text_of(&late), "handoff_required");
    assert!(!late.to_string().contains("stand-in"), "{late}");
    user.sees("Safe to type");
    user.presses("main");
    user.sees("agent is in control");
    agent.call("menu", json!({}));
    agent.ask("tools/call", json!({ "name": "look", "arguments": { "full_page": true } }));
    user.presses("main");
    let shot = agent.answer();
    // Either it was out before the user pressed the button, or it never leaves.
    assert!(text_of(&shot).contains("handoff_required") || shot["content"][0]["type"] == "image", "{shot}");
    user.sees("Safe to type");
    assert_has!(agent.fails("look", json!({})), "handoff_required");
}

#[test]
#[ignore = "needs a browser"]
fn remote_connections_end_for_good() {
    let mut world = World::start("", true);
    let mut user = world.user.take().unwrap();
    // The agent's process goes: so does the session.
    let (mut connection, agent) = allowed(&world, &mut user);
    drop(agent);
    connection.ends();
    user.sees("Not connected");

    // `pageboy connect` is killed while the user is in control: their tabs go to nobody.
    let (mut connection, mut agent) = allowed(&world, &mut user);
    agent.call("open", json!({ "url": world.url("signin.html"), "goal": "sign in" }));
    let mut other = world.far_agent();
    assert_has!(other.fails("tabs", json!({})), "not_connected");
    agent.call("request_handoff", json!({ "reason": "passkey" }));
    user.sees("Safe to type");
    connection.process.kill().unwrap();
    user.sees("Not connected");
    assert_has!(agent.fails("tabs", json!({})), "not_connected");
    let mut near = world.agent();
    assert_has!(near.call("tabs", json!({})), "No tabs are shared");

    // The program here hangs, so nobody can tell that the agent is cut off: it is disconnected, and never "safe".
    let (mut connection, mut agent) = allowed(&world, &mut user);
    agent.call("open", json!({ "url": world.url("signin.html"), "goal": "sign in" }));
    let signal = |name: &str| Command::new("kill").args([name, &connection.process.id().to_string()]).status().unwrap();
    assert!(signal("-STOP").success());
    user.presses("main");
    user.sees("Don't type yet");
    user.sees("Not connected");
    assert_has!(user.control(), "could not make sure");
    assert_eq!(user.attached(), 0);
    assert!(signal("-CONT").success());
    connection.ends();
    assert_has!(agent.fails("tabs", json!({})), "connected");
    comes_back(&world);

    // Saying no.
    let mut connection = Connection::new(&world);
    assert_has!(agent.fails("tabs", json!({})), "approval_required");
    user.sees("Allow this agent");
    user.presses("disconnect");
    connection.ends();
    assert_has!(agent.fails("tabs", json!({})), "connected");

    // Chrome's native program is gone, as when the extension is reloaded.
    let (mut connection, mut agent) = allowed(&world, &mut user);
    agent.call("open", json!({ "url": world.url("form.html"), "goal": "order" }));
    let sockets: Vec<_> = fs::read_dir(world.home.join("run")).unwrap().map(|e| e.unwrap().path()).collect();
    let host = sockets[0].file_stem().unwrap().to_owned();
    assert!(Command::new("kill").arg(host).status().unwrap().success());
    connection.ends();
    user.sees("Not connected");
    assert_has!(agent.fails("read", json!({})), "connected");

    comes_back(&world);

    // The extension's worker is stopped, and starts again with no session and no tabs.
    let (mut connection, mut agent) = allowed(&world, &mut user);
    agent.call("open", json!({ "url": world.url("form.html"), "goal": "order" }));
    user.stops_the_worker();
    connection.ends();
    assert_has!(agent.fails("read", json!({})), "connected");
    user.run("control.html", "draw()"); // wakes the worker, as anything that happens to a tab does
    user.sees("Not connected");
    assert_has!(comes_back(&world), "No tabs are shared");
    assert_eq!(user.attached(), 0);
}
