use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::ai::{Provider, is_loopback};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    Ai,
    Cloud,
}

impl ProviderKind {
    pub fn inactive_label(self) -> &'static str {
        match self {
            Self::Ai => "AI off",
            Self::Cloud => "Local only",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloudKind {
    Supabase,
    CustomHttp,
}

impl CloudKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Supabase => "Supabase",
            Self::CustomHttp => "Custom HTTP",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Connection {
    Ai(Provider),
    Cloud { kind: CloudKind, endpoint: String },
}

impl Connection {
    pub fn cloud(kind: CloudKind, endpoint: &str) -> Result<Self> {
        let endpoint = validate_url(endpoint)?.to_string();
        Ok(Self::Cloud { kind, endpoint })
    }

    pub fn kind(&self) -> ProviderKind {
        match self {
            Self::Ai(_) => ProviderKind::Ai,
            Self::Cloud { .. } => ProviderKind::Cloud,
        }
    }

    fn cloud_credential(id: u64, kind: CloudKind, endpoint: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(
            "Worklog cloud provider",
            &format!("{id}:{}:{endpoint}", kind.label()),
        )
        .context("Could not access the operating system credential store.")
    }
}

pub(crate) fn validate_url(input: &str) -> Result<Url> {
    let url = Url::parse(input.trim()).context("Enter a valid provider URL.")?;
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url)),
        "Use HTTPS for a remote provider or HTTP on loopback."
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Enter a provider URL without credentials, a query, or a fragment."
    );
    ensure!(url.as_str().len() <= 512, "The provider URL is too long.");
    Ok(url)
}

pub(crate) fn delete_secret(credential: &keyring::Entry) -> Result<()> {
    match credential.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => {
            Err(error).context("Could not remove the credential from the operating system store.")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedProvider {
    pub id: u64,
    pub name: String,
    pub connection: Connection,
}

impl NamedProvider {
    pub(crate) fn custom_sync_url(&self) -> Option<&str> {
        match &self.connection {
            Connection::Cloud { kind: CloudKind::CustomHttp, endpoint } => Some(endpoint),
            _ => None,
        }
    }

    pub(crate) fn custom_sync_token(&self) -> Result<String> {
        let endpoint = self.custom_sync_url().context("Select a Custom HTTP profile.")?;
        match Connection::cloud_credential(self.id, CloudKind::CustomHttp, endpoint)?.get_password() {
            Ok(token) if !token.trim().is_empty() => Ok(token),
            Ok(_) | Err(keyring::Error::NoEntry) => anyhow::bail!("Add a bearer token to the Custom HTTP profile."),
            Err(error) => Err(error).context("Could not read the cloud credential."),
        }
    }

    fn remove_secret(&self) -> Result<()> {
        match &self.connection {
            Connection::Ai(provider) => provider.remove_key(),
            Connection::Cloud { kind, endpoint } => {
                delete_secret(&Connection::cloud_credential(self.id, *kind, endpoint)?)
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderProfiles {
    next_id: u64,
    profiles: Vec<NamedProvider>,
    active_ai: Option<u64>,
    #[serde(default)]
    ai_enabled: Option<bool>,
    active_cloud: Option<u64>,
}

impl Default for ProviderProfiles {
    fn default() -> Self {
        Self {
            next_id: 1,
            profiles: Vec::new(),
            active_ai: None,
            ai_enabled: None,
            active_cloud: None,
        }
    }
}

impl ProviderProfiles {
    pub fn from_legacy(provider: Option<Provider>) -> Self {
        let Some(provider) = provider else {
            return Self::default();
        };
        Self {
            next_id: 2,
            profiles: vec![NamedProvider {
                id: 1,
                name: "OpenAI-compatible".into(),
                connection: Connection::Ai(provider),
            }],
            active_ai: Some(1),
            ai_enabled: None,
            active_cloud: None,
        }
    }

    pub fn list(&self, kind: ProviderKind) -> impl Iterator<Item = &NamedProvider> {
        self.profiles
            .iter()
            .filter(move |profile| profile.connection.kind() == kind)
    }

    pub fn active(&self, kind: ProviderKind) -> Option<&NamedProvider> {
        let id = match kind {
            ProviderKind::Ai => self.active_ai,
            ProviderKind::Cloud => self.active_cloud,
        }?;
        self.list(kind).find(|profile| profile.id == id)
    }

    pub fn ai_enabled(&self) -> bool {
        self.ai_enabled.unwrap_or(true) && self.active(ProviderKind::Ai).is_some()
    }

    pub fn set_ai_enabled(&mut self, enabled: bool) -> Result<()> {
        ensure!(
            !enabled || self.active(ProviderKind::Ai).is_some(),
            "Select an AI provider before enabling AI."
        );
        self.ai_enabled = Some(enabled);
        Ok(())
    }

    pub fn select(&mut self, kind: ProviderKind, id: Option<u64>) -> Result<()> {
        ensure!(
            id.is_none_or(|id| self.list(kind).any(|profile| profile.id == id)),
            "This provider profile is no longer available."
        );
        match kind {
            ProviderKind::Ai => {
                self.ai_enabled = Some(self.ai_enabled() && id.is_some());
                self.active_ai = id;
            }
            ProviderKind::Cloud => self.active_cloud = id,
        }
        Ok(())
    }

    pub fn save(
        &mut self,
        previous: Option<&NamedProvider>,
        name: &str,
        connection: Connection,
        key: &str,
    ) -> Result<()> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 60 && !name.chars().any(char::is_control),
            "Enter a profile name between 1 and 60 characters."
        );
        let kind = connection.kind();
        ensure!(
            !name.eq_ignore_ascii_case(kind.inactive_label()),
            "Choose a different profile name."
        );
        ensure!(
            previous.is_none_or(|profile| profile.connection.kind() == kind),
            "Choose a matching provider type."
        );
        let id = previous.map_or(self.next_id, |profile| profile.id);
        let position = previous
            .map(|previous| self.position(previous))
            .transpose()?;
        ensure!(
            !self
                .list(kind)
                .any(|profile| profile.id != id && profile.name.eq_ignore_ascii_case(name)),
            "A profile already uses this name."
        );
        let connection = match connection {
            Connection::Ai(provider) => {
                let previous = previous.and_then(|previous| match &previous.connection {
                    Connection::Ai(provider) => Some(provider),
                    _ => None,
                });
                let provider = provider.scoped_to(id, previous);
                provider.save_key(key)?;
                Connection::Ai(provider)
            }
            Connection::Cloud { kind, endpoint } => {
                if !key.trim().is_empty() {
                    Connection::cloud_credential(id, kind, &endpoint)?
                        .set_password(key.trim())
                        .context(
                            "Could not save the cloud credential in the operating system store.",
                        )?;
                }
                Connection::Cloud { kind, endpoint }
            }
        };
        let profile = NamedProvider {
            id,
            name: name.to_owned(),
            connection,
        };
        if let Some(position) = position {
            self.profiles[position] = profile;
        } else {
            self.next_id = self
                .next_id
                .checked_add(1)
                .context("Too many provider profiles.")?;
            self.profiles.push(profile);
        }
        Ok(())
    }

    pub fn remove(&mut self, profile: &NamedProvider) -> Result<()> {
        let position = self.position(profile)?;
        profile.remove_secret()?;
        self.profiles.remove(position);
        let kind = profile.connection.kind();
        let selected = match kind {
            ProviderKind::Ai => self.active_ai,
            ProviderKind::Cloud => self.active_cloud,
        };
        if selected == Some(profile.id) {
            self.select(kind, None)?;
        }
        Ok(())
    }

    fn position(&self, profile: &NamedProvider) -> Result<usize> {
        self.profiles
            .iter()
            .position(|saved| saved == profile)
            .context("The profile changed. Reopen its editor and try again.")
    }
}
