//! The XML S3 speaks.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use quick_xml::events::Event;

use super::Refused;

/// `text`, as the content of an element.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Kept as they are by who reads it.
            '\t' | '\n' | '\r' => {
                let _ = write!(out, "&#{};", u32::from(letter));
            }
            _ => out.push(letter),
        }
    }
    out
}

/// A document being written.
pub(crate) struct Xml {
    text: String,
    open: Vec<&'static str>,
}

impl Xml {
    /// With its first element.
    pub(crate) fn new(root: &'static str) -> Self {
        // An error is of no namespace: programs do not read it otherwise.
        let space = match root {
            "Error" => "",
            _ => " xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"",
        };
        Self {
            text: format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{root}{space}>"),
            open: vec![root],
        }
    }

    /// An element with text.
    pub(crate) fn put(&mut self, name: &str, value: impl std::fmt::Display) -> &mut Self {
        let value = escape(&value.to_string());
        let _ = write!(self.text, "<{name}>{value}</{name}>");
        self
    }

    /// An element with text, when there is one.
    pub(crate) fn maybe<T: std::fmt::Display>(
        &mut self,
        name: &str,
        value: Option<T>,
    ) -> &mut Self {
        if let Some(value) = value {
            self.put(name, value);
        }
        self
    }

    /// Begins an element.
    pub(crate) fn begin(&mut self, name: &'static str) -> &mut Self {
        let _ = write!(self.text, "<{name}>");
        self.open.push(name);
        self
    }

    /// Ends the last one begun.
    pub(crate) fn end(&mut self) -> &mut Self {
        if let Some(name) = self.open.pop() {
            let _ = write!(self.text, "</{name}>");
        }
        self
    }

    /// The document, whole.
    pub(crate) fn done(mut self) -> String {
        while !self.open.is_empty() {
            self.end();
        }
        self.text
    }
}

/// What a document says: the text of the elements of its root, and those of
/// each `item` in it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Said {
    pub(crate) root: BTreeMap<String, String>,
    pub(crate) items: Vec<BTreeMap<String, String>>,
}

/// Reads `bytes`, whose root holds elements `item`.
pub(crate) fn read(bytes: &[u8], item: &str) -> Result<Said, Refused> {
    let malformed = || Refused::new(400, "MalformedXML", "the body is not the XML expected");
    let text = std::str::from_utf8(bytes).map_err(|_| malformed())?;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut said = Said::default();
    let mut path: Vec<String> = Vec::new();
    let mut value = String::new();
    loop {
        match reader.read_event().map_err(|_| malformed())? {
            Event::Start(start) => {
                let name = start.local_name();
                let name: &str = name.as_ref();
                path.push(name.to_owned());
                if path.len() == 2 && name == item {
                    said.items.push(BTreeMap::new());
                }
                if path.len() > 8 {
                    return Err(malformed());
                }
                value.clear();
            }
            Event::End(_) => {
                let name = path.pop().ok_or_else(malformed)?;
                let text = std::mem::take(&mut value);
                match path.len() {
                    1 if name != item => {
                        said.root.insert(name, text);
                    }
                    2 if path[1] == item => {
                        let last = said.items.last_mut().ok_or_else(malformed)?;
                        last.insert(name, text);
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                value.push_str(&text);
            }
            Event::CData(text) => {
                value.push_str(&text);
            }
            Event::GeneralRef(name) => {
                let letter = match name.resolve_char_ref() {
                    Ok(Some(letter)) => letter,
                    _ => match &*name {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => return Err(malformed()),
                    },
                };
                value.push(letter);
            }
            Event::Eof if path.is_empty() => return Ok(said),
            Event::Eof => return Err(malformed()),
            // An element without content, what is said to the reader.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn what_is_written_is_read_back() {
        let key = "a <b> & \"c\" d'é\n\u{1f980}";
        let mut xml = Xml::new("Delete");
        xml.put("Quiet", true);
        for version in ["1", "2"] {
            xml.begin("Object")
                .put("Key", key)
                .put("VersionId", version)
                .end();
        }
        let said = read(xml.done().as_bytes(), "Object").unwrap();
        assert_eq!(said.root["Quiet"], "true");
        assert_eq!(said.items.len(), 2);
        assert_eq!(said.items[1]["Key"], key);
        assert_eq!(said.items[1]["VersionId"], "2");
        for bad in ["<a>", "<a></b>", "<a>&no;</a>", "\u{1}<"] {
            assert!(read(bad.as_bytes(), "x").is_err(), "{bad}");
        }
        let deep = "<a>".repeat(100);
        assert!(read(deep.as_bytes(), "x").is_err());
    }
}
