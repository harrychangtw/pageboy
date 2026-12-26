//! Finding a thing by what it is, when its menu number may no longer hold:
//! the page is read again and the locator is matched against what is there now.

use crate::{
    snapshot::{Item, NodeKey, Page, cut},
    tools::Step,
};
use serde::Deserialize;
use std::collections::HashMap;

/// A menu number, or a thing found by what it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Pick(u32),
    Locator(Locator),
}

impl Target {
    /// What a step points at, or why it cannot.
    pub fn of(step: &Step) -> anyhow::Result<Option<Target>> {
        match (&step.pick, &step.locator) {
            (Some(_), Some(_)) => anyhow::bail!("give pick or locator, not both"),
            (Some(pick), None) => Ok(Some(Target::Pick(*pick))),
            (None, locator) => Ok(locator.clone().map(Target::Locator)),
        }
    }
}

/// `role` and `name` together, either alone, or `text`: a part of a name, a
/// field's content or a row.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Locator {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
}

impl Locator {
    /// The locator itself, or why the fields given are no use.
    pub fn checked(self) -> anyhow::Result<Locator> {
        let empty = |t: &Option<String>| t.as_ref().is_none_or(|t| t.trim().is_empty());
        if [&self.role, &self.name, &self.text].iter().all(|t| empty(t)) {
            anyhow::bail!("a locator needs a role, a name or a text");
        }
        Ok(self)
    }
}

impl std::fmt::Display for Locator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts: Vec<String> = [("role", &self.role), ("name", &self.name), ("text", &self.text)]
            .iter()
            .filter_map(|(field, value)| value.as_ref().map(|v| format!("{field} \"{}\"", cut(v.trim(), 60))))
            .collect();
        write!(f, "{}", parts.join(", "))
    }
}

/// A thing on the page as it is now.
#[derive(Clone, Debug)]
pub struct Found {
    pub key: NodeKey,
    pub role: String,
    pub name: String,
    /// Its number on a menu, when it has one.
    pub pick: Option<u32>,
}

impl Found {
    /// How the agent is told which thing this is.
    pub fn label(&self) -> String {
        match self.pick {
            Some(pick) => format!("{pick} {} \"{}\"", self.role, cut(&self.name, 60)),
            None => format!("{} \"{}\"", self.role, cut(&self.name, 60)),
        }
    }
}

fn folded(text: &str) -> String {
    text.trim().to_lowercase()
}

impl Locator {
    /// The one thing on the page that this names. An exact name wins over a
    /// part of one, and anything less than one clear answer is an error that
    /// says what is close.
    pub fn find(&self, page: &Page, numbers: &HashMap<NodeKey, u32>) -> Result<Found, String> {
        let role = self.role.as_ref().map(|r| folded(r));
        let name = self.name.as_ref().map(|n| folded(n));
        let text = self.text.as_ref().map(|t| folded(t));
        let by_role = |item: &Item| role.as_ref().is_none_or(|r| folded(&item.role) == *r);
        // A whole name, with the text found somewhere in the thing.
        let exact = |item: &Item| {
            name.as_ref().is_none_or(|n| folded(&item.name) == *n)
                && text.as_ref().is_none_or(|t| {
                    [&item.name, item.value.as_deref().unwrap_or(""), item.context.as_deref().unwrap_or("")]
                        .iter()
                        .any(|f| folded(f).contains(t))
                })
        };
        let part = |item: &Item| {
            name.as_ref().is_none_or(|n| folded(&item.name).contains(n))
                && text.as_ref().is_none_or(|t| {
                    [&item.name, item.value.as_deref().unwrap_or(""), item.context.as_deref().unwrap_or("")]
                        .iter()
                        .any(|f| folded(f).contains(t))
                })
        };
        let one = |matches: &[usize], pool: &[Item]| match matches {
            [only] => Some(Found {
                key: pool[*only].key.clone(),
                role: pool[*only].role.clone(),
                name: pool[*only].name.clone(),
                pick: None,
            }),
            _ => None,
        };

        let pool: Vec<Item> = page.items.iter().filter(|i| by_role(i)).cloned().collect();
        let matched = |keep: &dyn Fn(&Item) -> bool| -> Vec<usize> {
            pool.iter().enumerate().filter(|(_, i)| keep(i)).map(|(n, _)| n).collect()
        };
        let mut found = one(&matched(&exact), &pool);
        if found.is_none() {
            let near = matched(&part);
            found = one(&near, &pool);
            if found.is_none() && !near.is_empty() {
                return Err(format!(
                    "{} things match {self}, so one must be named more closely: {}",
                    near.len(),
                    list(&pool, &near, numbers)
                ));
            }
        }
        match found {
            Some(mut found) => {
                found.pick = numbers.get(&found.key).copied();
                Ok(found)
            }
            None => {
                let near = nearest(&pool, self.name.as_deref().or(self.text.as_deref()).unwrap_or(""));
                Err(match near.is_empty() {
                    true => format!("Nothing on the page matches {self}."),
                    false => format!("Nothing on the page matches {self}. Closest: {}", list(&pool, &near, numbers)),
                })
            }
        }
    }
}

/// The things nearest to what was looked for, by the pairs of letters they share.
fn nearest(pool: &[Item], wanted: &str) -> Vec<usize> {
    let pairs = |t: &str| folded(t).chars().zip(folded(t).chars().skip(1)).collect::<Vec<_>>();
    let wanted = pairs(wanted);
    let mut near: Vec<(usize, usize)> = pool
        .iter()
        .enumerate()
        .filter(|(_, i)| !i.name.is_empty())
        .map(|(n, i)| (n, pairs(&i.name).iter().filter(|p| wanted.contains(p)).count()))
        .collect();
    near.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    near.into_iter().map(|(n, _)| n).collect()
}

/// Up to five things, each with its menu number where it has one.
fn list(pool: &[Item], at: &[usize], numbers: &HashMap<NodeKey, u32>) -> String {
    at.iter()
        .take(5)
        .map(|&n| {
            let item = &pool[n];
            let number = match numbers.get(&item.key) {
                Some(pick) => format!("{pick} "),
                None => String::new(),
            };
            let name = if item.name.is_empty() { String::new() } else { format!(" \"{}\"", cut(&item.name, 40)) };
            format!("{number}{}{name}", item.role)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    type Numbers = HashMap<NodeKey, u32>;

    fn item(backend: i64, role: &str, name: &str, in_view: bool) -> Item {
        Item {
            key: NodeKey { session: None, backend },
            role: role.into(),
            name: name.into(),
            value: None,
            states: vec![],
            options: vec![],
            href: None,
            in_view,
            in_dialog: false,
            context: None,
        }
    }

    /// Items whose menu numbers are 1, 2 and so on.
    #[allow(clippy::type_complexity)]
    fn made(names: &[(&str, &str, bool)]) -> (Page, Numbers) {
        let mut page = Page::default();
        let mut numbers = Numbers::new();
        for (role, name, in_view) in names {
            let n = page.items.len() as i64 + 1;
            page.items.push(item(n, role, name, *in_view));
            numbers.insert(page.items.last().unwrap().key.clone(), n as u32);
        }
        (page, numbers)
    }

    fn find(locator: Value, page: &Page, numbers: &Numbers) -> Result<Found, String> {
        serde_json::from_value::<Locator>(locator).unwrap().checked().unwrap().find(page, numbers)
    }

    #[test]
    fn a_name_is_matched_exactly_then_as_a_unique_part() {
        let (page, numbers) = made(&[
            ("button", "Checkout", false),
            ("button", "Checkout now", false),
            ("button", "Add to cart", true),
            ("text", "", true),
        ]);
        // An exact name wins over a longer one that holds it, in view or not.
        let found = find(json!({ "name": "Checkout" }), &page, &numbers).unwrap();
        assert_eq!((found.name.as_str(), found.pick), ("Checkout", Some(1)));
        assert_eq!(find(json!({ "name": "checkout NOW" }), &page, &numbers).unwrap().name, "Checkout now");
        assert_eq!(find(json!({ "text": "to cart" }), &page, &numbers).unwrap().name, "Add to cart");
        // A part found in two names is not chosen, even when one is in view and the other is not.
        let near = find(json!({ "name": "ckout" }), &page, &numbers).unwrap_err();
        assert_eq!(
            near,
            "2 things match name \"ckout\", so one must be named more closely: 1 button \"Checkout\", 2 button \"Checkout now\""
        );
        // Two alike things are never chosen between, whether or not they are in view.
        let (same, numbers) = made(&[("button", "Terms", false), ("button", "Terms", true)]);
        assert!(find(json!({ "name": "Terms" }), &same, &numbers).is_err());
    }

    #[test]
    fn a_role_narrows() {
        let (page, numbers) = made(&[("link", "Terms", false), ("button", "Terms", false), ("button", "Pay", true)]);
        assert_eq!(find(json!({ "role": "Button", "name": "Terms" }), &page, &numbers).unwrap().pick, Some(2));
        assert_eq!(find(json!({ "role": "link", "name": "Terms" }), &page, &numbers).unwrap().pick, Some(1));
        assert!(find(json!({ "name": "Terms" }), &page, &numbers).is_err());
        assert_eq!(find(json!({ "name": "Pay" }), &page, &numbers).unwrap().role, "button");
        let many = find(json!({ "role": "button" }), &page, &numbers).unwrap_err();
        assert_eq!(
            many,
            "2 things match role \"button\", so one must be named more closely: 2 button \"Terms\", 3 button \"Pay\""
        );
    }

    #[test]
    fn nothing_matching_says_what_is_close() {
        let (page, numbers) = made(&[("button", "Checkout", false), ("link", "Cart", true), ("text", "", true)]);
        assert_eq!(
            find(json!({ "name": "Chekout" }), &page, &numbers).unwrap_err(),
            "Nothing on the page matches name \"Chekout\". Closest: 1 button \"Checkout\", 2 link \"Cart\""
        );
        // The nearest come first, not the first on the page.
        let (far, numbers) =
            made(&[("button", "Settings", false), ("link", "Open cart", false), ("button", "Checkout", false)]);
        assert_eq!(
            find(json!({ "name": "Checkout now" }), &far, &numbers).unwrap_err(),
            "Nothing on the page matches name \"Checkout now\". Closest: 3 button \"Checkout\", 1 button \"Settings\", 2 link \"Open cart\""
        );
        // A whole role is not enough when the text is not found in it.
        let (one, numbers) = made(&[("button", "Reload", true), ("link", "Cart 7", true)]);
        assert_eq!(
            find(json!({ "role": "button", "text": "Cart 7" }), &one, &numbers).unwrap_err(),
            "Nothing on the page matches role \"button\", text \"Cart 7\". Closest: 1 button \"Reload\""
        );
        assert_eq!(
            find(json!({ "role": "button", "name": "Cart" }), &page, &numbers).unwrap_err(),
            "Nothing on the page matches role \"button\", name \"Cart\". Closest: 1 button \"Checkout\""
        );
        assert_eq!(
            find(json!({ "role": "heading" }), &page, &numbers).unwrap_err(),
            "Nothing on the page matches role \"heading\"."
        );
        let (empty, numbers) = made(&[]);
        assert_eq!(
            find(json!({ "text": "any" }), &empty, &numbers).unwrap_err(),
            "Nothing on the page matches text \"any\"."
        );
    }

    #[test]
    fn a_locator_needs_something_to_go_on() {
        for locator in [json!({}), json!({ "name": " " }), json!({ "text": "" })] {
            assert!(serde_json::from_value::<Locator>(locator).unwrap().checked().is_err());
        }
        assert!(serde_json::from_value::<Locator>(json!({ "id": "x" })).is_err());
        assert!(serde_json::from_value::<Locator>(json!({ "role": "", "text": "x" })).is_ok());
        let shown = serde_json::from_value::<Locator>(json!({ "role": "link", "text": "A B" })).unwrap();
        assert_eq!(shown.to_string(), "role \"link\", text \"A B\"");
    }
}
