//! The server's side of Remote Mode: the agent's MCP server is here, and the
//! browser is on the user's computer.
//!
//! The user's computer starts `listen` over SSH. It waits on a private socket for
//! one agent, whose `pageboy mcp --remote` is a `Proxy`, and passes lines between
//! the two. Neither of them can start anything on the user's computer.

use crate::{
    paths,
    remote::{BEAT, WIRE},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines, Stdin},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot},
};

const NOT_CONNECTED: &str = "not_connected: no computer is connected to this server, or another agent here has it. Ask the user to run `pageboy \
connect` with this server's name on the computer that has the browser, then try again.";
pub const DISCONNECTED: &str = "disconnected: the connection to the user's computer has ended. What was under way may have \
been partly done, and is not tried again. The user has to connect and allow it anew.";

fn socket() -> Result<PathBuf> {
    Ok(paths::remote_dir()?.join("agent.sock"))
}

/// Only the user the folder belongs to may be on the other end.
fn same_user(stream: &UnixStream, path: &Path) -> Result<()> {
    let owner = std::fs::metadata(path.parent().context("the socket is in a folder")?)?.uid();
    ensure!(stream.peer_cred()?.uid() == owner, "another user is on the other end of {}", path.display());
    Ok(())
}

// ---- pageboy mcp --remote ---------------------------------------------------

type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Value>>>>>;

/// One connection to the user's computer. It is never made again by itself: a new one is a new session.
struct Wire {
    /// None once the connection has closed.
    pending: Pending,
    /// Goes to one task that writes whole lines in this order, even when the call that sends one is cancelled.
    writer: mpsc::UnboundedSender<Value>,
}

#[derive(Default)]
pub struct Proxy {
    wire: tokio::sync::Mutex<Option<Arc<Wire>>>,
    next: AtomicU64,
}

impl Proxy {
    pub async fn call(&self, name: &str, args: Value) -> Value {
        let Ok(wire) = self.wire().await else { return failed(NOT_CONNECTED) };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match &mut *wire.pending.lock().unwrap() {
            Some(pending) => drop(pending.insert(id, tx)),
            None => return failed(DISCONNECTED),
        }
        let mut cancel = Cancel { wire: &wire, id, armed: true };
        let _ = wire.writer.send(json!({ "id": id, "tool": name, "args": args }));
        let answer = rx.await.ok(); // none once the connection has closed
        cancel.armed = false;
        answer.unwrap_or_else(|| failed(DISCONNECTED))
    }

    async fn wire(&self) -> Result<Arc<Wire>> {
        let mut wire = self.wire.lock().await;
        if let Some(wire) = wire.as_ref().filter(|w| w.pending.lock().unwrap().is_some()) {
            return Ok(wire.clone());
        }
        let path = socket()?;
        let stream = UnixStream::connect(&path).await?;
        same_user(&stream, &path)?;
        let (read, mut write) = stream.into_split();
        let (writer, mut outbox) = mpsc::unbounded_channel::<Value>();
        let new = Arc::new(Wire { pending: Arc::new(Mutex::new(Some(HashMap::new()))), writer });
        let folder = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
        let _ = new.writer.send(json!({ "hello": WIRE, "folder": folder }));
        tokio::spawn(async move {
            while let Some(message) = outbox.recv().await {
                if write.write_all(format!("{message}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let pending = new.pending.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(mut reply) = serde_json::from_str::<Value>(&line) else { continue };
                let waiting = reply["id"].as_u64().and_then(|id| pending.lock().unwrap().as_mut()?.remove(&id));
                if let Some(tx) = waiting {
                    let _ = tx.send(reply["result"].take());
                }
            }
            pending.lock().unwrap().take(); // wakes every waiter
        });
        Ok(wire.insert(new).clone())
    }
}

/// Tells the user's computer when the agent has cancelled a call.
struct Cancel<'a> {
    wire: &'a Wire,
    id: u64,
    armed: bool,
}

impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        if let Some(pending) = &mut *self.wire.pending.lock().unwrap() {
            pending.remove(&self.id);
        }
        if self.armed {
            let _ = self.wire.writer.send(json!({ "cancel": self.id }));
        }
    }
}

fn failed(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

// ---- pageboy remote-listen --------------------------------------------------

/// Removes the socket, however this ends.
struct Socket(PathBuf);
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Waits for one agent, then passes lines between it and the user's computer until either is gone.
pub async fn listen() -> Result<()> {
    let result = relay().await;
    if let Err(e) = &result {
        eprintln!("pageboy: {e:#}");
    }
    // Returning would wait for a read on stdin that may never end.
    std::process::exit(result.is_err().into());
}

async fn relay() -> Result<()> {
    let path = socket()?;
    match UnixStream::connect(&path).await {
        Ok(_) => bail!("another computer is already connected to this server and waiting for an agent"),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => std::fs::remove_file(&path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("could not use {}", path.display())),
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("could not listen on {}", path.display()))?;
    let bound = Socket(path);
    // The folder already keeps others out. This says so on the socket too.
    std::fs::set_permissions(&bound.0, std::fs::Permissions::from_mode(0o600))?;
    let mut stdout = tokio::io::stdout();
    stdout.write_all(format!("{}\n", json!({ "listening": WIRE })).as_bytes()).await?;
    stdout.flush().await?;

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    // Lines that come before there is an agent are heartbeats.
    let waiting = async {
        loop {
            next(&mut lines).await?;
        }
    };
    let accepted = async {
        loop {
            let (stream, _) = listener.accept().await?;
            if same_user(&stream, &bound.0).is_ok() {
                // The check above, by another `pageboy connect`, comes and goes without a word.
                let mut first = [0];
                let (mut read, write) = stream.into_split();
                if matches!(tokio::time::timeout(Duration::from_secs(2), read.read_exact(&mut first)).await, Ok(Ok(_)))
                {
                    return anyhow::Ok((first, read, write));
                }
            }
        }
    };
    let (first, mut read, mut write) = tokio::select! {
        r = waiting => { let r: Result<()> = r; return r }
        r = accepted => r?,
    };
    drop(bound); // one connection, one agent
    drop(listener);
    stdout.write_all(&first).await?;
    let up = async {
        let mut part = vec![0; 1 << 16];
        loop {
            let n = read.read(&mut part).await?;
            if n == 0 {
                return anyhow::Ok(()); // the agent has gone
            }
            stdout.write_all(&part[..n]).await?;
            stdout.flush().await?;
        }
    };
    let down = async {
        loop {
            let line = next(&mut lines).await?;
            write.write_all(line.as_bytes()).await?;
            write.write_all(b"\n").await?;
        }
    };
    tokio::select! { r = up => r, r = down => r }
}

/// The next line from the user's computer. It sends a heartbeat, so silence means that it is asleep or cut off,
/// which SSH alone may take hours to notice.
async fn next(lines: &mut Lines<BufReader<Stdin>>) -> Result<String> {
    let line = tokio::time::timeout(4 * BEAT, lines.next_line()).await.context("the other computer went silent")??;
    line.context("the other computer disconnected")
}
