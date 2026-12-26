//! Stores shared profiles as secret GitHub Gists.
//!
//! Reading needs no account. Only the GitHub account that made a gist can
//! change it, which is what keeps a shared profile in its manager's hands.

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;
use ureq::typestate::WithBody;
use ureq::{Body, RequestBuilder, http::Response};

const API: &str = "https://api.github.com";
const RAW: &str = "https://gist.githubusercontent.com/";
const FILE: &str = "uniger-profile.json";
/// GitHub serves gist files up to 10 MB.
const MAX_BYTES: usize = 9 << 20;

/// Where the manager's GitHub token is kept.
pub enum Tokens {
    /// Windows Credential Manager.
    System,
    /// Forgotten when the app closes. For tests and development.
    Memory(Mutex<Option<String>>),
}

impl Tokens {
    pub fn memory() -> Self {
        Self::Memory(Mutex::new(None))
    }

    #[cfg(windows)]
    fn entry() -> Result<keyring::Entry> {
        keyring::Entry::new("Uniger", "github").context("opening Windows Credential Manager")
    }

    fn get(&self) -> Result<Option<String>> {
        match self {
            Self::Memory(token) => Ok(token.lock().unwrap_or_else(|e| e.into_inner()).clone()),
            #[cfg(windows)]
            Self::System => match Self::entry()?.get_password() {
                Ok(token) => Ok(Some(token)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e).context("reading from Windows Credential Manager"),
            },
            #[cfg(not(windows))]
            Self::System => Ok(None),
        }
    }

    fn set(&self, value: Option<&str>) -> Result<()> {
        match self {
            Self::Memory(token) => {
                *token.lock().unwrap_or_else(|e| e.into_inner()) = value.map(String::from);
                Ok(())
            }
            #[cfg(windows)]
            Self::System => match value {
                Some(token) => {
                    Self::entry()?.set_password(token).context("saving to Windows Credential Manager")
                }
                None => match Self::entry()?.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                    Err(e) => Err(e).context("removing from Windows Credential Manager"),
                },
            },
            #[cfg(not(windows))]
            Self::System => bail!("Connecting GitHub only works on Windows."),
        }
    }
}

pub struct Gists {
    agent: ureq::Agent,
    api: String,
    raw: String,
    tokens: Tokens,
}

#[derive(Deserialize)]
struct Gist {
    id: String,
    #[serde(default)]
    files: BTreeMap<String, GistFile>,
}

#[derive(Deserialize)]
struct GistFile {
    #[serde(default)]
    content: String,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    raw_url: String,
}

impl Gists {
    pub fn new(tokens: Tokens) -> Self {
        Self::for_site(API, RAW, tokens)
    }

    /// Tests point this at a local server.
    pub fn for_site(api: &str, raw: &str, tokens: Tokens) -> Self {
        let agent = ureq::Agent::config_builder()
            .https_only(api.starts_with("https:"))
            // Checked before every start, so being offline mustn't hold it up.
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .timeout_recv_body(Some(Duration::from_secs(60)))
            .user_agent(concat!("Uniger/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { agent, api: api.to_string(), raw: raw.to_string(), tokens }
    }

    /// Checks a token, keeps it and returns the account's name.
    pub fn connect(&self, token: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct User {
            login: String,
        }
        let token = token.trim();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            bail!("That doesn't look like a GitHub token.");
        }
        let mut response = self
            .agent
            .get(format!("{}/user", self.api))
            .header("Accept", "application/vnd.github+json")
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .map_err(write_error)?;
        let user: User = response.body_mut().read_json().context("reading GitHub's answer")?;
        self.tokens.set(Some(token))?;
        Ok(user.login)
    }

    pub fn disconnect(&self) -> Result<()> {
        self.tokens.set(None)
    }

    fn token(&self) -> Result<String> {
        let token = self.tokens.get()?.context("Connect GitHub first.")?;
        Ok(format!("Bearer {token}"))
    }

    fn send(&self, request: RequestBuilder<WithBody>, text: &str) -> Result<Response<Body>> {
        if text.len() > MAX_BYTES {
            bail!("This profile's settings files are too large to share.");
        }
        request
            .header("Accept", "application/vnd.github+json")
            .header("Authorization", self.token()?)
            .send_json(serde_json::json!({
                "description": "Mod profile shared with Uniger",
                "files": { FILE: { "content": text } },
                "public": false,
            }))
            .map_err(write_error)
    }

    /// Stores a new shared profile and returns its ID.
    pub fn create(&self, text: &str) -> Result<String> {
        let mut response = self.send(self.agent.post(format!("{}/gists", self.api)), text)?;
        let gist: Gist = response.body_mut().read_json().context("reading GitHub's answer")?;
        parse_link(&gist.id)
    }

    pub fn update(&self, id: &str, text: &str) -> Result<()> {
        self.send(self.agent.patch(format!("{}/gists/{id}", self.api)), text).map(|_| ())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let result = self
            .agent
            .delete(format!("{}/gists/{id}", self.api))
            .header("Accept", "application/vnd.github+json")
            .header("Authorization", self.token()?)
            .call();
        match result {
            Ok(_) | Err(ureq::Error::StatusCode(404)) => Ok(()),
            Err(e) => Err(write_error(e)),
        }
    }

    pub fn fetch(&self, id: &str) -> Result<String> {
        let get = |url: &str| -> Result<Vec<u8>> {
            let mut response = self.agent.get(url).call().map_err(read_error)?;
            // JSON escapes can make the answer larger than the file in it.
            let limit = 2 * MAX_BYTES as u64;
            response.body_mut().with_config().limit(limit).read_to_vec().context("reading GitHub's answer")
        };
        let gist: Gist = serde_json::from_slice(&get(&format!("{}/gists/{id}", self.api))?)
            .context("reading GitHub's answer")?;
        let file = gist.files.get(FILE).context("That link isn't a profile shared with Uniger.")?;
        if !file.truncated {
            return Ok(file.content.clone());
        }
        if !file.raw_url.starts_with(&self.raw) {
            bail!("GitHub pointed to an unexpected address: {}", file.raw_url);
        }
        String::from_utf8(get(&file.raw_url)?).context("the shared profile is damaged")
    }
}

fn read_error(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::StatusCode(404) => {
            anyhow!("The shared profile doesn't exist. The link is wrong, or its manager stopped sharing it.")
        }
        ureq::Error::StatusCode(403 | 429) => {
            anyhow!("GitHub is limiting how often this network can check. Try again in an hour.")
        }
        e => anyhow::Error::new(e).context("GitHub couldn't be reached"),
    }
}

fn write_error(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::StatusCode(401) => {
            anyhow!(
                "GitHub didn't accept the token. It may have expired, so create a new one and connect again."
            )
        }
        ureq::Error::StatusCode(403) => anyhow!("This GitHub token isn't allowed to write gists."),
        ureq::Error::StatusCode(404) => anyhow!(
            "GitHub didn't allow the change. Either the shared profile was deleted, or the connected account didn't make it."
        ),
        e => anyhow::Error::new(e).context("GitHub couldn't be reached"),
    }
}

/// The gist ID in a link, or in an ID by itself.
pub fn parse_link(link: &str) -> Result<String> {
    let link = link.trim();
    let id = match link.strip_prefix("https://gist.github.com/") {
        Some(path) => {
            path.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').rsplit('/').next().unwrap_or("")
        }
        None => link,
    };
    if !(20..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("That isn't a shared profile link. It should start with https://gist.github.com/.");
    }
    Ok(id.to_ascii_lowercase())
}

pub fn link(id: &str) -> String {
    format!("https://gist.github.com/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_reduced_to_a_safe_id() {
        let id = "0123456789abcdef0123456789abcdef";
        for good in [
            id.to_string(),
            format!(" https://gist.github.com/{id} "),
            format!("https://gist.github.com/Some-One/{id}/#file-x"),
            link(id),
        ] {
            assert_eq!(parse_link(&good).unwrap(), id);
        }
        for bad in ["", "abc", "https://evil.example/0123456789abcdef0123", "../../user/0123456789abcdef"] {
            assert!(parse_link(bad).is_err(), "{bad}");
        }
    }
}
