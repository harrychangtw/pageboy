//! Prints and guards the bytes the agent is sent without asking: the tool list
//! and the largest menus. The limits sit a little above what is measured, so a
//! change that adds a lot shows up as a failed test.
//!
//! The numbers are printed by `cargo test sizes -- --nocapture`.

/// A little above what is measured today. `tools/list` is sent with every request the agent makes.
const TOOL_LIST: usize = 3700;
const MENU: usize = 1900;
const FOOTER: usize = 200;

use crate::{
    menu::{self, Choice},
    snapshot::{Item, NodeKey, Page},
    tools,
};

fn bytes(text: &str) -> usize {
    text.len()
}

fn choice(summary: &str, missing: &str, picks: &[usize], by_rules: Option<&str>) -> Choice {
    Choice {
        summary: summary.to_owned(),
        picks: picks.iter().map(|&i| (i, "x".repeat(80))).collect(),
        missing: missing.to_owned(),
        by_rules: by_rules.map(str::to_owned),
    }
}

fn page(items: usize) -> Page {
    let items = (0..items)
        .map(|n| Item {
            key: NodeKey { session: None, backend: n as i64 },
            role: "button".into(),
            name: format!("Download the quarterly report for region {n}, with all its appendices"),
            value: None,
            states: vec![],
            options: vec![],
            href: None,
            in_view: true,
            in_dialog: false,
            context: Some(format!("Row {n} of the quarterly reports")),
        })
        .collect();
    Page {
        title: "t".repeat(200),
        url: format!("https://example.test/{}", "p".repeat(200)),
        items,
        ..Default::default()
    }
}

/// One line per pick, as `offer` writes them.
fn entries<'a>(page: &'a Page, picks: &'a [(usize, String)]) -> impl Iterator<Item = String> + 'a {
    picks.iter().enumerate().map(move |(n, (index, note))| menu::entry(n as u32 + 1, &page.items[*index], note, true))
}

fn menu(page: &Page, choice: &Choice) -> usize {
    let mut text =
        format!("{} ({}), tab 1\n", crate::snapshot::cut(&page.title, 80), crate::snapshot::cut(&page.url, 120));
    text.push_str(&tools::menu_body(choice, entries(page, &choice.picks), page.items.len()));
    bytes(text.trim_end())
}

#[test]
fn tool_list() {
    let list = tools::list();
    for tool in list.as_array().unwrap() {
        println!("tool {} {} bytes", tool["name"].as_str().unwrap(), bytes(&serde_json::to_string(tool).unwrap()));
    }
    println!("tools/list {} bytes", bytes(&serde_json::to_string(&list).unwrap()));
    assert!(bytes(&serde_json::to_string(&list).unwrap()) <= TOOL_LIST, "the tool list is too large");
}

#[test]
fn menus() {
    let page = page(300);
    let one = menu(&page, &choice(&"s".repeat(600), &"m".repeat(200), &[0, 1, 2], None));
    println!("menu, one reader answer, 3 picks {one} bytes");
    assert!(one <= MENU, "the largest menu grew");

    let parts = (0..4).map(|n| choice(&format!("{}{n}", "s".repeat(600)), &"m".repeat(200), &[n], None)).collect();
    let merged = menu::merge(parts, 12);
    let merged = menu(&page, &merged);
    println!("menu, 4 parts merged {merged} bytes");
    assert!(merged <= MENU, "a merged menu is no larger than one answer's");

    let failure = "the reader failed: https://example.test/v1/chat/completions answered 400 Bad Request: ".to_owned()
        + &"{\"error\":{\"message\":\"context_length_exceeded: the page is too long for this model\"}}".repeat(4)
        + "\nCaused by:\n  a second line that says more";
    let footer = format!("\n(picked by simple rules, as {})", tools::rules_reason(&failure));
    println!("menu footer, reader failure {} bytes", bytes(&footer));
    assert!(bytes(&footer) <= FOOTER, "the footer grew");
}
