//! Putting files from your computer into a page's file field. Chrome is told which
//! files to hold, as if the user had picked them, so their contents never pass
//! through Pageboy, its answers or its logs.

use crate::act::FileField;
use anyhow::{Context, Result, bail};
use std::path::PathBuf;

#[derive(Debug)]
pub struct File {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

/// The files named by the agent, each checked before anything reaches the page.
/// A leading `~/` means the home folder, as it does for a download folder.
pub fn files(given: &[String]) -> Result<Vec<File>> {
    if given.is_empty() {
        bail!("files is empty. Give at least one path.");
    }
    given.iter().map(|given| one(given)).collect()
}

fn one(given: &str) -> Result<File> {
    let given = given.trim();
    if given.is_empty() {
        bail!("a path in files is empty.");
    }
    let home = |rest: &str| -> Result<PathBuf> {
        // Without a home folder, `~/` would name a file next to Pageboy, so it is refused.
        let home =
            std::env::var_os("HOME").filter(|h| !h.is_empty()).context("\"~\" needs a home folder, and none is set")?;
        Ok(PathBuf::from(home).join(rest))
    };
    let (path, full) = match given.strip_prefix("~/") {
        Some(rest) => (home(rest)?, true),
        None if given == "~" => (home("")?, true),
        None => {
            let path = PathBuf::from(given);
            (path.clone(), path.is_absolute())
        }
    };
    if !full {
        bail!("\"{given}\" is not a full path. Give the whole of it, such as /Users/me/Downloads/report.pdf.");
    }
    let missing = match std::fs::metadata(&path) {
        Ok(_) => false,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(e) => return Err(e).context(format!("\"{given}\" can't be reached")),
    };
    if missing {
        bail!("\"{given}\" is not there.");
    }
    if path.is_dir() {
        bail!("\"{given}\" is a folder, not a file.");
    }
    if !path.is_file() {
        bail!("\"{given}\" is not a file.");
    }
    // Only a file that can be opened is offered; its bytes are not read.
    if let Err(e) = std::fs::File::open(&path) {
        bail!("\"{given}\" can't be read: {e}.");
    }
    let size = std::fs::metadata(&path)?.len();
    let name = path.file_name().map_or_else(|| given.to_owned(), |n| n.to_string_lossy().into_owned());
    Ok(File { path, name, size })
}

/// The one file input meant by a thing on the page. More than one is never
/// chosen between.
pub fn meant(fields: Vec<FileField>, thing: &str) -> Result<FileField> {
    match &fields[..] {
        [] => bail!("{thing} stands for no file field. Give the file field itself, or its label."),
        [only] => Ok(only.clone()),
        _ => {
            let all: Vec<String> = fields.iter().map(|f| f.said()).collect();
            bail!(
                "{thing} could mean {} file fields: {}. Give a locator on the one to use.",
                fields.len(),
                all.join(", ")
            )
        }
    }
}

/// Why files can't go on a field: it takes one and more were given, or it is disabled.
pub fn refused(field: &FileField, count: usize) -> Option<String> {
    if field.disabled {
        return Some(format!("{} is disabled.", field.said()));
    }
    (!field.multiple && count > 1).then(|| format!("{} takes one file, and {count} were given.", field.said()))
}

/// A size as a person reads it; small ones are exact.
pub fn size(bytes: u64) -> String {
    let kilo = 1_000.0;
    let mega = kilo * kilo;
    let (value, unit) = if bytes < 1_000 {
        (0.0, "")
    } else if bytes < 1_000_000 {
        (bytes as f64 / kilo, " KB")
    } else if bytes < 1_000_000_000 {
        (bytes as f64 / mega, " MB")
    } else {
        (bytes as f64 / (mega * kilo), " GB")
    };
    if unit.is_empty() { format!("{bytes} bytes") } else { format!("{value:.1}{unit}") }
}

/// What the agent is told. A refusal names the path as the agent wrote it,
/// so a `~/` path does not hand the home folder's name to the model.
pub fn attached(files: &[File], field: &FileField) -> String {
    let names: Vec<String> = files.iter().map(|f| format!("{} ({})", f.name, size(f.size))).collect();
    format!("Attached {} to {}.", names.join(", "), field.said())
}

/// The paths Chrome is given.
pub fn paths(files: &[File]) -> Vec<String> {
    files.iter().map(|f| f.path.display().to_string()).collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{File, FileField, attached, files, meant, paths, refused, size};

    fn temp() -> PathBuf {
        // Under the home folder, so a path that starts with `~/` can be tried.
        let dir =
            PathBuf::from(std::env::var("HOME").unwrap()).join(format!(".pageboy-upload-test-{}", std::process::id()));
        // A run that stopped halfway may have left its folder.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_is_found_by_a_full_path() {
        let dir = temp();
        let file = dir.join("cv.txt");
        std::fs::write(&file, "hello").unwrap();
        std::fs::create_dir(dir.join("folder")).unwrap();
        let found = files(&[file.to_string_lossy().into_owned()]).unwrap();
        assert_eq!((found[0].name.as_str(), found[0].size), ("cv.txt", 5));
        // A refusal names the path as it was given, never the home folder behind `~/`.
        let error = files(&["~/no-such-file".to_owned()]).unwrap_err().to_string();
        assert_eq!(error, "\"~/no-such-file\" is not there.");
        let full = |name: &str| dir.join(name).to_string_lossy().into_owned();
        for (given, why) in [
            (full("nope.txt"), "is not there"),
            (full("folder"), "is a folder, not a file"),
            ("cv.txt".to_owned(), "is not a full path"),
            ("~other/file.txt".to_owned(), "is not a full path"),
            ("/dev/null".to_owned(), "is not a file"),
            ("  ".to_owned(), "is empty"),
        ] {
            let error = files(std::slice::from_ref(&given)).unwrap_err().to_string();
            assert!(error.contains(why), "{given}: {error}");
        }
        assert!(files(&[]).unwrap_err().to_string().contains("files is empty"));
        // A leading `~/` is the home folder.
        let inside = dir.strip_prefix(std::env::var("HOME").unwrap()).unwrap().display().to_string();
        let shown = files(&[format!("~/{inside}/cv.txt")]).unwrap()[0].path.clone();
        assert_eq!(shown, file);
        assert_eq!(files(&[format!("~/{inside}/cv.txt")]).unwrap()[0].name, "cv.txt");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_one_file_field_is_chosen() {
        let field = |label: &str, multiple: bool| FileField {
            label: label.into(),
            name: "cv".into(),
            id: String::new(),
            multiple,
            disabled: false,
        };
        let one = vec![field("CV", false)];
        assert_eq!(meant(one.clone(), "label").unwrap(), one[0]);
        let none = meant(vec![], "label \"Letter\"").unwrap_err().to_string();
        assert_eq!(none, "label \"Letter\" stands for no file field. Give the file field itself, or its label.");
        let many = meant(vec![field("CV", false), field("Photo", true)], "button \"Send\"").unwrap_err().to_string();
        assert_eq!(
            many,
            "button \"Send\" could mean 2 file fields: file field label \"CV\", file field label \"Photo\". \
             Give a locator on the one to use."
        );
        // A field with no label is named by what it has: its name, else its id.
        let mut bare = field("", false);
        assert_eq!(bare.said(), "file field name \"cv\"");
        bare.name = String::new();
        bare.id = "f7".into();
        assert_eq!(bare.said(), "file field id \"f7\"");
        bare.id = String::new();
        assert_eq!(bare.said(), "the file field");
    }

    #[test]
    fn a_field_that_takes_one_file_refuses_more() {
        let mut f =
            FileField { label: "CV".into(), name: String::new(), id: String::new(), multiple: false, disabled: false };
        assert_eq!(refused(&f, 2).as_deref(), Some("file field label \"CV\" takes one file, and 2 were given."));
        assert!(refused(&f, 1).is_none());
        f.multiple = true;
        assert!(refused(&f, 5).is_none());
        f.disabled = true;
        assert_eq!(refused(&f, 1).as_deref(), Some("file field label \"CV\" is disabled."));
        assert!(meant(vec![f.clone()], "x").is_ok());
    }

    #[test]
    fn an_answer_names_files_by_name_and_size() {
        let files = [
            File { path: "/Users/me/secret/a long name.txt".into(), name: "a long name.txt".into(), size: 12 },
            File { path: "/tmp/big.zip".into(), name: "big.zip".into(), size: 3_500_000 },
        ];
        let field = FileField {
            label: "Photos".into(),
            name: String::new(),
            id: String::new(),
            multiple: true,
            disabled: false,
        };
        assert_eq!(
            attached(&files, &field),
            "Attached a long name.txt (12 bytes), big.zip (3.5 MB) to file field label \"Photos\"."
        );
        assert_eq!(paths(&files), vec!["/Users/me/secret/a long name.txt", "/tmp/big.zip"]);
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1_500), "1.5 KB");
        assert_eq!(size(2_500_000_000), "2.5 GB");
    }
}
