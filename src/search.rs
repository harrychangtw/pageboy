//! The `search` tool: Google's AI mode, read from its page once the reply
//! has stopped growing.

use crate::snapshot::{best_end, cut};
use anyhow::{Result, bail};
use serde::Deserialize;

/// The most a query may be long, in characters.
pub const LONGEST: usize = 500;

/// Where the AI mode page for a query lives. Tests point it at their own page.
const PAGE: &str = "https://www.google.com/search?udm=50&q={q}";

/// The AI mode address for a query: the query as a form sends it, in ASCII.
pub fn address(query: &str) -> String {
    let mut encoded = String::new();
    for byte in query.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => encoded.push(byte as char),
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    std::env::var("PAGEBOY_SEARCH_URL").unwrap_or_else(|_| PAGE.to_owned()).replace("{q}", &encoded)
}

/// What `search.js` hands back from the page.
#[derive(Deserialize)]
pub struct Found {
    /// The reply's text, without its chips and sources.
    text: String,
    /// The start of the page's text, which names what a page without a reply shows.
    shown: String,
    links: Vec<Link>,
    /// The sites named by the citation chips in the answer.
    labels: Vec<String>,
    /// True when the wait ran out while the reply was still growing.
    #[serde(default)]
    growing: bool,
}

#[derive(Deserialize)]
struct Link {
    title: String,
    url: String,
}

/// What a page that holds no answer shows.
fn barrier(shown: &str) -> Option<&'static str> {
    let shown = shown.to_lowercase();
    if ["unusual traffic", "not a robot", "recaptcha"].iter().any(|w| shown.contains(w)) {
        Some("a robot check")
    } else if ["before you continue", "consent.google.com", "reject all"].iter().any(|w| shown.contains(w)) {
        Some("a consent page")
    } else {
        None
    }
}

/// Why a page shows no answer and can't be asked for one, when it shows a
/// robot check or asks for consent first. Nothing on such a page is clicked.
pub fn refused(shown: &str, page: &str) -> Option<String> {
    let what = match barrier(shown) {
        Some(what) => what,
        None if page.starts_with("https://www.google.com/sorry") => "a robot check",
        None if page.starts_with("https://consent.google.com/") => "a consent page",
        None => return None,
    };
    Some(format!(
        "Google showed {what}, not an answer, and nothing was clicked. Ask the user to open the tab and deal with it: \
         {page}"
    ))
}

impl Found {
    /// The answer and its sources, or why the page gives none.
    pub fn answer(&self, page: &str) -> Result<String> {
        if let Some(why) = refused(&self.shown, page) {
            bail!("{why}");
        }
        let text = self.text.chars().filter(|c| *c != '\u{2060}').collect::<String>();
        // Up to the reply's heading, the page repeats the question and names the conversation.
        let text = text.trim_start();
        let text = match text.lines().take(5).position(|line| line.starts_with("AI Mode reply")) {
            Some(line) => text.lines().skip(line + 1).collect::<Vec<_>>().join("\n"),
            None => text.to_owned(),
        };
        let text = text.trim();
        if text.is_empty() {
            let shown = cut(self.shown.trim(), 160);
            bail!(
                "Google showed no answer for this query ({}). Nothing was clicked. Open the tab to see it: {page}",
                first_line(&shown)
            );
        }
        // A citation chip shows its site's name on a line of its own, and how many more sources it stands for.
        let names: Vec<&str> = self.labels.iter().map(String::as_str).collect();
        let text = text
            .lines()
            .filter(|line| {
                let line = line.trim();
                !(line.chars().count() <= 60
                    && (names.contains(&line)
                        || line.strip_prefix('+').is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let sources = self.sources();
        let list = if sources.is_empty() { String::new() } else { format!("\n\nSources:\n{}", sources.join("\n")) };
        let mut late = String::new();
        if self.growing {
            late = "\n(The answer was still being written after 15 seconds. Call read on the tab for the rest.)"
                .to_owned();
        }
        // Room for the footers, whose number of characters varies a little.
        let size = crate::tools::PIECE.saturating_sub(list.chars().count() + late.chars().count() + 100);
        let (text, footer) = match room(&text, size) {
            (text, 0) => (text.to_owned(), String::new()),
            (text, more) => (
                text.to_owned(),
                format!("\n(Cut: {more} characters are left out. Call read on the tab for the rest.)"),
            ),
        };
        Ok(format!("{text}{footer}{late}{list}"))
    }

    /// Up to ten sources as `title: address`, each address once.
    fn sources(&self) -> Vec<String> {
        let mut seen: Vec<&str> = vec![];
        let mut lines = vec![];
        for link in self.links.iter().filter(|l| !l.title.is_empty()) {
            if seen.contains(&link.url.as_str()) {
                continue;
            }
            seen.push(&link.url);
            lines.push(format!("{}: {}", link.title.lines().next().unwrap_or("").trim(), link.url));
        }
        lines.truncate(10);
        lines
    }
}

/// The first line of what a page showed, for a message that names it.
fn first_line(shown: &str) -> &str {
    shown.lines().next().unwrap_or_default()
}

/// `text` cut to `most` characters when it is longer, with how many are left out.
fn room(text: &str, most: usize) -> (&str, usize) {
    let total = text.chars().count();
    match text.char_indices().nth(most) {
        Some((at, _)) => {
            let head = &text[..best_end(&text[..at], most)];
            (head, total - head.chars().count())
        }
        None => (text, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::{LONGEST, address};
    use crate::search::Found;

    fn page(text: &str, shown: &str, links: serde_json::Value) -> Found {
        serde_json::from_value(serde_json::json!({ "text": text, "shown": shown, "links": links, "labels": [] }))
            .unwrap()
    }

    #[test]
    fn a_query_is_sent_as_a_form_sends_it() {
        assert_eq!(
            address("Rust async tokio tutorial"),
            "https://www.google.com/search?udm=50&q=Rust+async+tokio+tutorial"
        );
        assert_eq!(address("a&b=c d/e?f+50%"), "https://www.google.com/search?udm=50&q=a%26b%3Dc+d%2Fe%3Ff%2B50%25");
        assert_eq!(address("教學"), "https://www.google.com/search?udm=50&q=%E6%95%99%E5%AD%B8");
        // Text as the page shows it is read as text, whatever is on either side of it.
        assert!(address("  two words ").ends_with("q=++two+words+"));
        // What is over the limit is still sent as it is; the tool refuses it first.
        assert_eq!(address(&"字".repeat(LONGEST)).chars().filter(|c| *c == '%').count(), LONGEST * 3);
    }

    #[test]
    fn the_sources_are_listed_once_each_and_ten_at_most() {
        let link = |title: &str, url: &str| serde_json::json!({ "title": title, "url": url });
        let found = page(
            "Answer.",
            "AI Mode",
            serde_json::json!([
                link("Tokio.rs", "https://www.google.com/goto?url=a"),
                link("Tutorial | Tokio", "https://www.google.com/goto?url=b"),
                link("Second\nsource", "https://www.google.com/goto?url=c"),
                link("Tokio.rs", "https://www.google.com/goto?url=a"),
                link("", "https://www.google.com/goto?url=d"),
            ]),
        );
        assert_eq!(
            found.answer("https://www.google.com/search?udm=50&q=x").unwrap(),
            "Answer.\n\nSources:\nTokio.rs: https://www.google.com/goto?url=a\nTutorial | Tokio: \
             https://www.google.com/goto?url=b\nSecond: https://www.google.com/goto?url=c"
        );
        // A reply with no source has no list.
        assert_eq!(
            page("Answer.", "", serde_json::json!([])).answer("https://www.google.com/search?udm=50&q=x").unwrap(),
            "Answer."
        );
        // Ten at most, and the first ten.
        let many = serde_json::Value::Array(
            (0..14).map(|n| link(&format!("S{n}"), &format!("https://www.google.com/goto?url={n}"))).collect(),
        );
        let answer = page("Answer.", "", many).answer("https://www.google.com/search?udm=50&q=x").unwrap();
        assert_eq!(answer.matches("https://").count(), 10);
        assert!(answer.contains("S9: ") && !answer.contains("S10"), "{answer}");
    }

    #[test]
    fn a_reply_is_the_answer_without_its_heading() {
        let found = page(
            "AI Mode conversation: Rust\nRust\nAI Mode reply for Rust\n\nFirst\u{2060} line.\nSecond line.\n",
            "",
            serde_json::json!([]),
        );
        assert_eq!(found.answer("https://www.google.com/search?udm=50&q=x").unwrap(), "First line.\nSecond line.");
        // A reply that does not start with that heading is kept whole.
        assert_eq!(
            page("Plain reply", "", serde_json::json!([])).answer("https://www.google.com/search?udm=50&q=x").unwrap(),
            "Plain reply"
        );
    }

    #[test]
    fn a_chips_own_lines_are_dropped() {
        let mut found = page(
            "The capital of Australia is Canberra.\nAustralia\n+1\nCanberra\n+12\nNext step.\n",
            "",
            serde_json::json!([]),
        );
        found.labels = vec!["Australia".into(), "Canberra".into()];
        // The site's name goes only where it stands alone on a line, with the count that follows a chip.
        assert_eq!(
            found.answer("https://www.google.com/search?udm=50&q=x").unwrap(),
            "The capital of Australia is Canberra.\nNext step."
        );
        // Without the labels, the count alone is dropped and nothing else is.
        found.labels = vec![];
        assert_eq!(
            found.answer("https://www.google.com/search?udm=50&q=x").unwrap(),
            "The capital of Australia is Canberra.\nAustralia\nCanberra\nNext step."
        );
    }

    #[test]
    fn a_page_that_blocks_or_shows_nothing_is_named() {
        let page = "https://www.google.com/search?udm=50&q=x";
        let why = |shown: &str, page: &str| {
            self::page("", shown, serde_json::json!([])).answer(page).unwrap_err().to_string()
        };
        let robot = why("Our systems have detected unusual traffic from your computer network.", page);
        assert_eq!(
            robot,
            "Google showed a robot check, not an answer, and nothing was clicked. Ask the user to open the tab and deal \
             with it: https://www.google.com/search?udm=50&q=x"
        );
        assert!(why("Before you continue to Google Search", page).starts_with("Google showed a consent page,"));
        assert!(why("", "https://consent.google.com/x").starts_with("Google showed a consent page,"));
        assert!(why("AI Mode", "https://www.google.com/sorry/index?q=x").starts_with("Google showed a robot check,"));
        // A reply still being written when the wait ran out says so.
        let mut growing = self::page("Half an answer.", "", serde_json::json!([]));
        growing.growing = true;
        assert_eq!(
            growing.answer("https://www.google.com/search?udm=50&q=x").unwrap(),
            "Half an answer.\n(The answer was still being written after 15 seconds. Call read on the tab for the rest.)"
        );
        let empty = why("AI Mode\nAll\nImages\nSign in", page);
        assert!(
            empty.starts_with(
                "Google showed no answer for this query (AI Mode). Nothing was clicked. Open the tab to see it:"
            ),
            "{empty}"
        );
    }

    #[test]
    fn a_long_answer_is_cut_at_a_sentence_and_its_sources_kept() {
        let sentence = "A sentence that is long enough to be counted. ";
        let text: String = std::iter::repeat_n(sentence, 700).collect();
        let link = serde_json::json!({ "title": "Source", "url": "https://www.google.com/goto?url=a", "named": true });
        let answer =
            page(&text, "", serde_json::json!([link])).answer("https://www.google.com/search?udm=50&q=x").unwrap();
        assert!(answer.ends_with("\n(Cut: 20378 characters are left out. Call read on the tab for the rest.)\n\nSources:\nSource: https://www.google.com/goto?url=a"), "{}", &answer[answer.len() - 200..]);
        // The whole answer with its sources fits in a piece of the size `read` returns by default.
        assert!(answer.chars().count() <= crate::tools::PIECE, "{}", answer.chars().count());
    }
}
