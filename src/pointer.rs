//! RFC 6901 JSON Pointer: picks one node out of a page whose text is JSON.

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// The node that `pointer` names in the JSON document `text`, or the whole
/// document when it is empty. A string comes back as it is; anything else in
/// JSON form, on more lines.
pub fn node(text: &str, pointer: &str) -> Result<String> {
    let document: Value = serde_json::from_str(text.trim()).context("it is not JSON")?;
    Ok(render(at(&document, pointer)?))
}

fn at<'a>(document: &'a Value, pointer: &str) -> Result<&'a Value> {
    if pointer.is_empty() {
        return Ok(document);
    }
    if !pointer.starts_with('/') {
        bail!("\"{pointer}\" is not a JSON Pointer: one starts with /, as /files/0/name does");
    }
    let mut node = document;
    let mut seen: Vec<&str> = Vec::new();
    for raw in pointer[1..].split('/') {
        let at = |what: &str| format!("\"{raw}\" is not in {}: it {what}", place(&seen));
        let missing = || at(&what(node));
        node = match node {
            Value::Object(map) => map.get(&unescape(raw)?).with_context(missing)?,
            Value::Array(items) => index(raw)?.and_then(|i| items.get(i)).with_context(missing)?,
            _ => bail!("{}", missing()),
        };
        seen.push(raw);
    }
    Ok(node)
}

/// The part of the pointer walked so far, as the agent wrote it.
fn place(seen: &[&str]) -> String {
    if seen.is_empty() { "the document".to_owned() } else { format!("the document's \"/{}\"", seen.join("/")) }
}

/// An array index as RFC 6901 reads it: `0`, or digits with no zero in front.
fn index(token: &str) -> Result<Option<usize>> {
    let digits = !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit());
    let leading_zero = token.len() > 1 && token.starts_with('0');
    if digits && !leading_zero {
        return Ok(token.parse().ok());
    }
    bail!("\"{token}\" does not name an item of an array: an index is 0, or digits with no zero in front")
}

fn unescape(token: &str) -> Result<String> {
    let mut out = String::new();
    let mut chars = token.chars();
    while let Some(c) = chars.next() {
        match c {
            '~' => match chars.next() {
                Some('0') => out.push('~'),
                Some('1') => out.push('/'),
                _ => bail!("\"~\" in a JSON Pointer is followed by 0 or 1, as in /a~1b"),
            },
            _ => out.push(c),
        }
    }
    Ok(out)
}

fn what(node: &Value) -> String {
    match node {
        Value::Object(map) => {
            let keys: Vec<_> = map.keys().take(8).map(String::as_str).collect();
            format!("has {} keys: {}", map.len(), keys.join(", "))
        }
        Value::Array(items) => format!("is an array of {}", items.len()),
        other => format!("is {other}"),
    }
}

fn render(node: &Value) -> String {
    match node {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::node;

    const PAGE: &str =
        "{\"files\":[{\"name\":\"a.txt\",\"size\":12},{\"name\":\"b.txt\"}],\"total\":2,\"flag\":true,\"note\":null}";

    #[test]
    fn the_root_is_the_whole_document_on_more_lines() {
        assert_eq!(
            node(PAGE, "").unwrap(),
            "{\n  \"files\": [\n    {\n      \"name\": \"a.txt\",\n      \"size\": 12\n    },\n    {\n      \"name\": \"b.txt\"\n    }\n  ],\n  \"total\": 2,\n  \"flag\": true,\n  \"note\": null\n}"
        );
        assert_eq!(node(" [1, 2] ", "").unwrap(), "[\n  1,\n  2\n]");
    }

    #[test]
    fn a_nested_key_an_array_item_and_scalars() {
        assert_eq!(node(PAGE, "/files/0/name").unwrap(), "a.txt");
        assert_eq!(node(PAGE, "/files/1").unwrap(), "{\n  \"name\": \"b.txt\"\n}");
        assert_eq!(node(PAGE, "/total").unwrap(), "2");
        assert_eq!(node(PAGE, "/flag").unwrap(), "true");
        assert_eq!(node(PAGE, "/note").unwrap(), "null");
        assert_eq!(node("\"just text\"", "").unwrap(), "just text");
    }

    #[test]
    fn the_escapes_name_a_key_with_a_slash_or_a_tilde() {
        assert_eq!(node("{\"a/b\":1,\"m~n\":2}", "/a~1b").unwrap(), "1");
        assert_eq!(node("{\"a/b\":1,\"m~n\":2}", "/m~0n").unwrap(), "2");
        assert_eq!(node("{\"\":3}", "/").unwrap(), "3");
        assert!(node("{\"a/b\":1}", "/a~2b").unwrap_err().to_string().contains("~"));
    }

    #[test]
    fn a_missing_node_says_what_is_there() {
        let said = |pointer: &str| node(PAGE, pointer).unwrap_err().to_string();
        assert_eq!(
            said("/files/0/size2"),
            "\"size2\" is not in the document's \"/files/0\": it has 2 keys: name, size"
        );
        assert_eq!(said("/nada"), "\"nada\" is not in the document: it has 4 keys: files, total, flag, note");
        assert_eq!(said("/files/5"), "\"5\" is not in the document's \"/files\": it is an array of 2");
        // An index with a zero in front names no item, as RFC 6901 reads it.
        for token in ["/files/01", "/files/+1", "/files/-"] {
            assert!(said(token).contains("does not name an item"), "{token}");
        }
        assert_eq!(said("/total/x"), "\"x\" is not in the document's \"/total\": it is 2");
    }

    #[test]
    fn a_page_that_is_not_json_and_a_pointer_that_is_not_one_are_said() {
        let error = node("<html>Mug Shop</html>", "/files/0/name").unwrap_err().to_string();
        assert!(error.ends_with("it is not JSON"), "{error}");
        let error = node(PAGE, "files/0").unwrap_err().to_string();
        assert!(error.contains("not a JSON Pointer"), "{error}");
    }
}
