//! An agent's connection to the extension, through the native host's socket.

use crate::paths;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixStream, unix::OwnedWriteHalf},
    sync::{mpsc, oneshot},
};

pub const PROTOCOL: u64 = 1;

/// Something that happened in the browser without being asked for.
#[derive(Debug, Deserialize)]
pub struct Event {
    pub event: String,
    #[serde(default)]
    pub tab: i64,
    pub session: Option<String>,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub url: String,
    pub opener: Option<i64>,
    /// Who is in control of a remote session now, and how many times that has changed.
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub epoch: u64,
}

/// One line from the extension: a reply when it has an `id`, else an event.
#[derive(Deserialize)]
struct Incoming {
    id: Option<String>,
    /// Kept as text: snapshots are large, and the caller knows their type.
    ok: Option<Box<RawValue>>,
    error: Option<String>,
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Box<RawValue>, String>>>>>;

pub struct Link {
    prefix: String,
    next: AtomicU64,
    pending: Pending,
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    alive: Arc<AtomicBool>,
    /// Whether the extension and the program Chrome started both know Remote Mode.
    pub remote_ready: bool,
}

impl Link {
    /// Connects to the most recently started browser that answers.
    pub async fn connect(events: mpsc::UnboundedSender<Event>) -> Result<Link> {
        for path in sockets()? {
            match UnixStream::connect(&path).await {
                Ok(stream) => return Link::start(stream, events).await,
                // Left behind by a browser that was killed.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    let _ = std::fs::remove_file(&path);
                }
                Err(_) => {}
            }
        }
        bail!(
            "No browser is connected. Open Chrome with the Pageboy extension switched on. \
             If it is already open, run `pageboy doctor`."
        )
    }

    pub(crate) async fn start(stream: UnixStream, events: mpsc::UnboundedSender<Event>) -> Result<Link> {
        let (read, write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        #[derive(Deserialize)]
        struct Welcome {
            welcome: String,
            #[serde(default)]
            remote: u64,
        }
        let first = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .context("the browser connection did not answer")??
            .context("the browser connection closed at once")?;
        let Welcome { welcome, remote } = serde_json::from_str(&first)?;

        let pending = Pending::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (pending2, alive2) = (pending.clone(), alive.clone());
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let (id, reply) = match serde_json::from_str(&line) {
                    Ok(Incoming { id: Some(id), ok: Some(ok), .. }) => (id, Ok(ok)),
                    Ok(Incoming { id: Some(id), error, .. }) => (id, Err(error.unwrap_or_default())),
                    Ok(Incoming { id: None, .. }) => {
                        match serde_json::from_str(&line) {
                            Ok(event) => drop(events.send(event)),
                            Err(e) => eprintln!("pageboy: unreadable event from the extension: {e}"),
                        }
                        continue;
                    }
                    Err(e) => {
                        eprintln!("pageboy: unreadable message from the extension: {e}");
                        continue;
                    }
                };
                if let Some(tx) = pending2.lock().unwrap().remove(&id) {
                    let _ = tx.send(reply);
                }
            }
            alive2.store(false, Ordering::Release);
            pending2.lock().unwrap().clear(); // wakes every waiter with an error
        });

        let writer = tokio::sync::Mutex::new(write);
        let mut link = Link { prefix: welcome, next: AtomicU64::new(1), pending, writer, alive, remote_ready: false };
        let hello: Value = link.call(json!({ "op": "hello" }), Duration::from_secs(5)).await?;
        if hello["protocol"] != PROTOCOL {
            bail!(
                "The extension (version {}) and this program don't match. Reload the extension \
                 in chrome://extensions after updating.",
                hello["version"].as_str().unwrap_or("unknown")
            );
        }
        link.remote_ready = remote == 1 && hello["remote"] == 1;
        Ok(link)
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub async fn call<T: DeserializeOwned>(&self, mut request: Value, timeout: Duration) -> Result<T> {
        let id = format!("{}:{}", self.prefix, self.next.fetch_add(1, Ordering::Relaxed));
        request["id"] = json!(id);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        // Removes the entry however this ends, being cancelled included.
        let _guard = Forget(&self.pending, &id);
        self.writer
            .lock()
            .await
            .write_all(format!("{request}\n").as_bytes())
            .await
            .context("the browser connection was lost")?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(body))) => serde_json::from_str(body.get()).context("unexpected reply from the browser"),
            Ok(Ok(Err(e))) => Err(anyhow!(tidy_error(&e))),
            Ok(Err(_)) => bail!("The browser connection was lost. Try again in a moment."),
            Err(_) => bail!(
                "the browser did not answer {} within {} s",
                request["method"].as_str().or(request["op"].as_str()).unwrap_or("a request"),
                timeout.as_secs()
            ),
        }
    }
}

struct Forget<'a>(&'a Pending, &'a str);
impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(self.1);
    }
}

/// Debugger errors arrive as JSON inside a string: `{"code":-32000,"message":"…"}`.
fn tidy_error(e: &str) -> String {
    serde_json::from_str::<Value>(e)
        .ok()
        .and_then(|v| v["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| e.to_owned())
}

fn sockets() -> Result<Vec<PathBuf>> {
    let mut found: Vec<_> = std::fs::read_dir(paths::run_dir()?)?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "sock"))
        .map(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.path()))
        .collect();
    found.sort();
    Ok(found.into_iter().rev().map(|(_, path)| path).collect())
}
