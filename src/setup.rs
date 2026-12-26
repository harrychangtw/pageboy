//! `pageboy install` and `pageboy doctor`.

use crate::{browser::Browser, config::Config, model::Client, paths};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

const HOST_NAME: &str = "dev.pageboy.bridge";
/// Follows from the public key in the extension's manifest, so it is the same everywhere.
pub const EXTENSION_ID: &str = "gdimacndlemijfnaggcajengjkllgida";

/// Where each browser looks for native programs, relative to the home folder.
fn browsers() -> &'static [(&'static str, &'static str)] {
    if cfg!(target_os = "macos") {
        &[
            ("Chrome", "Library/Application Support/Google/Chrome"),
            ("Chrome Beta", "Library/Application Support/Google/Chrome Beta"),
            ("Chrome Canary", "Library/Application Support/Google/Chrome Canary"),
            ("Chromium", "Library/Application Support/Chromium"),
            ("Brave", "Library/Application Support/BraveSoftware/Brave-Browser"),
            ("Edge", "Library/Application Support/Microsoft Edge"),
            ("Arc", "Library/Application Support/Arc/User Data"),
        ]
    } else {
        &[
            ("Chrome", ".config/google-chrome"),
            ("Chrome Beta", ".config/google-chrome-beta"),
            ("Chromium", ".config/chromium"),
            ("Brave", ".config/BraveSoftware/Brave-Browser"),
            ("Edge", ".config/microsoft-edge"),
        ]
    }
}

fn installed_browsers() -> Result<Vec<(&'static str, PathBuf)>> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    Ok(browsers().iter().map(|(name, dir)| (*name, home.join(dir))).filter(|(_, dir)| dir.is_dir()).collect())
}

/// Tells each browser which program the extension may start.
pub fn install(profile: Option<&Path>) -> Result<()> {
    let program = std::env::current_exe()?.canonicalize()?;
    let manifest = json!({
        "name": HOST_NAME,
        "description": "Pageboy: connects the Pageboy extension to your agent",
        "path": program,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    let found = match profile {
        Some(dir) => vec![("that browser", dir.to_owned())],
        None => installed_browsers()?,
    };
    if found.is_empty() {
        bail!("No supported browser was found in your home folder. Start Chrome once, then run this again.");
    }
    for (name, dir) in found {
        let dir = dir.join("NativeMessagingHosts");
        fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
        let file = dir.join(format!("{HOST_NAME}.json"));
        fs::write(&file, serde_json::to_string_pretty(&manifest)?)
            .with_context(|| format!("could not write {}", file.display()))?;
        println!("Set up for {name}: {}", file.display());
    }
    paths::run_dir()?;
    println!("\nNext, load the extension folder in chrome://extensions, then run `pageboy doctor`.");
    println!("Run `pageboy install` again if you ever move this program from {}.", program.display());
    Ok(())
}

/// Checks each link of the chain in order, and says how to fix the first that fails.
pub async fn doctor() -> Result<()> {
    let mut healthy = true;
    let mut check = |name: &str, result: Result<String>| match result {
        Ok(detail) => println!("ok    {name}: {detail}"),
        Err(e) => {
            healthy = false;
            println!("FAIL  {name}: {e:#}");
        }
    };

    let program = std::env::current_exe()?.canonicalize()?;
    let mut registered = 0;
    for (name, dir) in installed_browsers()? {
        let file = dir.join("NativeMessagingHosts").join(format!("{HOST_NAME}.json"));
        let Ok(text) = fs::read_to_string(&file) else { continue };
        registered += 1;
        let path = serde_json::from_str::<serde_json::Value>(&text).ok();
        let path = path.and_then(|m| m["path"].as_str().map(PathBuf::from)).unwrap_or_default();
        check(
            name,
            match () {
                _ if path == program => Ok("knows about Pageboy".into()),
                _ if path.is_file() => Ok(format!("knows about Pageboy, but starts {}", path.display())),
                _ => Err(anyhow::anyhow!("points to {}, which is gone. Run `pageboy install`.", path.display())),
            },
        );
    }
    if registered == 0 {
        check("Browser", Err(anyhow::anyhow!("none knows about Pageboy yet. Run `pageboy install`.")));
    }

    let browser = Browser::new();
    let tabs = browser.tabs().await;
    check("Extension", tabs.map(|t| format!("connected, {} tabs shared", t.len())));

    match Config::load() {
        Err(e) => check("Config", Err(e)),
        Ok(config) => {
            check("Config", Ok(paths::config_file()?.display().to_string()));
            for (name, model) in [("Reader model", &config.reader), ("Vision model", &config.vision)] {
                let Some(model) = model else {
                    println!("--    {name}: not set up (optional)");
                    continue;
                };
                let started = std::time::Instant::now();
                let answer = async {
                    Client::new(model)?.ask("Answer in one word.", "Say ready.", &[]).await?;
                    Ok(format!("{} answered in {} ms", model.model, started.elapsed().as_millis()))
                };
                check(name, answer.await);
            }
        }
    }
    if !healthy {
        bail!("something above needs fixing");
    }
    Ok(())
}
