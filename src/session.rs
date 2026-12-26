//! What the agent has been shown of each tab: the last page, the meaning of
//! its menu numbers, and its goal.

use crate::{
    config, menu,
    model::Client,
    snapshot::{Item, NodeKey, Page, cut},
};
use std::collections::HashMap;

/// What a menu number stands for.
#[derive(Clone)]
pub struct Offered {
    pub key: NodeKey,
    pub role: String,
    pub name: String,
    pub context: Option<String>,
}

#[derive(Default)]
struct Seen {
    page: Page,
    goal: String,
    offered: HashMap<u32, Offered>,
    numbers: HashMap<NodeKey, u32>,
    /// Menus already made for this tab, the latest last.
    menus: Vec<Menu>,
}

/// A menu that was made for one page, goal and search, kept for as long as the
/// page reads the same.
struct Menu {
    page: String,
    goal: String,
    look_for: Option<String>,
    text: String,
}

/// How many menus are kept for one tab.
const KEPT: usize = 4;

#[derive(Default)]
pub struct Session {
    seen: HashMap<i64, Seen>,
    /// The last menu number given out. None is ever reused, in any tab, so an
    /// old number can't hit a new thing.
    last_number: u32,
}

impl Session {
    /// Starts with nothing seen, numbering on from another session, so that its numbers mean nothing here.
    pub fn after(last_number: u32) -> Session {
        Session { last_number, ..Session::default() }
    }

    pub fn last_number(&self) -> u32 {
        self.last_number
    }

    pub fn forget(&mut self, tab: i64) {
        self.seen.remove(&tab);
    }

    pub fn goal(&self, tab: i64) -> String {
        self.seen.get(&tab).map_or_else(String::new, |s| s.goal.clone())
    }

    /// Sets the tab's goal, and says whether that changed it.
    pub fn set_goal(&mut self, tab: i64, goal: String) -> bool {
        let seen = self.seen.entry(tab).or_default();
        let changed = seen.goal != goal;
        seen.goal = goal;
        changed
    }

    /// The page the agent was last told about.
    pub fn page(&self, tab: i64) -> Page {
        self.seen.get(&tab).map_or_else(Page::default, |s| s.page.clone())
    }

    pub fn note_page(&mut self, tab: i64, page: Page) {
        self.seen.entry(tab).or_default().page = page;
    }

    /// What a menu number stands for.
    pub fn offered(&self, tab: i64, pick: u32) -> anyhow::Result<Offered> {
        if let Some(offered) = self.seen.get(&tab).and_then(|s| s.offered.get(&pick)) {
            return Ok(offered.clone());
        }
        match self.seen.iter().find(|(_, seen)| seen.offered.contains_key(&pick)) {
            Some((other, _)) => anyhow::bail!(
                "{pick} is on the menu of tab {other}, and the current tab is {tab}. Switch with tabs first."
            ),
            None => anyhow::bail!("{pick} was never on a menu. Call menu to get one."),
        }
    }

    /// The menu numbers this tab has given out, for things found by a locator.
    pub fn numbers(&self, tab: i64) -> &HashMap<NodeKey, u32> {
        static NONE: std::sync::OnceLock<HashMap<NodeKey, u32>> = std::sync::OnceLock::new();
        self.seen.get(&tab).map_or_else(|| NONE.get_or_init(HashMap::new), |s| &s.numbers)
    }

    /// A menu number now stands for this element, found again after a redraw.
    pub fn rebind(&mut self, tab: i64, pick: u32, offered: &Offered) {
        let seen = self.seen.entry(tab).or_default();
        seen.numbers.insert(offered.key.clone(), pick);
        seen.offered.insert(pick, offered.clone());
    }

    /// The menu for a page as it was captured: asks the reader, or gives the
    /// menu made before for the same page, goal and search.
    pub async fn menu(
        &mut self,
        reader: Option<&Client>,
        settings: &config::Menu,
        tab: i64,
        page: &Page,
        look_for: Option<&str>,
    ) -> String {
        let goal = match self.goal(tab) {
            g if g.is_empty() => "Get an overview of what this page is for and what can be done on it.".to_owned(),
            g => g,
        };
        if reader.is_some()
            && let Some(text) = self.cached(tab, page, &goal, look_for)
        {
            self.note_page(tab, page.clone());
            return text;
        }
        let choice = menu::choose(reader, settings, page, &goal, look_for).await;
        let mut out = format!("{} ({}), tab {tab}\n", cut(&page.title, 80), cut(&page.url, 120));
        let picks = choice.picks.iter().map(|(index, note)| self.offer(tab, page, *index, note));
        out.push_str(&crate::tools::menu_body(&choice, picks, page.items.len()));
        let text = out.trim_end().to_owned();
        if reader.is_some() {
            let menus = &mut self.seen.entry(tab).or_default().menus;
            if menus.len() == KEPT {
                menus.remove(0);
            }
            menus.push(Menu {
                page: page.fingerprint(),
                goal,
                look_for: look_for.map(str::to_owned),
                text: text.clone(),
            });
        }
        self.note_page(tab, page.clone());
        text
    }

    /// The menu made before for this page, goal and search, if there is one.
    /// Its numbers still mean the same things, as nothing was removed since.
    fn cached(&mut self, tab: i64, page: &Page, goal: &str, look_for: Option<&str>) -> Option<String> {
        let printed = page.fingerprint();
        let seen = self.seen.entry(tab).or_default();
        let found =
            seen.menus.iter().position(|m| m.look_for.as_deref() == look_for && m.goal == goal && m.page == printed)?;
        let text = seen.menus[found].text.clone();
        // Used again, so kept as the most recent.
        let menu = seen.menus.remove(found);
        seen.menus.push(menu);
        self.follow(tab, page);
        Some(text)
    }

    /// Points the tab's numbers at the things they name in this page, for a
    /// page that has the same content on other elements, as after a redraw.
    fn follow(&mut self, tab: i64, page: &Page) {
        let seen = self.seen.entry(tab).or_default();
        let keys: Vec<_> = seen
            .offered
            .values()
            .filter(|o| !page.items.iter().any(|i| i.key == o.key))
            .map(|o| o.key.clone())
            .collect();
        for key in keys {
            let Some(pick) = seen.numbers.get(&key).copied() else { continue };
            let Some(offered) = seen.offered.get(&pick) else { continue };
            let alike: Vec<usize> = page
                .items
                .iter()
                .enumerate()
                .filter(|(_, i)| i.role == offered.role && i.name == offered.name)
                .map(|(n, _)| n)
                .collect();
            // Only when one thing there is plainly the same.
            let [found] = alike[..] else { continue };
            let only = &page.items[found].key;
            let same = page.items[found].context.as_deref().is_none()
                || offered.context.as_deref().is_none()
                || page.items[found].context == offered.context;
            if !same {
                continue;
            }
            seen.numbers.remove(&key);
            seen.numbers.insert(only.clone(), pick);
            seen.offered.get_mut(&pick).expect("offered for a number").key = only.clone();
        }
    }

    /// Gives an item its number, the one it had before if it had one.
    fn offer(&mut self, tab: i64, page: &Page, index: usize, note: &str) -> String {
        let item = &page.items[index];
        let duplicate = page.items.iter().filter(|i| i.role == item.role && i.name == item.name).count() > 1;
        let next = self.last_number + 1;
        let seen = self.seen.entry(tab).or_default();
        let number = *seen.numbers.entry(item.key.clone()).or_insert(next);
        let offered = Offered {
            key: item.key.clone(),
            role: item.role.clone(),
            name: item.name.clone(),
            context: item.context.clone(),
        };
        seen.offered.insert(number, offered);
        self.last_number = self.last_number.max(number);
        menu::entry(number, item, note, duplicate)
    }

    /// Numbers a few things that have just appeared, without asking the reader.
    pub fn new_items(&mut self, tab: i64, new: &[usize]) -> String {
        let seen = self.seen.entry(tab).or_default();
        let page = std::mem::take(&mut seen.page);
        let mut lines: Vec<_> = new.iter().take(8).map(|&i| self.offer(tab, &page, i, "")).collect();
        if new.len() > 8 {
            lines.push(format!("({} more; ask menu)", new.len() - 8));
        }
        self.seen.entry(tab).or_default().page = page;
        lines.join("\n")
    }

    /// Says what a step changed in things that were there before, each on a line
    /// of its own: only the value, state or choices that differ, as the agent
    /// has seen the rest. What was just typed needs no repeating.
    pub fn changes(&mut self, tab: i64, before: &Page, after: &Page, changed: &[usize], typed: &[u32]) -> String {
        let numbers = &self.seen.entry(tab).or_default().numbers;
        let mut out = String::new();
        for &index in changed.iter().take(10) {
            let item = &after.items[index];
            let Some(number) = numbers.get(&item.key).filter(|n| !typed.contains(n)) else {
                continue;
            };
            let was = before.items.iter().find(|w| w.key == item.key);
            let said = was.map_or_else(|| item.settled(), |was| Item::changed(was, item));
            out.push_str(&format!("\n{number} is now: {said}"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Session;
    use crate::{
        config::Menu,
        measure::{self, Count, form, item},
        model::Client,
        snapshot::{Page, Piece},
    };

    const TAB: i64 = 1;

    async fn menu(session: &mut Session, reader: &Client, page: &Page, look_for: Option<&str>) -> String {
        session.menu(Some(reader), &Menu::default(), TAB, page, look_for).await
    }

    fn calls(count: &Count) -> usize {
        count.calls()
    }

    #[tokio::test]
    async fn a_page_that_reads_the_same_gives_the_menu_made_before() {
        let (reader, count) = measure::reader().await;
        let mut session = Session::default();
        session.set_goal(TAB, "place the order".into());
        count.reset();
        let first = menu(&mut session, &reader, &form(""), None).await;
        assert_eq!(calls(&count), 1);

        let again = menu(&mut session, &reader, &form(""), None).await;
        assert_eq!(again, first);
        assert_eq!(calls(&count), 1, "the reader was asked again for the same page");

        // The numbers on the kept menu still stand for the same things.
        let number: u32 =
            first.lines().find(|l| l.contains("Place order")).unwrap().split(' ').next().unwrap().parse().unwrap();
        assert_eq!(session.offered(TAB, number).unwrap().name, "Place order");

        // Another search, then another goal, each ask the reader once.
        let found = menu(&mut session, &reader, &form(""), Some("size")).await;
        assert_ne!(found, first);
        session.set_goal(TAB, "read the terms".into());
        assert_ne!(menu(&mut session, &reader, &form(""), None).await, first);
        assert_eq!(calls(&count), 3);

        // Back to the first goal, the page is as it was.
        session.set_goal(TAB, "place the order".into());
        assert_eq!(menu(&mut session, &reader, &form(""), None).await, first);
        assert_eq!(calls(&count), 3);

        // A field filled in is another page, read once, and remembered as well.
        let filled = form("ada@example.com");
        menu(&mut session, &reader, &filled, None).await;
        assert_eq!(calls(&count), 4);
        menu(&mut session, &reader, &filled, None).await;
        assert_eq!(calls(&count), 4, "the filled-in page is remembered too");
        assert_eq!(menu(&mut session, &reader, &form(""), None).await, first);
    }

    #[tokio::test]
    async fn the_same_page_in_another_tab_is_read_again() {
        let (reader, count) = measure::reader().await;
        let mut session = Session::default();
        count.reset();
        for tab in [1, 2] {
            session.menu(Some(&reader), &Menu::default(), tab, &form(""), None).await;
        }
        assert_eq!(calls(&count), 2);
    }

    #[tokio::test]
    async fn a_redrawn_page_keeps_its_numbers() {
        let (reader, count) = measure::reader().await;
        let mut session = Session::default();
        let mut redrawn = form("");
        for item in &mut redrawn.items {
            item.key.backend += 100;
        }
        let first = menu(&mut session, &reader, &form(""), None).await;
        count.reset();
        // The same words on other elements: the menu is given again, and its
        // numbers now name the new elements, so a change in them is told.
        assert_eq!(menu(&mut session, &reader, &redrawn, None).await, first);
        assert_eq!(calls(&count), 0);
        let number: u32 =
            first.lines().find(|l| l.contains("Email")).unwrap().split(' ').next().unwrap().parse().unwrap();
        assert_eq!(session.offered(TAB, number).unwrap().key, redrawn.items[1].key);
        let mut filled = redrawn.clone();
        filled.items[1].value = Some("ada@example.com".into());
        assert!(
            session
                .changes(TAB, &redrawn, &filled, &[1], &[])
                .contains("is now: textbox \"Email\" = \"ada@example.com\"")
        );
    }

    #[tokio::test]
    async fn only_a_few_menus_are_kept() {
        let (reader, count) = measure::reader().await;
        let mut session = Session::default();
        session.set_goal(TAB, "place the order".into());
        let first = menu(&mut session, &reader, &form(""), None).await;
        for n in 0..5 {
            let mut page = form("");
            page.url = format!("https://shop.example/{n}");
            menu(&mut session, &reader, &page, None).await;
        }
        count.reset();
        menu(&mut session, &reader, &form(""), None).await;
        assert_eq!(calls(&count), 1, "the first menu was let go");
        assert_ne!(menu(&mut session, &reader, &form(""), None).await, first.replace("shop.example/order", "x"));
    }

    #[test]
    fn a_change_is_told_by_what_differs() {
        let mut session = Session::default();
        let (before, mut after) = (form(""), form(""));
        after.items[2].value = Some("Large".into());
        // Every thing gets a number, 1 to 7 in the page's order.
        session.note_page(TAB, before.clone());
        session.new_items(TAB, &(0..7).collect::<Vec<_>>());
        let changed = |session: &mut Session, before: &Page, after: &Page, index: usize| {
            session.changes(TAB, before, after, &[index], &[])
        };
        let said = changed(&mut session, &before, &after, 2);
        assert_eq!(said, "\n3 is now: combobox \"Size\" = \"Large\"");
        let whole = format!("\n3 is now: {}", after.items[2].settled());
        assert!(whole.ends_with(']') && whole.len() > said.len() + 60, "{whole} vs {said}");

        // A tick, a cleared field, other choices, and another name.
        let mut page = form("ada@example.com");
        page.items[3].states = vec!["checked"];
        assert_eq!(changed(&mut session, &before, &page, 3), "\n4 is now: checkbox \"I agree\" (checked)");
        let filled = form("ada@example.com");
        page = filled.clone();
        page.items[1].value = None;
        assert_eq!(changed(&mut session, &filled, &page, 1), "\n2 is now: textbox \"Email\" is cleared");
        page = form("");
        page.items[2].options = vec!["Small".into(), "Large".into()];
        assert_eq!(changed(&mut session, &before, &page, 2), "\n3 is now: combobox \"Size\" [Small / Large]");
        page.items[2].options = vec![];
        assert_eq!(changed(&mut session, &before, &page, 2), "\n3 is now: combobox \"Size\" has no choices now");
        page = form("");
        page.items[4] = item(5, "button", "Place the order now", None, &[]);
        assert_eq!(changed(&mut session, &before, &page, 4), "\n5 is now: button \"Place the order now\"");

        // What was just typed is not repeated, and nor is what has no number.
        session.note_page(TAB, before.clone());
        assert!(session.changes(TAB, &before, &page, &[4], &[5]).is_empty());
        session.forget(TAB);
        assert!(session.changes(TAB, &before, &after, &[2], &[]).is_empty(), "no menu, no numbers");
    }

    #[test]
    fn the_outline_leaves_out_what_repeats() {
        let text = |t: &str| crate::measure::line(vec![Piece::Text(t.into())], false);
        let page = Page {
            title: "T".into(),
            lines: vec![
                text("Sizes"),
                text("Sizes"),
                text(" "),
                text("Sizes"),
                text("Colours"),
                text(""),
                text(""),
                text("Red"),
            ],
            ..Default::default()
        };
        assert_eq!(page.outline(), ["Sizes (x3)", "Colours", "Red"]);
        assert_eq!(page.fingerprint(), "T\n\nSizes\nSizes\n \nSizes\nColours\n\n\nRed\n");
        let again = page.outline();
        let mut other = page.clone();
        other.title = "Other".into();
        assert_ne!(other.fingerprint(), page.fingerprint());
        assert_eq!(page.outline(), again);

        // A line in view, then one below the window: the marker is still there.
        let mut scrolling =
            Page { title: "S".into(), lines: vec![text("Top"), text("Low")], scrolls: true, ..Default::default() };
        scrolling.lines[1].in_view = false;
        assert_eq!(scrolling.outline(), ["Top", "--- not in the window right now ---", "Low"]);

        // Pages that print the same once left out are still told apart.
        let mut one = Page { title: "T".into(), lines: vec![text("Sizes (x2)")], ..Default::default() };
        let two = Page { title: "T".into(), lines: vec![text("Sizes"), text("Sizes")], ..Default::default() };
        assert_eq!(one.outline(), two.outline());
        assert_ne!(one.fingerprint(), two.fingerprint());
        one.lines.push(text(" "));
        assert_eq!(one.outline().len(), 1);
        assert_ne!(one.fingerprint(), two.fingerprint());
        let mut blank = two.clone();
        blank.lines.insert(1, text(""));
        assert_eq!(blank.outline(), two.outline());
        assert_ne!(blank.fingerprint(), two.fingerprint());
    }
}
