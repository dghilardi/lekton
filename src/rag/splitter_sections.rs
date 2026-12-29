use std::ops::Range;

use crate::db::chat_models::plain_text_line;
use crate::rendering::markdown::{markdown_headings, slugify};

/// Minimum section size in characters; sections smaller than this are merged forward
/// into the next section to avoid producing tiny retrieval units.
/// 128 chars is about 32 cl100k_base tokens, a conservative floor that prevents
/// empty chunks.
pub(in crate::rag) const MIN_SECTION_CHARS: usize = 128;

#[derive(Default)]
pub(in crate::rag) struct RawSection {
    pub(in crate::rag) byte_offset: usize,
    pub(in crate::rag) heading_path: Vec<String>,
    /// Page id of the deepest heading; empty before the first heading.
    pub(in crate::rag) anchor: String,
    pub(in crate::rag) text: String,
    /// The H3 headings in the text. They describe a passage but do not split the
    /// section.
    pub(in crate::rag) subsections: Vec<Subsection>,
}

pub(in crate::rag) struct Subsection {
    /// Its part of the section's text, down to the next heading of its level or
    /// above.
    pub(in crate::rag) range: Range<usize>,
    pub(in crate::rag) title: String,
    /// Page id of the heading, or of the section when the page has none for it.
    pub(in crate::rag) anchor: String,
}

impl RawSection {
    /// Add the text of the section that follows, with its subsections.
    fn append(&mut self, next: RawSection) {
        self.text.push('\n');
        let shift = self.text.len();
        self.text.push_str(&next.text);
        self.subsections
            .extend(next.subsections.into_iter().map(|subsection| Subsection {
                range: subsection.range.start + shift..subsection.range.end + shift,
                ..subsection
            }));
    }
}

/// Detect a heading line. Returns `(level, heading_text)` or `None`.
fn parse_heading(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    rest.strip_prefix(' ')
        .map(|stripped| (hashes as u8, stripped.trim_end()))
}

/// Split a Markdown document by H1/H2 headings into raw sections.
/// Lines inside code blocks (e.g. `# comment` in a shell fence) are ignored.
pub(in crate::rag) fn split_into_sections(content: &str) -> Vec<RawSection> {
    let code_blocks = super::splitter_blocks::code_block_ranges(content);
    let mut page_headings = markdown_headings(content).into_iter().peekable();
    let mut sections: Vec<RawSection> = Vec::new();
    let mut current = RawSection::default();
    let mut current_h1: Option<String> = None;
    let mut line_start = 0usize;

    for line in content.split_inclusive('\n') {
        let line_end = line_start + line.len();
        // The page shows a heading right after an HTML tag as text, without an id.
        // It still says what the text below is about.
        let page_id = page_headings
            .next_if(|(start, _)| *start < line_end)
            .map(|(_, heading)| heading.id);
        // The range of an indented block starts after the spaces of its first line.
        let in_code = code_blocks
            .iter()
            .any(|block| block.start < line_end && line_start < block.end);
        let heading = parse_heading(line).filter(|_| !in_code);
        match heading {
            Some((level @ 1..=2, title)) => {
                if level == 1 {
                    current_h1 = Some(title.to_string());
                }
                let parent = current_h1.clone().filter(|_| level == 2);
                let next = RawSection {
                    byte_offset: line_start,
                    heading_path: parent.into_iter().chain([title.to_string()]).collect(),
                    anchor: page_id.unwrap_or_else(|| slugify(title)),
                    ..Default::default()
                };
                let previous = std::mem::replace(&mut current, next);
                if !previous.text.trim().is_empty() || !sections.is_empty() {
                    sections.push(previous);
                }
            }
            Some((3, title)) => current.subsections.push(Subsection {
                range: current.text.len()..current.text.len(),
                title: title.to_string(),
                anchor: page_id.unwrap_or_else(|| current.anchor.clone()),
            }),
            _ => {}
        }
        current.text.push_str(line);
        if let Some(open) = current.subsections.last_mut() {
            open.range.end = current.text.len();
        }
        line_start = line_end;
    }

    if !current.text.trim().is_empty() {
        sections.push(current);
    }

    sections
}

/// Text below which a chunk only takes a place in the results, such as a heading
/// alone, `---` or an HTML comment.
const MIN_CHUNK_CHARS: usize = 20;

/// Whether a chunk has nothing to say without its neighbours.
fn is_fragment(text: &str) -> bool {
    let body = text.lines().filter(|line| parse_heading(line).is_none());
    body.map(|line| plain_text_line(line).chars().count())
        .sum::<usize>()
        < MIN_CHUNK_CHARS
}

/// Join the chunks of a section that say nothing alone to the one after them, or
/// to the one before at the end of the section.
pub(in crate::rag) fn join_fragments(chunks: Vec<(usize, String)>) -> Vec<(usize, String)> {
    let mut result: Vec<(usize, String)> = Vec::new();
    let mut carry: Option<(usize, String)> = None;
    for (offset, text) in chunks {
        let joined = match carry.take() {
            // The overlap may have put it there already.
            Some((_, fragment)) if text.contains(fragment.trim()) => (offset, text),
            Some((start, fragment)) => (start, format!("{}\n\n{text}", fragment.trim_end())),
            None => (offset, text),
        };
        if is_fragment(&joined.1) {
            carry = Some(joined);
        } else {
            result.push(joined);
        }
    }
    match (carry, result.last_mut()) {
        (Some((_, fragment)), Some((_, last))) if !last.contains(fragment.trim()) => {
            last.push_str("\n\n");
            last.push_str(&fragment);
        }
        (Some(alone), None) => result.push(alone),
        _ => {}
    }
    result
}

/// Merge consecutive sections whose accumulated text is below `min_chars`.
///
/// Small sections are carried forward: their text is prepended to the next
/// section, which contributes its own `heading_path` to the merged result.
/// This preserves the most specific heading metadata available. Any leftover
/// carry at the end is either appended to the last result section or flushed as
/// a standalone chunk.
pub(in crate::rag) fn merge_small_sections(
    sections: Vec<RawSection>,
    min_chars: usize,
) -> Vec<RawSection> {
    let mut result: Vec<RawSection> = Vec::new();
    let mut carry: Option<RawSection> = None;

    for mut section in sections {
        let merged = match carry.take() {
            Some(mut small) => {
                small.heading_path = std::mem::take(&mut section.heading_path);
                small.anchor = std::mem::take(&mut section.anchor);
                small.append(section);
                small
            }
            None => section,
        };

        if merged.text.len() < min_chars {
            carry = Some(merged);
        } else {
            result.push(merged);
        }
    }

    if let Some(small) = carry {
        match result.last_mut() {
            Some(last) => last.append(small),
            None => result.push(small),
        }
    }

    result
}
