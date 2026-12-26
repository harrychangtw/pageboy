//! Counts what the reader is asked and what the agent is told, for the usual
//! flows, with a stand-in reader that keeps count. The pages are built here, as
//! a browser is not involved.
//!
//! The numbers are printed by `cargo test measure -- --nocapture`.

use crate::{
    config, menu,
    model::Client,
    session::Session,
    snapshot::{Item, Line, NodeKey, Page, Piece},
    tools::Difference,
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const TAB: i64 = 1;

/// What the stand-in reader was sent and answered, since `reset` was last called.
#[derive(Default)]
pub(crate) struct Count {
    calls: AtomicUsize,
    sent: AtomicUsize,
    received: AtomicUsize,
}

impl Count {
    pub fn reset(&self) {
        for counter in [&self.calls, &self.sent, &self.received] {
            counter.store(0, Ordering::Relaxed);
        }
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

/// A reader that answers by fixed rules, and counts its requests.
pub(crate) async fn reader() -> (Client, Arc<Count>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(Count::default());
    let serving = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let serving = serving.clone();
            std::thread::spawn(move || serve(stream, &serving));
        }
    });
    let config =
        config::Config::parse(&format!("[reader]\nbase_url = \"http://127.0.0.1:{port}/v1\"\nmodel = \"stand-in\"\n"))
            .unwrap();
    (Client::new(config.reader.as_ref().unwrap()).unwrap(), count)
}

fn serve(mut stream: std::net::TcpStream, count: &Count) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let answer = answer(&request);
    count.calls.fetch_add(1, Ordering::Relaxed);
    count.sent.fetch_add(body.len(), Ordering::Relaxed);
    count.received.fetch_add(answer.len(), Ordering::Relaxed);
    let reply = json!({ "choices": [{ "message": { "content": answer } }] }).to_string();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(reply.as_bytes());
}

/// Picks what shares a word with the goal, as `tests/end_to_end.rs` does.
fn answer(request: &Value) -> String {
    let text = request["messages"][1]["content"].as_str().unwrap_or_default();
    if let Some(question) = text.split_once("Question: ").map(|(_, q)| q) {
        let _ = question;
        let total = text.lines().find(|l| l.contains("Total")).unwrap_or("nothing");
        return format!(
            "It says: {total}\n{}",
            "One more line of detail about the order, its lines and their prices. ".repeat(50)
        );
    }
    let ask = text.split("</page>").nth(1).unwrap_or_default();
    let wanted = ask.split("for this: ").nth(1).or(ask.split("goal: ").nth(1)).unwrap_or_default();
    let words: Vec<_> =
        wanted.lines().next().unwrap_or_default().split(' ').filter(|w| w.len() > 3).map(str::to_lowercase).collect();
    let mut picks = vec![];
    for part in text.split("</page>").next().unwrap_or_default().split('[').skip(1) {
        if let Some((id, rest)) = part.split_once("] ")
            && let Ok(id) = id.parse::<u32>()
            && words.iter().any(|w| rest.to_lowercase().contains(w))
        {
            picks.push(json!({ "id": id, "note": "" }));
        }
    }
    json!({ "summary": "Read by the stand-in.", "picks": picks, "missing": "" }).to_string()
}

// ---- pages ----------------------------------------------------------------

pub(crate) fn item(backend: i64, role: &str, name: &str, value: Option<&str>, options: &[&str]) -> Item {
    Item {
        key: NodeKey { session: None, backend },
        role: role.into(),
        name: name.into(),
        value: value.map(str::to_owned),
        states: vec![],
        options: options.iter().map(|o| o.to_string()).collect(),
        href: None,
        in_view: true,
        in_dialog: false,
        context: None,
    }
}

pub(crate) fn line(pieces: Vec<Piece>, heading: bool) -> Line {
    Line { pieces, heading, in_view: true }
}

/// A form with a drop-down of 12 options.
pub(crate) fn form(email: &str) -> Page {
    let sizes = ["XS", "S", "M", "L", "XL", "XXL", "3XL", "4XL", "5XL", "Youth", "Toddler", "Infant"];
    let text = |t: &str| Piece::Text(t.to_owned());
    let items = vec![
        item(1, "textbox", "Full name", None, &[]),
        item(2, "textbox", "Email", (!email.is_empty()).then_some(email), &[]),
        item(3, "combobox", "Size", Some("M"), &sizes),
        item(4, "checkbox", "I agree", None, &[]),
        item(5, "button", "Place order", None, &[]),
        item(6, "link", "Terms", None, &[]),
        item(7, "link", "Privacy policy", None, &[]),
    ];
    let n = |i: usize| Piece::Item(i);
    Page {
        url: "https://shop.example/order".into(),
        title: "Order form".into(),
        lines: vec![
            line(vec![text("Order form")], true),
            line(vec![text("Your cart has 3 items. Total: $42.00")], false),
            line(vec![n(0)], false),
            line(vec![n(1)], false),
            line(vec![n(2)], false),
            line(vec![n(3)], false),
            line(vec![text("Items may be returned within 30 days.")], false),
            line(vec![n(4)], false),
            line(vec![text("By ordering you accept our terms.")], false),
            line(vec![n(5), text("and"), n(6)], false),
        ],
        scrolls: false,
        items,
    }
}

/// The page after the order: nearly everything on it is new.
fn done() -> Page {
    let mut page = form("");
    page.url = "https://shop.example/done".into();
    page.title = "Order received".into();
    page.items[0] = item(20, "button", "Download receipt", None, &[]);
    page.items[1] = item(21, "button", "Order again", None, &[]);
    page.items[2] = item(22, "link", "Back to the shop", None, &[]);
    page.items[3] = item(23, "link", "Support", None, &[]);
    page.items[4] = item(24, "button", "Track parcel", None, &[]);
    page.items[5] = item(26, "button", "Review your purchase", None, &[]);
    page.items[6] = item(27, "link", "Share", None, &[]);
    page.lines.clear();
    for i in 0..7 {
        page.lines.push(line(vec![Piece::Item(i)], false));
    }
    page
}

/// The lines of a page as they would be written with none left out.
fn every_line(page: &Page) -> usize {
    page.lines
        .iter()
        .map(|line| {
            let pieces: Vec<String> = line
                .pieces
                .iter()
                .map(|p| match p {
                    Piece::Text(t) => crate::snapshot::cut(t, 400),
                    Piece::Item(i) => format!("[{i}] {}", page.items[*i].describe()),
                })
                .collect();
            pieces.join(" ").chars().count() + 1
        })
        .sum()
}

/// A 2,000-row table: each row is its text and a button, and a footer of 3
/// lines that a layout with many empty cells would repeat.
pub(crate) fn table(repeats: usize) -> Page {
    let mut items = vec![];
    let mut lines = vec![line(vec![Piece::Text("Quarterly reports".into())], true)];
    for n in 0..2000 {
        items.push(item(n as i64 + 1, "button", "Download", None, &[]));
        lines.push(line(
            vec![Piece::Text(format!("Report {n} | Region {} | $ {:.2}", n % 7, 9.5 + (n % 13) as f64))],
            false,
        ));
        lines.push(line(vec![Piece::Item(n)], false));
        for _ in 0..repeats {
            lines.push(line(vec![Piece::Text("| | | |".into())], false));
        }
    }
    lines.push(line(vec![Piece::Text("Showing 1 to 2,000 of 2,000 reports.".into())], false));
    Page { url: "https://reports.example/list".into(), title: "Reports".into(), items, lines, scrolls: true }
}

// ---- the flows ------------------------------------------------------------

#[derive(Default)]
struct Row {
    flow: &'static str,
    calls: usize,
    sent: usize,
    received: usize,
    agent: usize,
}

fn noted(count: &Count, flow: &'static str, agent: &str) -> Row {
    let row = Row {
        flow,
        calls: count.calls(),
        sent: count.sent.load(Ordering::Relaxed),
        received: count.received.load(Ordering::Relaxed),
        agent: agent.len(),
    };
    count.reset();
    row
}

/// The number a menu gives to the first entry that contains `what`.
fn number(menu: &str, what: &str) -> u32 {
    let line = menu.lines().find(|l| l.contains(what) && l.starts_with(|c: char| c.is_ascii_digit())).unwrap();
    line.split(' ').next().unwrap().parse().unwrap()
}

async fn menu(session: &mut Session, reader: &Client, page: &Page, look_for: Option<&str>) -> String {
    session.menu(Some(reader), &config::Menu::default(), TAB, page, look_for).await
}

#[tokio::test]
async fn flows() {
    let settings = config::Menu::default();
    let mut session = Session::default();
    let tab = TAB;
    let (reader, count) = reader().await;
    let mut rows = vec![];

    session.set_goal(tab, "place the order".into());
    let first = menu(&mut session, &reader, &form(""), None).await;
    rows.push(noted(&count, "open", &first));

    let again = menu(&mut session, &reader, &form(""), None).await;
    assert_eq!(again, first, "an unchanged page gives the same menu");
    rows.push(noted(&count, "menu, page unchanged", &again));

    let found = menu(&mut session, &reader, &form(""), Some("size")).await;
    rows.push(noted(&count, "menu with look_for", &found));
    // The menu for a page as it is, after one made for something in particular.
    let back = menu(&mut session, &reader, &form(""), None).await;
    rows.push(noted(&count, "menu, after a look_for one", &back));

    // A small act: an option is chosen in a drop-down of 12, and the page stays.
    let (before, after) = (form(""), form(""));
    let mut after = after;
    after.items[2].value = Some("Large".into());
    let difference = Difference::between(&before, &after);
    let said = format!("Chose \"Large\" in {} combobox \"Size\".", number(&found, "\"Size\""));
    count.reset();
    let small = format!(
        "{said}\n{}{}\n(Your menu numbers still work.)",
        difference.describe(&before, &after),
        session.changes(tab, &before, &after, &difference.changed_items, &[])
    );
    rows.push(noted(&count, "act, small (select 1 of 12 options)", &small));

    // A big act: the order is placed and another page comes up.
    let (before, after) = (before, done());
    let difference = Difference::between(&before, &after);
    let said = format!("Clicked {} button \"Place order\".", number(&first, "\"Place order\""));
    let big = format!(
        "{said}\n{}\n{}",
        difference.describe(&before, &after),
        menu(&mut session, &reader, &after, None).await
    );
    rows.push(noted(&count, "act, big (a new page)", &big));

    let asked =
        crate::tools::shortened(&menu::answer(&reader, &settings, &form(""), "What is the total?").await.unwrap());
    rows.push(noted(&count, "read with a question", &asked));

    count.reset();
    let plain: String = form("").text().chars().take(12_000).collect();
    rows.push(noted(&count, "read without a question", &plain));

    let long = menu(&mut session, &reader, &table(1), None).await;
    rows.push(noted(&count, "open, 2,000-row table", &long));
    let doubled = menu(&mut session, &reader, &table(2), None).await;
    rows.push(noted(&count, "open, 2,000-row table, each row followed by 2 identical lines", &doubled));

    count.reset();
    let long_text: String = table(1).text().chars().take(12_000).collect();
    rows.push(noted(&count, "read without a question, 2,000-row table", &long_text));

    for (name, page) in [("2,000-row table", table(0)), ("2,000-row table with repeated lines", table(2))] {
        let outline: usize = page.outline().iter().map(|l| l.chars().count() + 1).sum();
        println!(
            "| {name}, page as the reader sees it | | | | {outline} characters, against {} with every line |",
            every_line(&page)
        );
    }
    println!("| Flow | Reader calls | Bytes sent to the reader | Bytes back from the reader | Bytes the agent sees |");
    println!("| --- | ---: | ---: | ---: | ---: |");
    for row in &rows {
        println!("| {} | {} | {} | {} | {} |", row.flow, row.calls, row.sent, row.received, row.agent);
    }
    assert!(rows.iter().all(|r| r.agent > 0));
}
