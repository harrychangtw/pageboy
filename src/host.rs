//! The native messaging host: the process Chrome starts for the extension.
//!
//! It passes messages between the extension (length-prefixed JSON on stdio) and
//! any number of agents (one JSON object per line on a Unix socket). Bodies are
//! forwarded without being rebuilt, since page snapshots run to megabytes.

use crate::paths;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{Mutex, mpsc},
};

/// Chrome refuses anything larger in this direction.
const MAX_TO_EXTENSION: usize = 1024 * 1024;
/// Chrome's own limit in the other direction is 64 MiB.
const MAX_FROM_EXTENSION: usize = 64 * 1024 * 1024;

/// The only field the host needs to route a message.
#[derive(Deserialize)]
struct Envelope {
    id: Option<String>,
}

type Clients = Arc<Mutex<HashMap<u64, mpsc::UnboundedSender<Arc<[u8]>>>>>;

pub async fn run() -> Result<()> {
    let path = paths::run_dir()?.join(format!("{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("could not listen on {}", path.display()))?;
    let clients = Clients::default();
    let (to_extension, outbox) = mpsc::unbounded_channel::<Vec<u8>>();

    let result = tokio::select! {
        r = read_extension(clients.clone()) => r,
        r = write_extension(outbox) => r,
        r = accept(listener, clients, to_extension) => r,
        _ = terminated() => Ok(()),
    };
    let _ = std::fs::remove_file(&path);
    result
}

async fn terminated() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("signal handlers are available");
    term.recv().await;
}

async fn read_extension(clients: Clients) -> Result<()> {
    let mut stdin = tokio::io::stdin();
    loop {
        let mut len = [0; 4];
        if stdin.read_exact(&mut len).await.is_err() {
            return Ok(()); // Chrome closed the pipe: the extension went away.
        }
        let len = u32::from_ne_bytes(len) as usize;
        ensure!(len <= MAX_FROM_EXTENSION, "message of {len} bytes from the extension");
        let mut body = vec![0; len + 1];
        stdin.read_exact(&mut body[..len]).await?;
        body[len] = b'\n';

        let envelope: Envelope = serde_json::from_slice(&body[..len])?;
        let body: Arc<[u8]> = body.into();
        let clients = clients.lock().await;
        match envelope.id.as_deref().map(client_of) {
            Some(Some(client)) => {
                if let Some(tx) = clients.get(&client) {
                    let _ = tx.send(body);
                }
            }
            Some(None) => {} // a reply to the host's own `idle`
            None => clients.values().for_each(|tx| drop(tx.send(body.clone()))),
        }
    }
}

async fn write_extension(mut outbox: mpsc::UnboundedReceiver<Vec<u8>>) -> Result<()> {
    let mut stdout = tokio::io::stdout();
    while let Some(body) = outbox.recv().await {
        stdout.write_all(&(body.len() as u32).to_ne_bytes()).await?;
        stdout.write_all(&body).await?;
        stdout.flush().await?;
    }
    Ok(())
}

async fn accept(listener: UnixListener, clients: Clients, to_extension: mpsc::UnboundedSender<Vec<u8>>) -> Result<()> {
    for client in 1.. {
        let (stream, _) = listener.accept().await?;
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(format!("{{\"welcome\":\"c{client}\",\"remote\":1}}\n").into_bytes().into());
        clients.lock().await.insert(client, tx.clone());
        let (clients, to_extension) = (clients.clone(), to_extension.clone());
        tokio::spawn(async move {
            let _ = serve(client, stream, tx, rx, &to_extension).await;
            let mut clients = clients.lock().await;
            clients.remove(&client);
            // A remote session ends with its connection, and only this program sees that close.
            let _ = to_extension.send(format!(r#"{{"id":"host","op":"gone","left":"c{client}"}}"#).into_bytes());
            if clients.is_empty() {
                let _ = to_extension.send(br#"{"id":"host","op":"idle"}"#.to_vec());
            }
        });
    }
    unreachable!("client numbers never run out")
}

async fn serve(
    client: u64,
    stream: UnixStream,
    tx: mpsc::UnboundedSender<Arc<[u8]>>,
    mut rx: mpsc::UnboundedReceiver<Arc<[u8]>>,
    to_extension: &mpsc::UnboundedSender<Vec<u8>>,
) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let writer = async move {
        while let Some(body) = rx.recv().await {
            write.write_all(&body).await?;
        }
        anyhow::Ok(())
    };
    let reader = async move {
        let mut lines = BufReader::new(read).lines();
        while let Some(line) = lines.next_line().await? {
            let envelope: Envelope = serde_json::from_str(&line)?;
            let id = envelope.id.context("request without an id")?;
            ensure!(client_of(&id) == Some(client), "request with another client's id");
            if line.len() > MAX_TO_EXTENSION {
                let error = serde_json::json!({ "id": id, "error": "request is larger than Chrome's 1 MB limit" });
                let _ = tx.send(format!("{error}\n").into_bytes().into());
            } else {
                let _ = to_extension.send(line.into_bytes());
            }
        }
        anyhow::Ok(())
    };
    tokio::select! { r = writer => r, r = reader => r }
}

/// Requests are numbered `c<client>:<n>`, so a reply finds its way back.
fn client_of(id: &str) -> Option<u64> {
    id.strip_prefix('c')?.split_once(':')?.0.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::client_of;

    #[test]
    fn replies_are_routed_by_prefix() {
        assert_eq!(client_of("c12:7"), Some(12));
        assert_eq!(client_of("host"), None);
        assert_eq!(client_of("c12"), None);
        assert_eq!(client_of("cx:1"), None);
    }
}
