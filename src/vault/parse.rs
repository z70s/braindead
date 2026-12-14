//! Parse prose and common Obsidian properties while preserving the original
//! Markdown byte-for-byte. No HTML rendering, includes or YAML constructors.
use super::{
    LIMIT, Note, Vault,
    links::{Index, Outcome},
    markdown,
};
use anyhow::{Result, ensure};
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::{collections::BTreeSet, path::Path};

fn unquote(value: &str) -> &str {
    let v = value.trim();
    for q in ['"', '\''] {
        if let Some(inner) = v.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return inner.trim();
        }
    }
    v
}

fn insert_tag(tags: &mut BTreeSet<String>, value: &str) -> Result<()> {
    let tag = unquote(value).trim_start_matches('#');
    if !tag.is_empty() && !tag.chars().any(char::is_control) {
        ensure!(tag.len() <= 512, "Vault tag limit exceeded");
        tags.insert(tag.to_lowercase());
        ensure!(tags.len() <= 256, "Vault tag limit exceeded");
    }
    Ok(())
}

fn inline_tags(text: &str, tags: &mut BTreeSet<String>) -> Result<()> {
    for (pos, _) in text.match_indices('#') {
        if text[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace() && !"([{\"'".contains(c))
        {
            continue;
        }
        let tag = text[pos + 1..]
            .split(|c: char| !c.is_alphanumeric() && !"-_/".contains(c))
            .next()
            .unwrap_or_default();
        if tag.chars().any(|c| c.is_alphabetic() || c == '_') {
            insert_tag(tags, tag)?;
        }
    }
    Ok(())
}

fn frontmatter(text: &str) -> Option<(&str, &str)> {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return Some(("", text));
    }
    let mut end = first.len();
    for line in lines {
        if matches!(line.trim_end(), "---" | "...") {
            return Some((&text[first.len()..end], &text[end + line.len()..]));
        }
        end += line.len();
    }
    None
}

// Only the title and tag forms used by Obsidian are promoted to metadata.
// Other properties remain available in the original document.
fn properties(header: &str, tags: &mut BTreeSet<String>) -> Result<Option<String>> {
    let mut title = None;
    let mut tag_list = false;
    for line in header.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if tag_list && let Some(value) = trimmed.strip_prefix("- ") {
            insert_tag(tags, value)?;
            continue;
        }
        tag_list = false;
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((key, raw)) = line.split_once(':') else {
            continue;
        };
        let value = raw.trim();
        match unquote(key).to_ascii_lowercase().as_str() {
            "title" => {
                let name = unquote(value);
                if !name.is_empty()
                    && !name.chars().any(char::is_control)
                    && !matches!(name, "|" | ">")
                {
                    title = Some(name.to_string());
                }
            }
            "tags" | "tag" => {
                tag_list = value.is_empty();
                let items = value
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(value);
                for tag in items.split(',') {
                    insert_tag(tags, tag)?;
                }
            }
            _ => {}
        }
    }
    Ok(title)
}

pub(super) fn metadata(text: &str) -> Result<(Option<String>, BTreeSet<String>)> {
    let mut tags = BTreeSet::new();
    let header = frontmatter(text.trim_start_matches('\u{feff}')).map_or("", |p| p.0);
    let title = properties(header, &mut tags)?;
    Ok((title, tags))
}

pub(super) fn note(
    path: &str,
    text: String,
    metadata: (Option<String>, BTreeSet<String>),
    index: &Index<'_>,
    vault: &mut Vault,
    link_budget: &mut usize,
) -> Result<Note> {
    let raw = text.trim_start_matches('\u{feff}');
    let (header, body) = frontmatter(raw).unwrap_or_else(|| {
        vault.issue(path, "unclosed_frontmatter", "");
        ("", raw)
    });
    let (title, mut tags) = metadata;
    let title = title.unwrap_or_else(|| {
        Path::new(path)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let mut links = BTreeSet::new();
    let mut attachments = BTreeSet::new();
    let options = Options::ENABLE_WIKILINKS | Options::ENABLE_TABLES;
    // Obsidian properties may hold quoted Wiki links (including cover
    // images). Do not treat arbitrary YAML text or comments as Markdown.
    let properties = header.lines().filter_map(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        let value = unquote(
            line.strip_prefix("- ")
                .or_else(|| line.split_once(':').map(|(_, value)| value))?,
        );
        (value.trim_start_matches('!').starts_with("[[") && value.ends_with("]]")).then_some(value)
    });
    let mut code = false;
    let mut label_depth = 0usize;
    let property_events = properties.flat_map(|value| Parser::new_ext(value, options));
    for event in property_events.chain(Parser::new_ext(body, options)) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::End(TagEnd::CodeBlock) => code = false,
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    ..
                },
            ) => {
                label_depth += 1;
                ensure!(*link_budget != 0, LIMIT);
                *link_budget -= 1;
                let wiki = matches!(link_type, LinkType::WikiLink { .. });
                match index.resolve(path, &dest_url, wiki) {
                    Outcome::Found(target) if markdown(target) => {
                        links.insert(target.to_owned());
                    }
                    Outcome::Found(target) => {
                        attachments.insert(target.to_owned());
                    }
                    Outcome::Issue(reason, target) => vault.issue(path, reason, &target),
                    Outcome::Ignore => {}
                }
            }
            Event::End(TagEnd::Link | TagEnd::Image) => label_depth -= 1,
            Event::Text(content) if !code && label_depth == 0 => inline_tags(&content, &mut tags)?,
            _ => {}
        }
    }
    Ok(Note {
        path: path.into(),
        title,
        text,
        tags: tags.into_iter().collect(),
        links: links.into_iter().collect(),
        attachments: attachments.into_iter().collect(),
    })
}
