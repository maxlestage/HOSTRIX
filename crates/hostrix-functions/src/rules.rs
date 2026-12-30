//! What a site says of its addresses and of its answers, as the hosts of
//! sites have it written: `_redirects` and `_headers` in its folder
//! (Netlify, Cloudflare Pages), `netlify.toml` or `vercel.json` beside it.
//!
//! What is not understood is said in the logs and left aside: the rest of
//! the site is served.

use std::collections::BTreeMap;
use std::path::Path;

use http::{HeaderName, HeaderValue, StatusCode};
use serde_json::Value;

use crate::site::{decoded, encoded};

/// The files read in the folder of the site: they are not pages of it.
pub(crate) const IN_THE_SITE: [&str; 2] = ["_redirects", "_headers"];
/// Those read in the folders above it, those of the project.
const OF_THE_PROJECT: [&str; 2] = ["netlify.toml", "vercel.json"];

/// The most rules read, and the longest file.
const MOST_RULES: usize = 10_000;
const LONGEST: u64 = 2 * 1024 * 1024;
/// The most parts of an address that a rule leaves open, and those that take
/// several segments.
const MOST_OPEN: usize = 12;
const MOST_REST: usize = 2;

/// What the open parts of an address held.
type Held = BTreeMap<String, String>;

/// A part of the address of a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    /// Something without a `/`: `:name`.
    One(String),
    /// Whatever is left, nothing too: `*`, `:name*`, `(.*)`.
    Rest(String),
}

/// The addresses a rule is about.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern(Vec<Part>);

/// The name at the start of `text`: letters, digits, `_`.
fn name_in(text: &str) -> &str {
    let end = text
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(text.len());
    match text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        true => &text[..end],
        false => "",
    }
}

impl Pattern {
    /// Reads `/blog/:slug`, `/old/*`; with `vercel`, `/old/:path*` and
    /// `/old/(.*)` too. What it does not understand, it says.
    fn read(text: &str, vercel: bool) -> Result<Self, String> {
        if !text.starts_with('/') {
            return Err(format!("`{text}` is not a path"));
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut plain = String::new();
        let mut unnamed = 0;
        let mut rest = text;
        // As visitors have it: the last `/` counts for nothing.
        if rest.len() > 1 {
            rest = rest.trim_end_matches('/');
        }
        while let Some(c) = rest.chars().next() {
            let after = &rest[c.len_utf8()..];
            let name = match c {
                ':' => name_in(after),
                _ => "",
            };
            let open = if !name.is_empty() {
                rest = &after[name.len()..];
                let (part, taken) = match rest {
                    r if vercel && (r.starts_with('*') || r.starts_with('+')) => {
                        (Part::Rest(name.to_owned()), 1)
                    }
                    r if vercel && r.starts_with("(.*)") => (Part::Rest(name.to_owned()), 4),
                    r if vercel && (r.starts_with('(') || r.starts_with('?')) => {
                        return Err(format!("`{text}`: only `:name`, `:name*` and `(.*)`"));
                    }
                    _ => (Part::One(name.to_owned()), 0),
                };
                rest = &rest[taken..];
                part
            } else if vercel && rest.starts_with("(.*)") {
                rest = &rest[4..];
                unnamed += 1;
                Part::Rest(unnamed.to_string())
            } else if vercel && "(){}\\?+*".contains(c) {
                return Err(format!("`{text}`: only `:name`, `:name*` and `(.*)`"));
            } else if c == '*' {
                rest = after;
                Part::Rest("splat".to_owned())
            } else {
                plain.push(c);
                rest = after;
                continue;
            };
            if !plain.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut plain)));
            }
            parts.push(open);
        }
        if !plain.is_empty() {
            parts.push(Part::Text(decoded(&plain).unwrap_or(plain)));
        }
        let open = parts.iter().filter(|p| !matches!(p, Part::Text(_)));
        let long = parts.iter().filter(|p| matches!(p, Part::Rest(_)));
        if open.count() > MOST_OPEN || long.count() > MOST_REST {
            return Err(format!("`{text}`: too many parts left open"));
        }
        Ok(Pattern(parts))
    }

    /// What `path` holds in the open parts, when it is one of them.
    fn holds(&self, path: &str) -> Option<Held> {
        let mut held = Held::new();
        fits(&self.0, path, &mut held).then_some(held)
    }
}

/// Whether `path` is what `parts` say.
fn fits(parts: &[Part], path: &str, held: &mut Held) -> bool {
    let Some((first, then)) = parts.split_first() else {
        return path.is_empty();
    };
    let put = |name: &str, value: &str, held: &mut Held| {
        held.insert(name.to_owned(), value.to_owned());
    };
    match first {
        Part::Text(text) => {
            if let Some(after) = path.strip_prefix(text.as_str()) {
                return fits(then, after, held);
            }
            // `/blog/*` is `/blog` too.
            if let [Part::Rest(name)] = then
                && text.strip_suffix('/') == Some(path)
            {
                put(name, "", held);
                return true;
            }
            false
        }
        Part::Rest(name) if then.is_empty() => {
            put(name, path, held);
            true
        }
        Part::One(name) | Part::Rest(name) => {
            let one = matches!(first, Part::One(_));
            let most = match one {
                true => path.find('/').unwrap_or(path.len()),
                false => path.len(),
            };
            let mut ends: Vec<usize> = path[..most].char_indices().map(|(at, _)| at).collect();
            ends.push(most);
            for end in ends.into_iter().rev() {
                if one && end == 0 {
                    break;
                }
                if fits(then, &path[end..], held) {
                    put(name, &path[..end], held);
                    return true;
                }
            }
            false
        }
    }
}

/// `to`, its `:name` and its `$1` replaced by what the address held.
fn filled(to: &str, held: &Held) -> String {
    let mut out = String::with_capacity(to.len());
    let mut rest = to;
    while let Some(at) = rest.find([':', '$']) {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let name = match rest.as_bytes()[at] {
            b':' => name_in(after),
            _ => {
                let end = after
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(after.len());
                &after[..end]
            }
        };
        match held.get(name).filter(|_| !name.is_empty()) {
            Some(value) => {
                out.push_str(&encoded(value));
                rest = &after[name.len()..];
                rest = rest.strip_prefix(['*', '+']).unwrap_or(rest);
            }
            None => {
                out.push_str(&rest[at..=at]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether `text` holds nothing that [`filled`] replaces.
fn filled_nowhere(text: &str) -> bool {
    let named = |after: &str| !name_in(after).is_empty();
    !text.contains('$') && !text.split(':').skip(1).any(named)
}

/// What is asked, as the rules see it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Asked<'a> {
    /// Decoded, without a `/` too many.
    pub(crate) path: &'a str,
    pub(crate) query: Option<&'a str>,
    /// Without its port.
    pub(crate) host: &'a str,
    /// What the browser says of its languages.
    pub(crate) languages: &'a str,
}

/// Where an address leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Way {
    /// The visitor goes there.
    Sent(StatusCode, String),
    /// They are shown what is there, with this status.
    Shown(StatusCode, String),
}

/// One address that leads elsewhere.
#[derive(Debug, Clone)]
struct Rule {
    from: Pattern,
    host: Option<String>,
    query: Vec<(String, String)>,
    languages: Vec<String>,
    to: String,
    status: StatusCode,
    /// Even when the site has a file there.
    first: bool,
}

impl Rule {
    fn new(from: &str, to: &str, status: u16, first: bool, vercel: bool) -> Result<Self, String> {
        let (host, path) = match from.split_once("://") {
            Some((_, rest)) => {
                let at = rest.find('/').unwrap_or(rest.len());
                let path = if at == rest.len() { "/" } else { &rest[at..] };
                (Some(rest[..at].to_ascii_lowercase()), path)
            }
            None => (None, from),
        };
        let status = StatusCode::from_u16(status)
            .ok()
            .filter(|s| matches!(s.as_u16(), 200 | 301 | 302 | 303 | 307 | 308 | 400..=599))
            .ok_or_else(|| format!("{status} is not a status for this"))?;
        if !to.starts_with('/') && !to.starts_with("https://") && !to.starts_with("http://") {
            return Err(format!("`{to}` is neither a path nor an address"));
        }
        if to.contains(char::is_control) {
            return Err("an address is one line".to_owned());
        }
        // Whoever comes in does not choose which server is asked.
        if let Some((_, there)) = to.split_once("://")
            && !status.is_redirection()
            && !filled_nowhere(there.split(['/', '?', '#']).next().unwrap_or_default())
        {
            return Err(format!("`{to}`: the server is said in full"));
        }
        Ok(Rule {
            from: Pattern::read(path, vercel)?,
            host,
            query: Vec::new(),
            languages: Vec::new(),
            to: to.to_owned(),
            status,
            first,
        })
    }

    fn way(&self, asked: &Asked<'_>) -> Option<Way> {
        if self.host.as_ref().is_some_and(|host| host != asked.host) {
            return None;
        }
        let mut held = self.from.holds(asked.path)?;
        if !self.languages.is_empty() {
            let theirs = preferred(asked.languages)?;
            self.languages.iter().find(|one| **one == theirs)?;
        }
        for (name, value) in &self.query {
            let said = asked.query?.split('&').find_map(|pair| {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                (key == name).then_some(value)
            })?;
            let said = decoded(&said.replace('+', "%20"))?;
            match value.strip_prefix(':') {
                Some(name) => {
                    held.insert(name.to_owned(), said);
                }
                None if *value == said => {}
                None => return None,
            }
        }
        let mut to = filled(&self.to, &held);
        // What was asked goes along, unless the rule says something of it.
        if let Some(query) = asked.query
            && self.query.is_empty()
            && !to.contains('?')
        {
            let (before, mark) = match to.split_once('#') {
                Some((before, mark)) => (before.to_owned(), format!("#{mark}")),
                None => (to, String::new()),
            };
            to = format!("{before}?{query}{mark}");
        }
        if self.status.is_redirection() && same(&to, asked) {
            return None;
        }
        Some(match self.status.is_redirection() {
            true => Way::Sent(self.status, to),
            false => Way::Shown(self.status, to),
        })
    }
}

/// Whether `to` is where `asked` already is: it would never end.
fn same(to: &str, asked: &Asked<'_>) -> bool {
    let path = match to.split_once("://") {
        Some((_, rest)) => {
            let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            if !rest[..at].eq_ignore_ascii_case(asked.host) {
                return false;
            }
            &rest[at..]
        }
        None => to,
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let trimmed = |path: &str| path.trim_matches('/').to_owned();
    decoded(path).is_some_and(|path| trimmed(&path) == trimmed(asked.path))
}

/// The language preferred in an `Accept-Language`, without its country.
fn preferred(said: &str) -> Option<String> {
    let mut best: Option<(f32, &str)> = None;
    for one in said.split(',').take(20) {
        let (tag, weight) = one.split_once(';').unwrap_or((one, "q=1"));
        let weight = weight
            .trim()
            .strip_prefix("q=")
            .and_then(|w| w.parse().ok());
        let weight: f32 = weight.unwrap_or(1.0);
        if best.is_none_or(|(most, _)| weight > most) {
            best = Some((weight, tag.trim()));
        }
    }
    let (_, tag) = best?;
    let primary = tag.split('-').next()?.to_ascii_lowercase();
    (!primary.is_empty()).then_some(primary)
}

/// What some answers say besides; without a value, it is taken away.
#[derive(Debug, Clone)]
struct Said {
    of: Pattern,
    host: Option<String>,
    headers: Vec<(HeaderName, Option<HeaderValue>)>,
}

/// What a site has no say in: how an answer is sent, and what HOSTRIX says.
fn ours(name: &str) -> bool {
    matches!(
        name,
        "accept-ranges"
            | "connection"
            | "content-encoding"
            | "content-length"
            | "content-range"
            | "date"
            | "keep-alive"
            | "location"
            | "server"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    ) || name.starts_with("x-hostrix-")
}

impl Said {
    fn new(of: &str, vercel: bool) -> Result<Self, String> {
        let (host, path) = match of.split_once("://") {
            Some((_, rest)) => {
                let at = rest.find('/').unwrap_or(rest.len());
                (Some(rest[..at].to_ascii_lowercase()), &rest[at..])
            }
            None => (None, of),
        };
        Ok(Said {
            of: Pattern::read(path, vercel)?,
            host,
            headers: Vec::new(),
        })
    }

    fn say(&mut self, name: &str, value: Option<&str>) -> Result<(), String> {
        let name = name.trim().to_ascii_lowercase();
        if ours(&name) {
            return Err(format!("`{name}` is not for a site to say"));
        }
        let read = HeaderName::try_from(name.as_str());
        let read = read.map_err(|_| format!("`{name}` is not a header"))?;
        let value = match value {
            Some(value) => Some(
                HeaderValue::from_str(value.trim())
                    .map_err(|_| format!("`{name}`: its value is not one"))?,
            ),
            None => None,
        };
        self.headers.push((read, value));
        Ok(())
    }
}

/// What a site says of its addresses and of its answers.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    ways: Vec<Rule>,
    said: Vec<Said>,
    /// What was not understood, for the logs.
    pub(crate) aside: Vec<String>,
}

impl Rules {
    /// Those of the site in `folder`, whose project is in `project`.
    pub(crate) fn of(folder: &Path, project: &Path) -> Self {
        let mut rules = Rules::default();
        let [redirects, headers] = IN_THE_SITE;
        if let Some(text) = rules.text(folder, redirects) {
            rules.redirects(&text);
        }
        if let Some(text) = rules.text(folder, headers) {
            rules.headers(&text);
        }
        // The nearest to the site, no higher than its project.
        let above = folder.ancestors().take_while(|at| at.starts_with(project));
        let above: Vec<&Path> = above.collect();
        let [netlify, vercel] = OF_THE_PROJECT;
        for (file, read) in [
            (netlify, Self::netlify as fn(&mut Self, &str)),
            (vercel, Self::vercel),
        ] {
            let nearest = above.iter().find(|at| at.join(file).is_file());
            if let Some(text) = nearest.and_then(|at| rules.text(at, file)) {
                read(&mut rules, &text);
            }
        }
        if rules.ways.len() > MOST_RULES {
            rules.aside.push(format!(
                "{} rules: the first {MOST_RULES} are read",
                rules.ways.len()
            ));
            rules.ways.truncate(MOST_RULES);
        }
        rules
    }

    fn text(&mut self, folder: &Path, name: &str) -> Option<String> {
        let file = folder.join(name);
        let size = std::fs::metadata(&file)
            .ok()
            .filter(|it| it.is_file())?
            .len();
        if size > LONGEST {
            self.aside.push(format!("{name} is too long to be read"));
            return None;
        }
        match std::fs::read_to_string(&file) {
            Ok(text) => Some(text),
            Err(error) => {
                self.aside.push(format!("{name}: {error}"));
                None
            }
        }
    }

    /// How many addresses and how many answers it is about.
    pub(crate) fn count(&self) -> (usize, usize) {
        (self.ways.len(), self.said.len())
    }

    /// Whether the language of the visitor counts.
    pub(crate) fn speaks(&self) -> bool {
        self.ways.iter().any(|rule| !rule.languages.is_empty())
    }

    /// Where `asked` leads: by the rules that come before the files of the
    /// site (`first`), or by those for what it does not have.
    pub(crate) fn way(&self, asked: &Asked<'_>, first: bool) -> Option<Way> {
        let mut rules = self.ways.iter().filter(|rule| rule.first == first);
        rules.find_map(|rule| rule.way(asked))
    }

    /// Puts on `headers` what is said of the answers at this address.
    pub(crate) fn say(&self, host: &str, path: &str, headers: &mut http::HeaderMap) {
        for said in &self.said {
            let here = said.host.as_ref().is_none_or(|one| one == host);
            if !here || said.of.holds(path).is_none() {
                continue;
            }
            // Said twice in one place, both are; what an earlier place said
            // is replaced.
            let mut before: Vec<&HeaderName> = Vec::new();
            for (name, value) in &said.headers {
                match value {
                    Some(value) if before.contains(&name) => {
                        headers.append(name.clone(), value.clone());
                    }
                    Some(value) => {
                        headers.insert(name.clone(), value.clone());
                    }
                    None => {
                        headers.remove(name);
                    }
                }
                before.push(name);
            }
        }
    }

    fn keep(&mut self, place: &str, rule: Result<Rule, String>) {
        match rule {
            Ok(rule) => self.ways.push(rule),
            Err(why) => self.aside.push(format!("{place}: {why}")),
        }
    }

    /// `from [name=value…] to [status[!]] [Language=fr,en…]`, one by line.
    fn redirects(&mut self, text: &str) {
        for (number, line) in text.lines().enumerate() {
            let place = format!("_redirects, line {}", number + 1);
            let words: Vec<&str> = line
                .split_whitespace()
                .take_while(|word| !word.starts_with('#'))
                .collect();
            let Some((from, rest)) = words.split_first() else {
                continue;
            };
            let address = |word: &&str| word.starts_with('/') || word.contains("://");
            let Some(at) = rest.iter().position(address) else {
                self.aside.push(format!("{place}: where does it lead?"));
                continue;
            };
            let (asked, rest) = rest.split_at(at);
            let to = rest[0];
            let (status, said) = match rest.get(1) {
                Some(word) if word.starts_with(|c: char| c.is_ascii_digit()) => (*word, &rest[2..]),
                _ => ("301", &rest[1..]),
            };
            let first = status.ends_with('!');
            let status = status.trim_end_matches('!').parse().unwrap_or(0);
            let rule = Rule::new(from, to, status, first, false).and_then(|mut rule| {
                for pair in asked {
                    let (name, value) = pair
                        .split_once('=')
                        .ok_or_else(|| format!("`{pair}` is not understood"))?;
                    rule.query.push((name.to_owned(), value.to_owned()));
                }
                for pair in said {
                    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                    condition(&mut rule, name, value.split(','))?;
                }
                Ok(rule)
            });
            self.keep(&place, rule);
        }
    }

    /// An address, then its headers, set in from it: `  X-Name: value`.
    fn headers(&mut self, text: &str) {
        let mut open = false;
        for (number, line) in text.lines().enumerate() {
            let place = format!("_headers, line {}", number + 1);
            let word = line.trim();
            if word.is_empty() || word.starts_with('#') {
                continue;
            }
            if !line.starts_with([' ', '\t']) {
                match Said::new(word, false) {
                    Ok(said) => {
                        self.said.push(said);
                        open = true;
                    }
                    Err(why) => {
                        self.aside.push(format!("{place}: {why}"));
                        open = false;
                    }
                }
                continue;
            }
            let Some(said) = self.said.last_mut().filter(|_| open) else {
                continue;
            };
            let done = match (word.strip_prefix('!'), word.split_once(':')) {
                (Some(name), _) => said.say(name, None),
                (None, Some((name, value))) => said.say(name, Some(value)),
                (None, None) => Err(format!("`{word}` is not a header")),
            };
            if let Err(why) = done {
                self.aside.push(format!("{place}: {why}"));
            }
        }
    }

    fn netlify(&mut self, text: &str) {
        let file: toml::Table = match text.parse() {
            Ok(file) => file,
            Err(_) => {
                self.aside.push("netlify.toml is not valid".to_owned());
                return;
            }
        };
        let file = serde_json::to_value(file).unwrap_or_default();
        for (number, one) in list(&file, "redirects").enumerate() {
            let place = format!("netlify.toml, redirect {}", number + 1);
            let status = one["status"].as_u64().unwrap_or(301);
            let status = u16::try_from(status).unwrap_or(0);
            let first = one["force"].as_bool().unwrap_or(false);
            let (from, to) = (string(one, "from"), string(one, "to"));
            let rule = Rule::new(from, to, status, first, false).and_then(|mut rule| {
                for (name, value) in one["query"].as_object().into_iter().flatten() {
                    let value = value.as_str().unwrap_or_default();
                    rule.query.push((name.clone(), value.to_owned()));
                }
                for (name, value) in one["conditions"].as_object().into_iter().flatten() {
                    let values = value.as_array().into_iter().flatten();
                    condition(&mut rule, name, values.filter_map(Value::as_str))?;
                }
                Ok(rule)
            });
            self.keep(&place, rule);
        }
        for (number, one) in list(&file, "headers").enumerate() {
            let place = format!("netlify.toml, headers {}", number + 1);
            let values = one["values"].as_object().into_iter().flatten();
            let values = values.filter_map(|(name, value)| Some((name.as_str(), value.as_str()?)));
            self.answers(&place, string(one, "for"), false, values);
        }
    }

    fn vercel(&mut self, text: &str) {
        let Ok(file) = serde_json::from_str::<Value>(text) else {
            self.aside.push("vercel.json is not valid".to_owned());
            return;
        };
        if file.get("routes").is_some() {
            let why =
                "vercel.json: `routes` is not read; `redirects`, `rewrites` and `headers` are";
            self.aside.push(why.to_owned());
        }
        let bound = |one: &Value| {
            ["has", "missing"]
                .iter()
                .any(|name| one.get(name).is_some())
        };
        const BOUND: &str = "`has` and `missing` are not read";
        for (number, one) in list(&file, "redirects").enumerate() {
            let place = format!("vercel.json, redirect {}", number + 1);
            let usual = match one["permanent"].as_bool() {
                Some(true) => 308,
                _ => 307,
            };
            let status = one["statusCode"].as_u64().unwrap_or(usual);
            let status = u16::try_from(status).unwrap_or(0);
            let (from, to) = (string(one, "source"), string(one, "destination"));
            let rule = match bound(one) {
                true => Err(BOUND.to_owned()),
                false => Rule::new(from, to, status, true, true),
            };
            self.keep(&place, rule);
        }
        // Several lists, or one.
        let rewrites = match &file["rewrites"] {
            Value::Object(lists) => lists
                .values()
                .filter_map(Value::as_array)
                .flatten()
                .collect(),
            _ => list(&file, "rewrites").collect::<Vec<_>>(),
        };
        for (number, one) in rewrites.into_iter().enumerate() {
            let place = format!("vercel.json, rewrite {}", number + 1);
            let (from, to) = (string(one, "source"), string(one, "destination"));
            let rule = match bound(one) {
                true => Err(BOUND.to_owned()),
                false => Rule::new(from, to, 200, false, true),
            };
            self.keep(&place, rule);
        }
        for (number, one) in list(&file, "headers").enumerate() {
            let place = format!("vercel.json, headers {}", number + 1);
            if bound(one) {
                self.aside.push(format!("{place}: {BOUND}"));
                continue;
            }
            let values =
                list(one, "headers").map(|header| (string(header, "key"), string(header, "value")));
            self.answers(&place, string(one, "source"), true, values);
        }
    }

    fn answers<'a>(
        &mut self,
        place: &str,
        of: &str,
        vercel: bool,
        values: impl Iterator<Item = (&'a str, &'a str)>,
    ) {
        let mut said = match Said::new(of, vercel) {
            Ok(said) => said,
            Err(why) => {
                self.aside.push(format!("{place}: {why}"));
                return;
            }
        };
        for (name, value) in values {
            if let Err(why) = said.say(name, Some(value)) {
                self.aside.push(format!("{place}: {why}"));
            }
        }
        self.said.push(said);
    }
}

fn condition<'a>(
    rule: &mut Rule,
    name: &str,
    values: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    if !name.eq_ignore_ascii_case("language") {
        return Err(format!("`{name}` is not a condition known here"));
    }
    let primary = |tag: &str| tag.split('-').next().unwrap_or(tag).to_ascii_lowercase();
    rule.languages.extend(values.map(primary));
    Ok(())
}

fn list<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    value[name].as_array().into_iter().flatten()
}

fn string<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(path: &str) -> Asked<'_> {
        Asked {
            path,
            query: None,
            host: "shop.com",
            languages: "",
        }
    }

    fn sent(code: u16, to: &str) -> Option<Way> {
        Some(Way::Sent(StatusCode::from_u16(code).unwrap(), to.into()))
    }

    fn shown(code: u16, to: &str) -> Option<Way> {
        Some(Way::Shown(StatusCode::from_u16(code).unwrap(), to.into()))
    }

    #[test]
    fn the_redirects_of_a_site() {
        let mut rules = Rules::default();
        rules.redirects(
            "# ours\n\
             /old /new\n\
             /old/ /never\n\
             /blog/:year/:slug  /news/:slug?y=:year  302 # moved\n\
             /docs/* https://docs.shop.com/:splat 301!\n\
             https://old.shop.com/* https://shop.com/:splat\n\
             /item id=:id /things/:id 301\n\
             / /fr/ 302 Language=fr,ca\n\
             /api/* https://api.example.com:8443/v1/:splat 200\n\
             /*.php /gone.html 410\n\
             /secret /x 301 Country=fr\n\
             /nowhere\n\
             /odd /x 999\n\
             /* /index.html 200\n",
        );
        let way = |path| rules.way(&asked(path), false);
        assert_eq!(way("/old"), sent(301, "/new"));
        assert_eq!(way("/blog/2024/a-b"), sent(302, "/news/a-b?y=2024"));
        assert_eq!(
            way("/api/users/1"),
            shown(200, "https://api.example.com:8443/v1/users/1")
        );
        assert_eq!(way("/a/b.php"), shown(410, "/gone.html"));
        assert_eq!(way("/item"), shown(200, "/index.html"));
        assert_eq!(way("/"), shown(200, "/index.html"));
        assert_eq!(way("/docs/a"), shown(200, "/index.html"));
        let first = |path| rules.way(&asked(path), true);
        assert_eq!(first("/docs/a/b"), sent(301, "https://docs.shop.com/a/b"));
        assert_eq!(first("/docs"), sent(301, "https://docs.shop.com/"));
        assert_eq!(first("/old"), None);
        let with = |query, languages, host| Asked {
            query,
            languages,
            host,
            ..asked("/item")
        };
        assert_eq!(
            rules.way(&with(Some("a=1&id=4%2F2"), "", "shop.com"), false),
            sent(301, "/things/4/2")
        );
        let old = Asked {
            host: "old.shop.com",
            query: Some("a=1"),
            ..asked("/é/x")
        };
        assert_eq!(
            rules.way(&old, false),
            sent(301, "https://shop.com/%C3%A9/x?a=1")
        );
        for (languages, to) in [
            ("fr-FR,fr;q=0.9,en;q=0.8", sent(302, "/fr/")),
            ("en, fr;q=0.5", shown(200, "/index.html")),
        ] {
            let here = Asked {
                languages,
                ..asked("/")
            };
            assert_eq!(rules.way(&here, false), to, "{languages}");
        }
        assert_eq!(rules.aside.len(), 3, "{:?}", rules.aside);
        assert!(rules.aside[0].starts_with("_redirects, line 11: `Country`"));
        assert!(rules.aside[1].contains("line 12: where does it lead?"));
    }

    #[test]
    fn a_rule_that_leads_to_itself_is_not_followed() {
        let mut rules = Rules::default();
        rules.redirects("/a /a/\n/* https://shop.com/:splat\n/* https://www.shop.com/:splat\n");
        let way = |path| rules.way(&asked(path), false);
        assert_eq!(way("/a"), sent(301, "https://www.shop.com/a"));
        assert_eq!(way("/"), sent(301, "https://www.shop.com/"));
    }

    #[test]
    fn a_visitor_does_not_choose_the_server() {
        let mut rules = Rules::default();
        rules.redirects(
            "/a/* https://:splat 200\n/b/* https://api.shop.com:splat 200\n\
             /c/* http://127.0.0.1:80/:splat 200\n/d/* https://:splat.shop.com/ 301\n",
        );
        assert_eq!(rules.aside.len(), 2, "{:?}", rules.aside);
        let way = |path| rules.way(&asked(path), false);
        assert_eq!(way("/c/x"), shown(200, "http://127.0.0.1:80/x"));
        assert_eq!(way("/d/eu"), sent(301, "https://eu.shop.com/"));
    }

    #[test]
    fn the_headers_of_a_site() {
        let mut rules = Rules::default();
        rules.headers(
            "/*\n  X-Frame-Options: DENY\n  Link: </a.css>; rel=preload\n  Link: </b.js>; rel=preload\n\
             \n/assets/*\n  Cache-Control: public, max-age=60\n  ! X-Frame-Options\n\
             /x\n  Content-Length: 3\n  nothing\nnot-a-path\n  X-A: b\n",
        );
        let at = |path| {
            let mut headers = http::HeaderMap::new();
            headers.insert("cache-control", HeaderValue::from_static("ours"));
            rules.say("shop.com", path, &mut headers);
            headers
        };
        let home = at("/");
        assert_eq!(home["x-frame-options"], "DENY");
        assert_eq!(home.get_all("link").iter().count(), 2);
        assert_eq!(home["cache-control"], "ours");
        let asset = at("/assets/a.js");
        assert_eq!(asset["cache-control"], "public, max-age=60");
        assert!(asset.get("x-frame-options").is_none());
        assert!(at("/x").get("content-length").is_none());
        assert_eq!(rules.aside.len(), 3, "{:?}", rules.aside);
    }

    #[test]
    fn those_of_netlify_and_of_vercel() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("web/dist");
        std::fs::create_dir_all(&folder).unwrap();
        let write = |name: &str, text: &str| {
            std::fs::write(project.path().join(name), text).unwrap();
        };
        write(
            "netlify.toml",
            r#"
            [build]
            publish = "dist"
            [[redirects]]
            from = "/a/*"
            to = "/b/:splat"
            force = true
            [[redirects]]
            from = "/c"
            to = "/d"
            status = 200
            conditions = {Role = ["admin"]}
            [[headers]]
            for = "/*"
            [headers.values]
            X-From = "netlify"
            "#,
        );
        write(
            "web/vercel.json",
            r#"{
              "redirects": [
                {"source": "/old/:path*", "destination": "/new/:path*", "permanent": true},
                {"source": "/u/:id", "destination": "/user?id=:id", "statusCode": 302},
                {"source": "/n/:id(\\d+)", "destination": "/x"},
                {"source": "/h", "destination": "/x", "has": [{"type": "cookie"}]}
              ],
              "rewrites": [
                {"source": "/api/(.*)", "destination": "https://api.shop.com/$1"},
                {"source": "/((?!api/).*)", "destination": "/index.html"}
              ],
              "headers": [{"source": "/(.*)", "headers": [{"key": "X-From", "value": "vercel"}]}]
            }"#,
        );
        let rules = Rules::of(&folder, project.path());
        let first = |path| rules.way(&asked(path), true);
        assert_eq!(first("/a/x/y"), sent(301, "/b/x/y"));
        assert_eq!(first("/old/x/y"), sent(308, "/new/x/y"));
        assert_eq!(first("/old"), sent(308, "/new/"));
        assert_eq!(first("/u/4"), sent(302, "/user?id=4"));
        assert_eq!(first("/n/4"), None);
        assert_eq!(first("/h"), None);
        assert_eq!(
            rules.way(&asked("/api/v1/x"), false),
            shown(200, "https://api.shop.com/v1/x")
        );
        assert_eq!(rules.way(&asked("/c"), false), None);
        let mut headers = http::HeaderMap::new();
        rules.say("shop.com", "/any", &mut headers);
        assert_eq!(headers["x-from"], "vercel");
        assert_eq!(rules.aside.len(), 4, "{:?}", rules.aside);
    }

    #[test]
    fn a_path_with_many_open_parts_is_soon_answered() {
        let pattern = Pattern::read("/*/a/*/b", false).unwrap();
        let long = "/a".repeat(1000);
        let start = std::time::Instant::now();
        assert_eq!(pattern.holds(&long), None);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert!(Pattern::read("/*/*/*", false).is_err());
    }
}
