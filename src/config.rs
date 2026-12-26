//! `~/.pageboy/config.toml`. Every setting has a default, and the file is optional.

use crate::paths;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::time::Duration;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The fast model that reads pages. Without one, plain rules pick the menu.
    pub reader: Option<Model>,
    /// A model that can see, for describing pictures to agents that can't.
    pub vision: Option<Model>,
    pub agent: Agent,
    pub menu: Menu,
    pub sites: Sites,
    pub download: Download,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Api {
    /// `POST {base_url}/chat/completions`
    #[default]
    OpenAi,
    /// `POST {base_url}/v1/messages`
    Anthropic,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    #[serde(default)]
    pub api: Api,
    pub base_url: String,
    pub model: String,
    /// Name of the environment variable that holds the key.
    pub api_key_env: Option<String>,
    /// The key itself, if you'd rather keep it in this file.
    api_key: Option<String>,
    #[serde(default = "default_timeout")]
    pub timeout_s: u64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Merged into every request, for example to switch thinking off.
    #[serde(default)]
    pub extra: Map<String, Value>,
}

fn default_timeout() -> u64 {
    20
}

fn default_max_tokens() -> u32 {
    1500
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    /// Set to false when your main model can't take pictures.
    pub sees_images: bool,
}

impl Default for Agent {
    fn default() -> Self {
        Agent { sees_images: true }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Menu {
    /// The most entries a menu may have.
    pub size: usize,
    /// How much of a page one reader request may hold, in characters.
    pub page_chars: usize,
    /// How many such requests one page may be split into. They run side by side.
    pub max_parts: usize,
}

impl Default for Menu {
    fn default() -> Self {
        Menu { size: 12, page_chars: 40_000, max_parts: 4 }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Download {
    /// The folder files are saved in. A leading `~/` means your home folder.
    pub dir: String,
    /// The most one file may be, in megabytes.
    pub max_mb: u64,
}

impl Default for Download {
    fn default() -> Self {
        Download { dir: "~/Downloads/Pageboy".into(), max_mb: 200 }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sites {
    /// Hosts the agent may not open or use, subdomains included.
    pub block: Vec<String>,
}

impl Config {
    pub fn load() -> Result<Config> {
        let path = paths::config_file()?;
        match std::fs::read_to_string(&path) {
            Ok(text) => Config::parse(&text).with_context(|| format!("in {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Config> {
        let config: Config = toml::from_str(text)?;
        if config.menu.size == 0 || config.menu.page_chars < 1000 || config.menu.max_parts == 0 {
            bail!("[menu] needs size and max_parts of at least 1, and page_chars of at least 1000");
        }
        if config.download.dir.trim().is_empty() || config.download.max_mb == 0 {
            bail!("[download] needs a dir and max_mb of at least 1");
        }
        let dir = config.download.dir.trim();
        let full = dir.starts_with('/') || dir.strip_prefix("~/").is_some_and(|rest| !rest.trim().is_empty());
        if !full {
            bail!("[download] dir must be a full path, such as \"~/Downloads/Pageboy\" or \"/tmp/out\", not \"{dir}\"");
        }
        Ok(config)
    }
}

impl Model {
    pub fn key(&self) -> Result<Option<String>> {
        match &self.api_key_env {
            Some(name) => match std::env::var(name) {
                Ok(key) => Ok(Some(key)),
                Err(_) => bail!("the environment variable {name}, named by api_key_env, is not set"),
            },
            None => Ok(self.api_key.clone()),
        }
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_s)
    }
}

impl Sites {
    /// Checks an address before it is opened or acted on.
    pub fn check(&self, url: &str) -> Result<()> {
        if url == "about:blank" || url.is_empty() {
            return Ok(());
        }
        let parsed = reqwest::Url::parse(url).with_context(|| format!("\"{url}\" is not a full address"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("Only http and https pages can be used, not {}: ones.", parsed.scheme());
        }
        let host = parsed.host_str().unwrap_or_default().trim_end_matches('.');
        let blocked = self.block.iter().any(|b| {
            let b = b.trim_start_matches("*.").to_ascii_lowercase();
            host == b || host.strip_suffix(&b).is_some_and(|rest| rest.ends_with('.'))
        });
        if blocked {
            bail!("{host} is on the block list in Pageboy's config.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_in_the_repo_parses() {
        let config = Config::parse(include_str!("../config.example.toml")).unwrap();
        assert_eq!(config.reader.unwrap().api, Api::OpenAi);
        assert!(config.vision.is_some());
    }

    #[test]
    fn misspelt_settings_are_refused() {
        assert!(Config::parse("[menu]\nsizes = 3").is_err());
        assert!(Config::parse("[menu]\nsize = 0").is_err());
        assert!(Config::parse("[download]\nmax_mb = 0").is_err());
        let dir = |dir: &str| Config::parse(&format!("[download]\ndir = \"{dir}\"")).err().map(|e| e.to_string());
        assert_eq!(
            dir("out").as_deref(),
            Some("[download] dir must be a full path, such as \"~/Downloads/Pageboy\" or \"/tmp/out\", not \"out\"")
        );
        assert_eq!(
            dir("~"),
            Some(
                "[download] dir must be a full path, such as \"~/Downloads/Pageboy\" or \"/tmp/out\", not \"~\""
                    .to_owned()
            )
        );
        assert_eq!(dir("/tmp/out"), None);
        assert_eq!(dir("~/out"), None);
    }

    #[test]
    fn blocked_sites() {
        let sites = Sites { block: vec!["bank.example".into(), "*.pay.example".into()] };
        for bad in [
            "https://bank.example/x",
            "https://www.bank.example",
            "https://BANK.example.",
            "http://pay.example",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "chrome://settings",
        ] {
            assert!(sites.check(bad).is_err(), "{bad}");
        }
        for good in ["https://notbank.example", "http://localhost:3000/a", "about:blank"] {
            assert!(sites.check(good).is_ok(), "{good}");
        }
    }
}
