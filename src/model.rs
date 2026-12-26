//! Talks to a model server, in either of the two common formats.

use crate::config::{Api, Model};
use anyhow::{Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::{Value, json};

pub struct Client {
    pub model: Model,
    key: Option<String>,
    http: reqwest::Client,
}

impl Client {
    pub fn new(model: &Model) -> Result<Client> {
        let http = reqwest::Client::builder().timeout(model.timeout()).build()?;
        Ok(Client { key: model.key()?, model: model.clone(), http })
    }

    /// One question, one answer, no history. Pictures are JPEG.
    pub async fn ask(&self, system: &str, user: &str, pictures: &[Vec<u8>]) -> Result<String> {
        let base = self.model.base_url.trim_end_matches('/');
        let encoded = pictures.iter().map(|p| BASE64_STANDARD.encode(p));
        let (url, mut body) = match self.model.api {
            Api::OpenAi => {
                let mut content = vec![json!({ "type": "text", "text": user })];
                content.extend(encoded.map(
                    |p| json!({ "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{p}") } }),
                ));
                // Text-only servers often accept nothing but a plain string here.
                let content = if pictures.is_empty() { json!(user) } else { json!(content) };
                let messages = json!([{ "role": "system", "content": system }, { "role": "user", "content": content }]);
                (format!("{base}/chat/completions"), json!({ "messages": messages }))
            }
            Api::Anthropic => {
                let mut content: Vec<Value> = encoded
                    .map(|p| {
                        let source = json!({ "type": "base64", "media_type": "image/jpeg", "data": p });
                        json!({ "type": "image", "source": source })
                    })
                    .collect();
                content.push(json!({ "type": "text", "text": user }));
                let messages = json!([{ "role": "user", "content": content }]);
                let url = format!("{}/v1/messages", base.trim_end_matches("/v1"));
                (url, json!({ "system": system, "messages": messages }))
            }
        };
        body["model"] = json!(self.model.model);
        body["max_tokens"] = json!(self.model.max_tokens);
        for (name, value) in &self.model.extra {
            body[name] = value.clone();
        }

        let mut request = self.http.post(&url).json(&body);
        if self.model.api == Api::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
            if self.model.api == Api::Anthropic {
                request = request.header("x-api-key", key);
            }
        }
        let response = request.send().await.map_err(|e| {
            if e.is_timeout() {
                anyhow::anyhow!("{url} gave no answer within {} s", self.model.timeout_s)
            } else {
                anyhow::Error::from(e.without_url()).context(format!("could not reach {url}"))
            }
        })?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            bail!("{url} answered {status}: {}", crate::snapshot::cut(&text, 200));
        }
        let reply: Value =
            serde_json::from_str(&text).map_err(|e| unusable(format!("{url} did not answer in JSON: {e}")))?;
        let answer = match self.model.api {
            Api::OpenAi => reply["choices"][0]["message"]["content"].as_str().map(str::to_owned),
            Api::Anthropic => reply["content"]
                .as_array()
                .map(|blocks| blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("")),
        };
        let answer = answer.map(|a| without_thinking(&a).trim().to_owned()).unwrap_or_default();
        if answer.is_empty() {
            return Err(unusable(format!(
                "{url} sent an empty answer. If it thinks first, raise max_tokens or turn thinking off."
            )));
        }
        Ok(answer)
    }
}

/// An answer that came back unusable: empty, or not JSON. A server on a self-hosted
/// model does this now and then, so one more ask may well succeed, where a
/// connection or status error would only repeat.
#[derive(Debug)]
pub struct Unusable(anyhow::Error);

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for Unusable {}

fn unusable(reason: String) -> anyhow::Error {
    Unusable(anyhow::anyhow!(reason)).into()
}

/// Some servers leave the model's thinking in the answer.
fn without_thinking(answer: &str) -> &str {
    answer.rsplit_once("</think>").map_or(answer, |(_, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::without_thinking;

    #[test]
    fn thinking_is_dropped() {
        assert_eq!(without_thinking("<think>{\"a\":1}</think>{\"b\":2}"), "{\"b\":2}");
        assert_eq!(without_thinking("plain"), "plain");
    }
}
