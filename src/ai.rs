#[path = "tools/activity.rs"]
mod activity;
#[path = "tools/month_fill.rs"]
mod month_fill;
#[path = "tools/month_records.rs"]
mod month_records;

use std::{io::Read, net::IpAddr, time::Duration};

use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub use activity::ActivityRequest;
pub use month_fill::{CommitEvidence, MonthConversation, MonthRequest, Suggestion};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    endpoint: String,
    model: String,
    #[serde(default)]
    profile_id: Option<u64>,
}

impl Provider {
    pub fn new(base_url: &str, model: &str) -> Result<Self> {
        let mut endpoint = crate::provider_profiles::validate_url(base_url)?;
        let path = endpoint.path().trim_end_matches('/');
        if !path.ends_with("/chat/completions") {
            endpoint.set_path(&format!("{path}/chat/completions"));
        }
        ensure!(
            endpoint.as_str().len() <= 512,
            "The provider URL is too long."
        );
        let model = model.trim();
        ensure!(
            !model.is_empty() && model.len() <= 200 && !model.chars().any(char::is_control),
            "Enter the provider's model name."
        );
        Ok(Self {
            endpoint: endpoint.into(),
            model: model.to_owned(),
            profile_id: None,
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn scoped_to(mut self, profile_id: u64, previous: Option<&Self>) -> Self {
        if let Some(previous) = previous.filter(|previous| previous.endpoint == self.endpoint) {
            self.profile_id = previous.profile_id;
        } else {
            self.profile_id = Some(profile_id);
        }
        self
    }

    fn credential(&self) -> Result<keyring::Entry> {
        let account = self.profile_id.map_or_else(
            || self.endpoint.clone(),
            |id| format!("{id}:{}", self.endpoint),
        );
        keyring::Entry::new("Worklog AI month fill", &account)
            .context("Could not access the operating system credential store.")
    }

    pub fn remove_key(&self) -> Result<()> {
        crate::provider_profiles::delete_secret(&self.credential()?)
    }

    pub fn save_key(&self, key: &str) -> Result<()> {
        let key = key.trim();
        if key.is_empty() {
            self.key()?;
        } else {
            self.credential()?
                .set_password(key)
                .context("Could not save the API key in the credential store.")?;
        }
        Ok(())
    }

    fn key(&self) -> Result<Option<String>> {
        match self.credential()?.get_password() {
            Ok(key) => Ok(Some(key)),
            Err(keyring::Error::NoEntry) if is_loopback(&Url::parse(&self.endpoint)?) => Ok(None),
            Err(keyring::Error::NoEntry) => {
                anyhow::bail!("Save an API key for this provider first.")
            }
            Err(error) => {
                Err(error).context("Could not read the API key from the credential store.")
            }
        }
    }
}

pub(crate) fn is_loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    })
}

fn subject_for_request(subject: &str) -> Option<String> {
    let subject: String = subject.lines().next()?.trim().chars().take(500).collect();
    (!subject.is_empty() && !subject.chars().any(char::is_control)).then_some(subject)
}

fn encode_tool_request(provider: &Provider, mut body: serde_json::Value) -> Result<String> {
    let endpoint = Url::parse(provider.endpoint())?;
    if endpoint.host_str() == Some("api.deepseek.com") {
        // DeepSeek's default thinking mode rejects the named tool choice these requests use.
        body["thinking"] = json!({ "type": "disabled" });
    }
    Ok(serde_json::to_string_pretty(&body)?)
}

fn send_tool_request(provider: &Provider, body: String, tool: &str) -> Result<String> {
    request_tool(provider, body, tool).map(|(arguments, _)| arguments)
}

fn request_tool(provider: &Provider, body: String, tool: &str) -> Result<(String, Option<String>)> {
    let validated = Provider::new(provider.endpoint(), provider.model())?;
    let endpoint = Url::parse(validated.endpoint())?;
    let mut client = Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(Policy::none());
    if is_loopback(&endpoint) {
        client = client.no_proxy();
    }
    if endpoint.scheme() == "http" && endpoint.host_str() == Some("localhost") {
        client = client.resolve("localhost", ([127, 0, 0, 1], 0).into());
    }
    let mut request = client
        .build()?
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    if let Some(key) = provider.key()? {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Could not connect to the AI provider")?;
    ensure!(
        response.status().is_success(),
        "The AI provider returned HTTP {}.",
        response.status().as_u16()
    );
    let mut bytes = Vec::new();
    const MAX_RESPONSE: u64 = 512 * 1024;
    response
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut bytes)
        .context("Could not read the AI response.")?;
    ensure!(
        bytes.len() as u64 <= MAX_RESPONSE,
        "The AI response is too large."
    );
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("The AI provider returned invalid JSON."))?;
    let calls = value
        .pointer("/choices/0/message/tool_calls")
        .and_then(|calls| calls.as_array())
        .context(
            "The provider returned no tool call. Choose a model that supports tool calling.",
        )?;
    ensure!(
        calls.len() == 1
            && calls[0]
                .pointer("/function/name")
                .and_then(|name| name.as_str())
                == Some(tool),
        "The AI returned an unexpected tool call."
    );
    let arguments = calls[0]
        .pointer("/function/arguments")
        .and_then(|arguments| arguments.as_str())
        .context("The AI tool call has no arguments.")?;
    let id = calls[0]
        .get("id")
        .and_then(|id| id.as_str())
        .map(str::to_owned);
    Ok((arguments.to_owned(), id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_and_insecure_remote_urls_are_rejected() -> Result<()> {
        assert!(Provider::new("http://example.invalid/v1", "test-model").is_err());
        assert!(Provider::new("https://user:secret@example.invalid/v1", "test-model").is_err());
        assert_eq!(
            Provider::new("http://[::1]:8080/v1/", "test-model")?.endpoint(),
            "http://[::1]:8080/v1/chat/completions"
        );
        Ok(())
    }

    #[test]
    fn ai_credentials_are_scoped_per_profile_and_preserve_legacy_slots() -> Result<()> {
        let old = Provider::new("https://demo.example.invalid/v1", "original")?;
        let same_url = Provider::new("https://demo.example.invalid/v1", "updated")?;
        let different_url = Provider::new("https://other.example.invalid/v1", "updated")?;
        assert_eq!(same_url.clone().scoped_to(1, Some(&old)).profile_id, None);
        assert_eq!(different_url.scoped_to(1, Some(&old)).profile_id, Some(1));
        assert_ne!(
            same_url.clone().scoped_to(2, None),
            same_url.scoped_to(3, None)
        );
        Ok(())
    }
}
