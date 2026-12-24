//! The vulnerabilities gathered by <https://osv.dev>.
//!
//! What leaves the server: the names and the versions of the libraries,
//! nothing of the application nor of who asks. It is asked in groups, then
//! about each vulnerability found, once.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::*;
use serde_json::{Value, json};

use crate::advisories::{Advisories, Advisory, Found, Rating, compare, cvss3, tidy};
use crate::parts::Part;

/// Its address.
pub const URL: &str = "https://api.osv.dev";

/// The most libraries asked about at once: OSV takes 1000.
const GROUP: usize = 1000;

/// The most pages asked for one group.
const PAGES: usize = 20;

/// The most vulnerabilities read about in one look.
const MAX_FOUND: usize = 5000;

/// The largest answer read.
const MAX_ANSWER: usize = 32 * 1024 * 1024;

/// How many of those read are remembered.
const REMEMBERED: usize = 5000;

/// Asks OSV.
#[derive(Debug)]
pub struct Osv {
    client: reqwest::Client,
    url: String,
    /// Those read already, by identifier and by the date of their last
    /// change.
    read: Mutex<BTreeMap<String, (String, Value)>>,
}

impl Osv {
    /// The one at `url` ([`URL`], or a mirror of it).
    pub fn new(url: &str) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HostrixError::other(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self {
            client,
            url: url.trim_end_matches('/').to_owned(),
            read: Mutex::default(),
        })
    }

    async fn answer(&self, request: reqwest::RequestBuilder) -> HostrixResult<Value> {
        let gone = |e: reqwest::Error| {
            HostrixError::Unavailable(format!("OSV cannot be reached: {}", e.without_url()))
        };
        let mut response = request.send().await.map_err(gone)?;
        let status = response.status();
        if !status.is_success() {
            return Err(HostrixError::Unavailable(format!("OSV answered {status}")));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(gone)? {
            if body.len() + chunk.len() > MAX_ANSWER {
                return Err(HostrixError::LimitExceeded(
                    "the answer of OSV is too long".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body)
            .map_err(|e| HostrixError::Unavailable(format!("OSV answered something else: {e}")))
    }

    /// The identifiers of the vulnerabilities of each of `parts`, with the
    /// date of their last change.
    async fn ids(&self, parts: &[Part]) -> HostrixResult<Vec<(Part, String, String)>> {
        let mut out = Vec::new();
        let mut asked: Vec<(Part, Option<String>)> =
            parts.iter().map(|part| (part.clone(), None)).collect();
        for _ in 0..PAGES {
            let queries: Vec<Value> = asked
                .iter()
                .map(|(part, page)| {
                    let mut query = json!({
                        "package": { "ecosystem": part.from.osv(), "name": part.name },
                        "version": part.version,
                    });
                    if let Some(page) = page {
                        query["page_token"] = json!(page);
                    }
                    query
                })
                .collect();
            let url = format!("{}/v1/querybatch", self.url);
            let request = self.client.post(url).json(&json!({ "queries": queries }));
            let answer = self.answer(request).await?;
            let results = answer["results"].as_array().map_or(&[][..], Vec::as_slice);
            if results.len() != asked.len() {
                return Err(HostrixError::Unavailable(
                    "OSV did not answer about all".into(),
                ));
            }
            let mut more = Vec::new();
            for ((part, _), result) in asked.into_iter().zip(results) {
                for one in result["vulns"].as_array().into_iter().flatten() {
                    let text = |key: &str| one[key].as_str().unwrap_or_default().to_owned();
                    out.push((part.clone(), text("id"), text("modified")));
                }
                if let Some(page) = result["next_page_token"].as_str() {
                    more.push((part, Some(page.to_owned())));
                }
            }
            if more.is_empty() {
                break;
            }
            asked = more;
        }
        Ok(out)
    }

    /// What the vulnerability `id` is.
    async fn about(&self, id: &str, modified: &str) -> HostrixResult<Value> {
        let kept = {
            let read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
            read.get(id).filter(|(at, _)| at == modified).cloned()
        };
        if let Some((_, known)) = kept {
            return Ok(known);
        }
        let fits = |c: char| c.is_ascii_alphanumeric() || "-_.:".contains(c);
        if id.is_empty() || id.len() > 100 || !id.chars().all(fits) {
            return Err(HostrixError::Unavailable("OSV named something else".into()));
        }
        let request = self.client.get(format!("{}/v1/vulns/{id}", self.url));
        let known = self.answer(request).await?;
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        if read.len() >= REMEMBERED {
            read.clear();
        }
        read.insert(id.to_owned(), (modified.to_owned(), known.clone()));
        Ok(known)
    }
}

/// How bad `known` is: what its database says, else its CVSS vector.
fn rating(known: &Value) -> Rating {
    let said = |value: &Value| value["severity"].as_str().and_then(Rating::named);
    let affected = known["affected"].as_array().into_iter().flatten();
    let by_word = said(&known["database_specific"]).or_else(|| {
        affected
            .clone()
            .find_map(|a| said(&a["ecosystem_specific"]))
    });
    by_word.unwrap_or_else(|| {
        let own = known["severity"].as_array().into_iter().flatten();
        let theirs = affected.flat_map(|a| a["severity"].as_array().into_iter().flatten());
        let scores = own.chain(theirs);
        let scores = scores.filter_map(|s| cvss3(s["score"].as_str()?));
        Rating::of_score(scores.fold(0.0, f64::max))
    })
}

/// The first version after that of `part` without `known`.
fn fixed(known: &Value, part: &Part) -> Option<String> {
    let affected = known["affected"].as_array().into_iter().flatten();
    let of_it = affected.filter(|a| {
        let package = &a["package"];
        package["name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&part.name))
            && package["ecosystem"] == part.from.osv()
    });
    let ranges = of_it.flat_map(|a| a["ranges"].as_array().into_iter().flatten());
    // Those of Git are commits.
    let ranges = ranges.filter(|range| range["type"] != "GIT");
    let events = ranges.flat_map(|r| r["events"].as_array().into_iter().flatten());
    events
        .filter_map(|event| event["fixed"].as_str())
        .filter(|version| compare(version, &part.version).is_gt())
        .min_by(|a, b| compare(a, b))
        .map(str::to_owned)
}

fn line(text: &str, most: usize) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.unwrap_or_default().trim_start_matches('#').trim();
    line.chars()
        .filter(|c| !c.is_control())
        .take(most)
        .collect()
}

/// What `known` says of `part`; `None` when it was withdrawn.
fn read(known: &Value, part: &Part) -> Option<Found> {
    if known["withdrawn"].is_string() {
        return None;
    }
    let id = known["id"].as_str()?.to_owned();
    let summary = line(known["summary"].as_str().unwrap_or_default(), 200);
    let summary = match summary.is_empty() {
        true => line(known["details"].as_str().unwrap_or_default(), 200),
        false => summary,
    };
    let aliases = known["aliases"].as_array().into_iter().flatten();
    let aliases = aliases.filter_map(Value::as_str).take(20);
    Some(Found {
        part: part.clone(),
        fixed: fixed(known, part),
        advisory: Advisory {
            aliases: aliases.map(|a| line(a, 60)).collect(),
            url: format!("https://osv.dev/vulnerability/{id}"),
            rating: rating(known),
            summary,
            id,
        },
    })
}

#[async_trait]
impl Advisories for Osv {
    fn name(&self) -> &str {
        "osv"
    }

    async fn known(&self, parts: &[Part]) -> HostrixResult<Vec<Found>> {
        let once: BTreeSet<&Part> = parts.iter().collect();
        let once: Vec<Part> = once.into_iter().cloned().collect();
        let mut found = Vec::new();
        for group in once.chunks(GROUP) {
            for (part, id, modified) in self.ids(group).await? {
                if found.len() >= MAX_FOUND {
                    tracing::warn!(MAX_FOUND, "more vulnerabilities than are read about");
                    return Ok(tidy(found));
                }
                found.extend(read(&self.about(&id, &modified).await?, &part));
            }
        }
        Ok(tidy(found))
    }
}
