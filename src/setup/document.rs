//! Edit only the JSON ranges we own. Re-serializing an entire settings
//! file would change user formatting, property order and numeric literals.
use anyhow::{Context, Result, ensure};
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use std::ops::Range;

const INVALID: &str = "Invalid host settings. Expected a JSON object with unique keys";
const LIMIT: usize = 2 * 1024 * 1024;

struct Member {
    key: String,
    start: usize,
    value: Range<usize>,
}

// The document has been parsed in full by serde_json. Use its streaming
// offsets to locate complete values, including escaped keys and nested arrays.
fn members(text: &str, range: Range<usize>) -> Result<Vec<Member>> {
    let bytes = text.as_bytes();
    let object = bytes[range.start] == b'{';
    ensure!(object || bytes[range.start] == b'[', INVALID);
    let mut parts = Vec::new();
    let mut pos = range.start + 1;
    let skip = |idx: &mut usize| {
        while *idx < range.end && bytes[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
    };
    skip(&mut pos);
    while pos < range.end - 1 {
        let start = pos;
        let key = if object {
            let mut keys =
                serde_json::Deserializer::from_slice(&bytes[pos..]).into_iter::<String>();
            let key = keys
                .next()
                .context(INVALID)?
                .map_err(|_| anyhow::anyhow!(INVALID))?;
            pos += keys.byte_offset();
            skip(&mut pos);
            ensure!(bytes.get(pos) == Some(&b':'), INVALID);
            pos += 1;
            skip(&mut pos);
            key
        } else {
            parts.len().to_string()
        };
        let mut values =
            serde_json::Deserializer::from_slice(&bytes[pos..]).into_iter::<IgnoredAny>();
        values
            .next()
            .context(INVALID)?
            .map_err(|_| anyhow::anyhow!(INVALID))?;
        let value = pos..pos + values.byte_offset();
        pos = value.end;
        parts.push(Member { key, start, value });
        skip(&mut pos);
        if bytes.get(pos) == Some(&b',') {
            pos += 1;
            skip(&mut pos);
        }
    }
    Ok(parts)
}

// serde_json::Value alone would silently retain only the last duplicate.
fn unique(text: &str, range: Range<usize>, value: &Value) -> Result<()> {
    if value.is_array() || value.is_object() {
        let parts = members(text, range)?;
        if let Some(map) = value.as_object() {
            ensure!(parts.len() == map.len(), INVALID);
            for part in parts {
                unique(text, part.value, &map[&part.key])?;
            }
        } else {
            for (part, entry) in parts.into_iter().zip(value.as_array().unwrap()) {
                unique(text, part.value, entry)?;
            }
        }
    }
    Ok(())
}

pub(super) struct Document {
    text: String,
    pub data: Value,
}

impl Document {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        ensure!(raw.len() <= LIMIT, "Host settings exceed 2 MiB");
        let text = std::str::from_utf8(raw)
            .context("Host settings must be UTF-8")?
            .to_owned();
        let data = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
            .map_err(|_| anyhow::anyhow!(INVALID))?;
        ensure!(data.is_object(), INVALID);
        let doc = Self { text, data };
        unique(&doc.text, doc.range(), &doc.data)?;
        Ok(doc)
    }

    fn range(&self) -> Range<usize> {
        let text = self.text.trim_start_matches('\u{feff}').trim_start();
        self.text.len() - text.len()..self.text.trim_end().len()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.text.into_bytes()
    }

    // A numeric final component denotes an existing array item or the next
    // slot. Missing object ancestors are constructed along the insertion path.
    pub fn edit(&mut self, path: &[&str], entry: Option<&Value>) -> Result<()> {
        let mut range = self.range();
        let mut keys = path.iter();
        while let Some(&key) = keys.next() {
            let parts = members(&self.text, range.clone())?;
            let array = self.text.as_bytes()[range.start] == b'[';
            if let Some(index) = parts.iter().position(|p| p.key == key) {
                let part = &parts[index];
                if !keys.as_slice().is_empty() {
                    range = part.value.clone();
                    continue;
                }
                if let Some(value) = entry {
                    self.text
                        .replace_range(part.value.clone(), &value.to_string());
                } else {
                    let cut = if index > 0 {
                        parts[index - 1].value.end..part.value.end
                    } else if let Some(next) = parts.get(1) {
                        part.start..next.start
                    } else {
                        part.start..part.value.end
                    };
                    self.text.replace_range(cut, "");
                }
            } else {
                let mut value = entry.context("Missing managed hook")?.clone();
                for &parent in keys.rev() {
                    value = if parent == "0" {
                        json!([value])
                    } else {
                        json!({(parent):value})
                    };
                }
                let mut fragment = String::new();
                if !parts.is_empty() {
                    fragment.push(',');
                }
                if array {
                    ensure!(key == parts.len().to_string(), INVALID);
                } else {
                    fragment.push_str(&json!(key).to_string());
                    fragment.push(':');
                }
                fragment.push_str(&value.to_string());
                let pos = parts.last().map_or(range.start + 1, |p| p.value.end);
                self.text.insert_str(pos, &fragment);
            }
            ensure!(
                self.text.len() <= LIMIT,
                "Updated host settings exceed 2 MiB"
            );
            self.data = serde_json::from_str(&self.text[self.range()]).context(INVALID)?;
            return Ok(());
        }
        anyhow::bail!("Missing host settings key")
    }
}
