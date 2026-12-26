//! Searching Nexus Mods. Uniger only shows results and opens their pages; the
//! player downloads there, because Nexus reserves in-app downloads for Premium
//! accounts and registered programs.
//!
//! Search goes through Nexus's GraphQL API, which answers without an account.

use crate::games::GameId;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

const API: &str = "https://api.nexusmods.com/v2/graphql";
const PAGE: usize = 20;
const MAX_ANSWER: u64 = 8 << 20;

const QUERY: &str = "query SearchMods($filter: ModsFilter, $sort: [ModsSort!], $offset: Int, $count: Int) {
  mods(filter: $filter, sort: $sort, offset: $offset, count: $count) {
    totalCount
    nodes { modId name summary version author downloads endorsements updatedAt thumbnailUrl }
  }
}";

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NexusSort {
    #[default]
    Downloads,
    Endorsements,
    Updated,
}

impl NexusSort {
    fn field(self) -> &'static str {
        match self {
            NexusSort::Downloads => "downloads",
            NexusSort::Endorsements => "endorsements",
            NexusSort::Updated => "updatedAt",
        }
    }
}

/// A search result. Nexus leaves some fields empty on some mods.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NexusMod {
    #[serde(rename(serialize = "id", deserialize = "modId"))]
    pub id: u64,
    pub name: String,
    pub summary: Option<String>,
    pub version: Option<String>,
    pub author: Option<String>,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub endorsements: u64,
    pub updated_at: Option<String>,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct NexusResult {
    pub mods: Vec<NexusMod>,
    pub total: usize,
}

pub struct Nexus {
    agent: ureq::Agent,
    api: String,
}

impl Default for Nexus {
    fn default() -> Self {
        Self::for_api(API)
    }
}

impl Nexus {
    /// Tests point this at a local server.
    pub fn for_api(api: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .https_only(api.starts_with("https:"))
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("Uniger/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { agent, api: api.to_string() }
    }

    /// Mods whose name matches `text`, or every mod if it is empty.
    pub fn search(&self, game: GameId, text: &str, sort: NexusSort, offset: usize) -> Result<NexusResult> {
        let mut filter = json!({
            "gameDomainName": [{ "value": game.souls()?.nexus_name, "op": "EQUALS" }],
            "adultContent": [{ "value": false, "op": "EQUALS" }],
        });
        let text = text.trim();
        if !text.is_empty() {
            filter["name"] = json!([{ "value": text, "op": "WILDCARD" }]);
        }
        let sort = json!([{ sort.field(): { "direction": "DESC" } }]);
        let answer: Answer = self
            .agent
            .post(&self.api)
            // Nexus asks programs to say who they are.
            .header("Application-Name", "Uniger")
            .header("Application-Version", env!("CARGO_PKG_VERSION"))
            .send_json(json!({
                "query": QUERY,
                "variables": { "filter": filter, "sort": sort, "offset": offset, "count": PAGE },
            }))
            .context("Nexus Mods couldn't be searched")?
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER)
            .read_json()
            .context("Nexus Mods sent an answer Uniger doesn't understand")?;
        if let Some(error) = answer.errors.unwrap_or_default().first() {
            bail!("Nexus Mods refused the search: {}", error.message);
        }
        let found = answer.data.and_then(|d| d.mods).context("Nexus Mods sent an empty answer")?;
        Ok(NexusResult { mods: found.nodes, total: found.total_count })
    }
}

#[derive(Deserialize)]
struct Answer {
    data: Option<Data>,
    errors: Option<Vec<ApiError>>,
}

#[derive(Deserialize)]
struct Data {
    mods: Option<Found>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    total_count: usize,
    nodes: Vec<NexusMod>,
}

#[derive(Deserialize)]
struct ApiError {
    message: String,
}

/// A mod's page on the Nexus Mods site.
pub fn mod_page(game: GameId, id: u64) -> Result<String> {
    Ok(format!("https://www.nexusmods.com/{}/mods/{id}", game.souls()?.nexus_name))
}

/// The same search on the Nexus Mods site.
pub fn search_page(game: GameId, text: &str) -> Result<String> {
    let mut url = format!("https://www.nexusmods.com/games/{}/mods", game.souls()?.nexus_name);
    let text = text.trim();
    if !text.is_empty() {
        url.push_str("?keyword=");
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                url.push(byte as char);
            } else {
                url.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    /// Answers one request with `body` and hands back what was sent.
    fn serve(body: &'static str) -> (Nexus, JoinHandle<serde_json::Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let nexus = Nexus::for_api(&format!("http://{}/", listener.local_addr().unwrap()));
        let sent = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut request = vec![0; length];
            reader.read_exact(&mut request).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            serde_json::from_slice(&request).unwrap()
        });
        (nexus, sent)
    }

    #[test]
    fn a_search_asks_for_one_game_and_reads_sparse_results() {
        let (nexus, sent) = serve(
            r#"{"data":{"mods":{"totalCount":41,"nodes":[
                {"modId":510,"name":"Seamless","summary":"Co-op","version":"1.9","author":"L","downloads":9,
                 "endorsements":3,"updatedAt":"2026-01-02T03:04:05Z","thumbnailUrl":"https://x/y.png"},
                {"modId":7,"name":"Bare","summary":null,"version":null,"author":null,"thumbnailUrl":null}]}}}"#,
        );
        let found = nexus.search(GameId::EldenRing, " co-op ", NexusSort::Updated, 20).unwrap();
        assert_eq!((found.total, found.mods.len(), found.mods[1].id), (41, 2, 7));
        let shown = serde_json::to_value(&found.mods[0]).unwrap();
        assert_eq!((&shown["id"], &shown["thumbnailUrl"]), (&json!(510), &json!("https://x/y.png")));

        let sent = &sent.join().unwrap()["variables"];
        assert_eq!(sent["filter"]["gameDomainName"][0]["value"], "eldenring");
        assert_eq!(sent["filter"]["name"][0]["value"], "co-op");
        assert_eq!(sent["sort"], json!([{ "updatedAt": { "direction": "DESC" } }]));
        assert_eq!(sent["offset"], 20);
    }

    #[test]
    fn an_empty_search_lists_everything_and_refusals_are_reported() {
        let (nexus, sent) = serve(r#"{"data":null,"errors":[{"message":"too many requests"}]}"#);
        let error = nexus.search(GameId::DarkSouls3, "  ", NexusSort::Downloads, 0).unwrap_err();
        assert!(error.to_string().contains("too many requests"));
        let filter = &sent.join().unwrap()["variables"]["filter"];
        assert_eq!(filter["gameDomainName"][0]["value"], "darksouls3");
        assert!(filter.get("name").is_none());
    }

    #[test]
    fn links_stay_on_nexus() {
        assert_eq!(mod_page(GameId::EldenRing, 510).unwrap(), "https://www.nexusmods.com/eldenring/mods/510");
        assert_eq!(
            search_page(GameId::DarkSouls3, " a&b #é ").unwrap(),
            "https://www.nexusmods.com/games/darksouls3/mods?keyword=a%26b%20%23%C3%A9"
        );
        assert_eq!(
            search_page(GameId::EldenRing, "").unwrap(),
            "https://www.nexusmods.com/games/eldenring/mods"
        );
        assert!(mod_page(GameId::RiskOfRain2, 1).is_err());
    }
}
