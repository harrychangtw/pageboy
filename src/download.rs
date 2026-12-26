//! Saving a file for the agent. The bytes come from the page, which fetched them
//! with its own session; what happens on disk is decided here.

use anyhow::{Result, bail};
use std::{
    fs::{OpenOptions, Permissions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// The most a file name may take, in bytes, so that it fits whatever file system it lands on,
/// with room for `-2` and so on. It leaves room for a short ending.
const NAME: usize = 200;

/// Where files are saved: a leading `~/` means the home folder.
pub(crate) fn folder(dir: &str) -> Result<PathBuf> {
    let dir = dir.trim();
    let path = match dir.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(dir),
    };
    if path.as_os_str().is_empty() {
        bail!("[download] dir is empty");
    }
    // A folder that is already there is someone's, so only one made here is closed.
    if !path.exists() {
        std::fs::create_dir_all(&path)?;
        std::fs::set_permissions(&path, Permissions::from_mode(0o700))?;
    }
    Ok(path)
}

/// The name a file is saved under: what the server asked for, else the last part
/// of the address, else `download`. Never a path, never a control character.
pub(crate) fn filename(disposition: Option<&str>, url: &str) -> String {
    disposition.and_then(header_name).or_else(|| url_name(url)).unwrap_or_else(|| "download".into())
}

/// Reads `filename` or `filename*` from a Content-Disposition header.
fn header_name(header: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    for part in parameters(header) {
        if part.get(..9).is_some_and(|k| k.eq_ignore_ascii_case("filename=")) {
            plain = Some(quoted(&part[9..]));
        } else if part.get(..10).is_some_and(|k| k.eq_ignore_ascii_case("filename*=")) {
            extended = encoded(&part[10..]);
        }
    }
    // RFC 6266: the encoded form is the one to prefer when both are there.
    extended.or(plain).map(|name| safe(&name).unwrap_or_else(|| "download".into()))
}

/// A header's parameters, one per semicolon. A semicolon inside quotes is no
/// break.
fn parameters(header: &str) -> Vec<&str> {
    let mut parts = vec![];
    let mut start = 0;
    let mut quoted = false;
    for (at, c) in header.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(header[start..at].trim_start());
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(header[start..].trim_start());
    parts
}

/// A plain parameter's value: in quotes, where a backslash escapes the next
/// character, or bare up to the end of the header.
fn quoted(value: &str) -> String {
    match value.strip_prefix('"').and_then(|v| v.split_once('"')).map(|(v, _)| v) {
        Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => value.trim().to_owned(),
    }
}

/// `charset'language'percent-encoded`, of RFC 5987. Only the bytes are wanted.
fn encoded(value: &str) -> Option<String> {
    let bytes = value.split('\'').nth(2)?.as_bytes();
    let mut out = vec![];
    let mut n = 0;
    while n < bytes.len() {
        if bytes[n] == b'%' {
            let hex = std::str::from_utf8(bytes.get(n + 1..n + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            n += 3;
        } else {
            out.push(bytes[n]);
            n += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn url_name(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    // After the `//host` part, so a host is never taken for a name.
    let path = match path.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, p)| p),
        None => path,
    };
    safe(&percent(path.rsplit('/').next()?))
}

/// Bytes written as `%XX` become the bytes they stand for. A `%` that starts no
/// such pair, or no pair that is a byte, is a plain `%`.
fn percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = vec![];
    let mut n = 0;
    while n < bytes.len() {
        let pair = bytes
            .get(n + 1..n + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match pair {
            Some(byte) if bytes[n] == b'%' => {
                out.push(byte);
                n += 3;
            }
            _ => {
                out.push(bytes[n]);
                n += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Keeps a name only as a name: no folder, no `..`, no control characters, and
/// short enough. The ending that says what kind of file it is stays.
fn safe(name: &str) -> Option<String> {
    let name = name.rsplit(['/', '\\']).next()?.trim();
    let name: String = name.chars().map(|c| if c.is_control() || c == ':' { '_' } else { c }).collect();
    if name.trim_matches('.').is_empty() {
        return None;
    }
    let chars: Vec<char> = name.chars().collect();
    // A file is found by its ending, so that is kept when there is room for it.
    let ending = chars.iter().rposition(|c| *c == '.').filter(|at| chars.len() - *at <= 13).unwrap_or(chars.len());
    let (head, ending) = (&chars[..ending], &chars[ending..]);
    let room = NAME.saturating_sub(ending.iter().map(|c| c.len_utf8()).sum::<usize>());
    let whole: usize = head.iter().map(|c| c.len_utf8()).sum();
    if whole <= room {
        return Some(name.to_owned());
    }
    let mut kept = 0;
    for (n, size) in head.iter().map(|c| c.len_utf8()).enumerate() {
        if kept + size > room {
            let short: String = head[..n].iter().chain(ending).collect();
            return (!short.trim_matches('.').is_empty()).then_some(short);
        }
        kept += size;
    }
    Some(String::new())
}

/// Writes the bytes to a new file in `folder`, under `name` or the first free
/// `name-2`, `name-3` and so on. Nothing there is ever replaced. Only its owner
/// can read or write it.
pub(crate) fn save(folder: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let (stem, end) = name.rsplit_once('.').filter(|(s, _)| !s.is_empty()).unwrap_or((name, ""));
    let ending = if end.is_empty() { String::new() } else { format!(".{end}") };
    for n in 1..10_000 {
        let path = match n {
            1 => folder.join(name),
            n => folder.join(format!("{stem}-{n}{ending}")),
        };
        let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        if let Err(e) = file.write_all(bytes) {
            // Half a file is no file, so it is not left behind.
            let _ = std::fs::remove_file(&path);
            return Err(e.into());
        }
        return Ok(path);
    }
    bail!("there are already 9,999 files called {name}");
}

#[cfg(test)]
mod tests {
    use super::{filename, folder, safe, save};

    fn temp() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pageboy-download-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_name_comes_from_the_header_then_the_address() {
        assert_eq!(filename(Some("inline; filename=\"Report (final).pdf\""), "https://x.test/a"), "Report (final).pdf");
        assert_eq!(filename(Some("attachment; filename=plain.txt"), "https://x.test/a.pdf"), "plain.txt");
        assert_eq!(filename(Some("attachment; filename=\"a;b.txt\"; size=3"), "https://x.test/a"), "a;b.txt");
        // An encoded name wins, and is decoded.
        assert_eq!(
            filename(Some("attachment; filename=\"__.txt\"; filename*=UTF-8''%E5%B9%B4%E5%A0%B1.pdf"), "x"),
            "年報.pdf"
        );
        // The address, with its query left out and its escapes read.
        assert_eq!(filename(None, "https://x.test/files/12/report%20final.pdf?token=1#top"), "report final.pdf");
        assert_eq!(filename(None, "https://x.test/%E6%98%8E%E7%B4%B0"), "明細");
        // Nothing usable: a made-up name.
        assert_eq!(filename(None, "https://x.test/"), "download");
        assert_eq!(filename(None, "https://x.test"), "download");
        assert_eq!(filename(Some("attachment"), "https://x.test/"), "download");
    }

    #[test]
    fn a_file_name_is_only_a_name() {
        // A path keeps only its name.
        assert_eq!(safe("../../etc/passwd"), Some("passwd".into()));
        for bad in ["..", ".", "...", "a/..", "   "] {
            assert!(safe(bad).is_none(), "{bad:?} gave {:?}", safe(bad));
        }
        assert_eq!(safe("..hidden"), Some("..hidden".into()));
        assert_eq!(safe("a\u{0}b:c\r\n.txt"), Some("a_b_c__.txt".into()));
        assert_eq!(safe(" with space.txt "), Some("with space.txt".into()));
        // Too long a name is cut, with its ending kept.
        let long = format!("{}.pdf", "x".repeat(300));
        let short = safe(&long).unwrap();
        assert_eq!(short, format!("{}.pdf", "x".repeat(196)));
        let no_ending = safe(&"x".repeat(300)).unwrap();
        assert_eq!(no_ending, "x".repeat(200));
        // The limit is in bytes, so every file system takes the name.
        let wide = safe(&format!("{}.zip", "資".repeat(300))).unwrap();
        assert_eq!(wide, format!("{}.zip", "資".repeat(65)));
        assert!(wide.ends_with(".zip"), "{wide}");
        let emoji = safe(&"🫠".repeat(300)).unwrap();
        assert!(emoji.len() <= 200 && !emoji.is_empty(), "{}", emoji.len());
        // A name that is all ending keeps as much of it as fits.
        assert_eq!(safe(&format!(".{}", "y".repeat(300))).unwrap().len(), 200);
    }

    #[test]
    fn a_saved_file_is_private_and_never_replaces_another() {
        let dir = temp();
        let first = save(&dir, "notes.txt", b"one").unwrap();
        assert_eq!(first, dir.join("notes.txt"));
        let second = save(&dir, "notes.txt", b"two").unwrap();
        assert_eq!(second, dir.join("notes-2.txt"));
        let third = save(&dir, "notes.txt", b"three").unwrap();
        assert_eq!(third, dir.join("notes-3.txt"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&third).unwrap(), b"three");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&first), 0o600);
        }
        // A name with no ending takes its number at the end.
        assert_eq!(save(&dir, "archive", b"").unwrap(), dir.join("archive"));
        assert_eq!(save(&dir, "archive", b"").unwrap(), dir.join("archive-2"));
        assert_eq!(save(&dir, ".only", b"").unwrap(), dir.join(".only"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_is_private() {
        let dir = temp().join("Pageboy");
        let made = folder(&dir.to_string_lossy()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&made).unwrap().permissions().mode() & 0o777, 0o700);
            // A folder that was there already keeps its permissions.
            let shared = temp().join("shared");
            std::fs::create_dir(&shared).unwrap();
            std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
            folder(&shared.to_string_lossy()).unwrap();
            assert_eq!(std::fs::metadata(&shared).unwrap().permissions().mode() & 0o777, 0o755);
            std::fs::remove_dir(shared).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
