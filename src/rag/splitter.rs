use super::splitter_blocks::{
    markdown_blocks, merge_broken_blocks, protected_ranges, split_code_block, MarkdownBlockKind,
};
use super::splitter_mermaid::split_mermaid_block;
use super::splitter_sections::{
    join_fragments, merge_small_sections, split_into_sections, MIN_SECTION_CHARS,
};
use super::splitter_table::split_table_block;
use text_splitter::{ChunkConfig, MarkdownSplitter};
use tiktoken_rs::cl100k_base;

/// A code block up to this size stays in one chunk, whatever the chunk size. The
/// embedding models in use read 2,048 tokens and ignore the rest.
const MAX_CODE_TOKENS: usize = 1024;

/// A chunk produced by splitting a Markdown document.
#[derive(Debug, Clone)]
pub struct SplitChunk {
    /// The raw text of this chunk (used as display text for injection into prompts).
    pub text: String,
    /// Heading hierarchy above this chunk (e.g. `["Architecture", "Storage Layer"]`),
    /// down to the H3 that holds most of it, if any.
    pub section_path: Vec<String>,
    /// The page id of the deepest H1 or H2, as the document renderer emits it
    /// (e.g. `"storage-layer"`, or `"_flux"` for `## Flux {#_flux}`), so
    /// `/docs/{slug}#{anchor}` lands on the section.
    pub section_anchor: String,
    /// The page id of the H3 that holds most of the chunk, if any.
    pub subsection_anchor: Option<String>,
    /// Byte offset of this chunk's start in the original document.
    pub byte_offset: usize,
    /// Character offset of this chunk's start in the original document.
    pub char_offset: usize,
    /// Zero-based index of this chunk within the document.
    pub chunk_index: u32,
}

// Public API

/// Split a Markdown document into semantically meaningful chunks.
///
/// Two-pass approach:
/// 1. Split by H1/H2 headings into sections; merge sections smaller than
///    `MIN_SECTION_CHARS` forward into the next section.
/// 2. Apply a token-aware `MarkdownSplitter` (cl100k_base) with overlap to each section.
///    Tables and diagrams are chunks of their own, and code blocks are kept whole
///    up to `MAX_CODE_TOKENS`. A heading left alone joins the chunk after it.
///
/// `chunk_size_tokens` and `chunk_overlap_tokens` come from `RagConfig` and are forwarded
/// from `DefaultRagService`. Each chunk carries `section_path` and `section_anchor`
/// derived from the heading hierarchy, enabling section-level metadata in retrieval.
pub fn split_document(
    content: &str,
    chunk_size_tokens: usize,
    chunk_overlap_tokens: usize,
) -> Vec<SplitChunk> {
    if content.is_empty() {
        return Vec::new();
    }

    let sections = split_into_sections(content);
    let sections = merge_small_sections(sections, MIN_SECTION_CHARS);

    let tokenizer = cl100k_base().expect("cl100k_base tokenizer should always load");
    let splitter = MarkdownSplitter::new(
        ChunkConfig::new(chunk_size_tokens)
            .with_sizer(tokenizer.clone())
            .with_overlap(chunk_overlap_tokens)
            .expect("chunk_overlap_tokens must be less than chunk_size_tokens"),
    );
    let mut chunks: Vec<SplitChunk> = Vec::new();

    for section in sections {
        let split_regular = |segment: &str, base_offset: usize| -> Vec<(usize, String)> {
            let raw = splitter
                .chunk_indices(segment)
                .filter(|(_, t)| !t.trim().is_empty())
                .map(|(off, t)| off..off + t.len());
            merge_broken_blocks(raw, &protected_ranges(segment))
                .into_iter()
                .map(|range| (base_offset + range.start, segment[range].to_string()))
                .collect()
        };

        let count_tokens = |text: &str| tokenizer.encode_ordinary(text).len();
        let max_code_tokens = MAX_CODE_TOKENS.max(chunk_size_tokens);
        let special_blocks = markdown_blocks(&section.text)
            .into_iter()
            .filter(|block| match block.kind {
                MarkdownBlockKind::Table | MarkdownBlockKind::Mermaid => true,
                MarkdownBlockKind::Code => {
                    count_tokens(&section.text[block.range.clone()]) > max_code_tokens
                }
            });
        let mut safe: Vec<(usize, String)> = Vec::new();
        let mut cursor = 0usize;
        for block in special_blocks {
            if cursor < block.range.start {
                safe.extend(split_regular(
                    &section.text[cursor..block.range.start],
                    cursor,
                ));
            }
            match block.kind {
                MarkdownBlockKind::Table => safe.extend(split_table_block(
                    &section.text[block.range.clone()],
                    block.range.start,
                    chunk_size_tokens,
                    &tokenizer,
                )),
                MarkdownBlockKind::Mermaid => {
                    safe.extend(split_mermaid_block(
                        &section.text[block.range.clone()],
                        block.range.start,
                        chunk_size_tokens,
                        &tokenizer,
                    ));
                }
                MarkdownBlockKind::Code => safe.extend(split_code_block(
                    &section.text[block.range.clone()],
                    block.range.start,
                    max_code_tokens,
                    count_tokens,
                )),
            }
            cursor = block.range.end;
        }
        if cursor < section.text.len() {
            safe.extend(split_regular(&section.text[cursor..], cursor));
        }

        for (rel_offset, text) in join_fragments(safe) {
            let range = rel_offset..rel_offset + text.len();
            let subsection = section.subsections.iter().find(|subsection| {
                let below = &subsection.range;
                let shared = below
                    .end
                    .min(range.end)
                    .saturating_sub(below.start.max(range.start));
                shared * 2 > text.len()
            });
            let mut section_path = section.heading_path.clone();
            section_path.extend(subsection.map(|subsection| subsection.title.clone()));
            let abs_byte_offset = section.byte_offset + rel_offset;
            // Compute char_offset from two known-safe slices instead of
            // content[..abs_byte_offset]: merged sections add a '\n' separator
            // that is not in content, so abs_byte_offset may not land on a
            // char boundary in content (panic for multi-byte chars like '┌').
            let char_offset = content[..section.byte_offset].chars().count()
                + section.text[..rel_offset].chars().count();
            chunks.push(SplitChunk {
                text,
                section_path,
                section_anchor: section.anchor.clone(),
                subsection_anchor: subsection.map(|subsection| subsection.anchor.clone()),
                byte_offset: abs_byte_offset,
                char_offset,
                chunk_index: chunks.len() as u32,
            });
        }
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKENS: usize = 256;
    const OVERLAP: usize = 64;

    fn table_chunks<'a>(chunks: &'a [SplitChunk], header: &str) -> Vec<&'a SplitChunk> {
        chunks
            .iter()
            .filter(|chunk| chunk.text.contains(header))
            .collect()
    }

    fn assert_each_table_chunk_has_header(chunks: &[&SplitChunk], header: &str, delimiter: &str) {
        assert!(!chunks.is_empty(), "expected at least one table chunk");
        for chunk in chunks {
            assert!(
                chunk.text.contains(header),
                "table chunk is missing header: {}",
                chunk.text
            );
            assert!(
                chunk.text.contains(delimiter),
                "table chunk is missing delimiter: {}",
                chunk.text
            );
        }
    }

    fn assert_rows_once_in_order(chunks: &[&SplitChunk], rows: &[String]) {
        let combined = chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let mut cursor = 0usize;
        for row in rows {
            assert_eq!(
                combined.matches(row).count(),
                1,
                "row should appear exactly once: {row}"
            );
            let position = combined[cursor..]
                .find(row)
                .unwrap_or_else(|| panic!("row appears out of order or is missing: {row}"));
            cursor += position + row.len();
        }
    }

    #[test]
    fn empty_content_returns_no_chunks() {
        assert!(split_document("", TOKENS, OVERLAP).is_empty());
    }

    #[test]
    fn short_content_returns_single_chunk() {
        let chunks = split_document("Hello world", TOKENS, OVERLAP);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, "Hello world");
        assert_eq!(chunks[0].byte_offset, 0);
        assert_eq!(chunks[0].char_offset, 0);
        assert_eq!(chunks[0].chunk_index, 0);
    }

    #[test]
    fn long_content_is_split_into_multiple_chunks() {
        let paragraph = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ";
        let content = paragraph.repeat(50); // ~2850 chars ≈ 712 tokens
        let chunks = split_document(&content, TOKENS, OVERLAP);
        assert!(
            chunks.len() > 1,
            "expected multiple chunks, got {}",
            chunks.len()
        );
    }

    #[test]
    fn chunk_indices_are_sequential() {
        let paragraph = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ";
        let content = paragraph.repeat(50);
        let chunks = split_document(&content, TOKENS, OVERLAP);
        for (i, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.chunk_index, i as u32);
        }
    }

    #[test]
    fn markdown_structure_is_respected() {
        let content = format!(
            "# Heading 1\n\n{}\n\n# Heading 2\n\n{}",
            "First section content. ".repeat(20),
            "Second section content. ".repeat(20),
        );
        let chunks = split_document(&content, TOKENS, OVERLAP);
        assert!(chunks.len() >= 2);
    }

    #[test]
    fn section_path_set_for_h1() {
        let content = format!("# Architecture\n\n{}", "Content. ".repeat(20));
        let chunks = split_document(&content, TOKENS, OVERLAP);
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert_eq!(chunk.section_path, vec!["Architecture"]);
            assert_eq!(chunk.section_anchor, "architecture");
        }
    }

    #[test]
    fn section_path_set_for_h2_under_h1() {
        let body = "Storage details. ".repeat(15);
        let content = format!(
            "# Architecture\n\n{}\n\n## Storage Layer\n\n{}",
            "Intro. ".repeat(15),
            body
        );
        let chunks = split_document(&content, TOKENS, OVERLAP);
        let storage_chunks: Vec<_> = chunks
            .iter()
            .filter(|c| c.section_path.len() == 2)
            .collect();
        assert!(
            !storage_chunks.is_empty(),
            "expected at least one chunk under Storage Layer"
        );
        assert_eq!(
            storage_chunks[0].section_path,
            vec!["Architecture", "Storage Layer"]
        );
        assert_eq!(storage_chunks[0].section_anchor, "storage-layer");
    }

    #[test]
    fn section_anchors_are_the_ids_the_page_renderer_emits() {
        let body = "Enough words to make this section stand on its own. ".repeat(4);
        let content = format!(
            "# Code Guidelines\n\n{body}\n\n## 3. Development flux {{#_development_flux}}\n\n{body}\n\n\
             ## Use `cargo fmt` & **clippy**\n\n{body}\n\n## Plain Section\n\n{body}"
        );
        let html = crate::rendering::markdown::render_markdown(&content);
        let chunks = split_document(&content, TOKENS, OVERLAP);
        let anchors: Vec<&str> = chunks
            .iter()
            .filter(|c| c.section_path.len() == 2)
            .map(|c| c.section_anchor.as_str())
            .collect();
        assert_eq!(
            anchors,
            [
                "_development_flux",
                "use-cargo-fmt-amp-clippy",
                "plain-section"
            ]
        );
        for anchor in anchors {
            assert!(
                html.contains(&format!("id=\"{anchor}\"")),
                "{anchor} is not an id of the rendered page: {html}"
            );
        }
    }

    #[test]
    fn a_large_code_block_repeats_no_line_and_keeps_its_line_breaks() {
        let lines: Vec<String> = (0..120).map(|i| format!("key_{i}: value {i}")).collect();
        let block = format!("```yaml\n---\n{}\n```", lines.join("\n"));
        let content = format!("# Config\n\nThe settings of the service.\n\n{block}\n");
        let chunks = split_document(&content, TOKENS, OVERLAP);
        let whole: Vec<_> = chunks.iter().filter(|c| c.text.contains(&block)).collect();
        assert_eq!(whole.len(), 1, "the block is whole and as written");
        for line in &lines {
            let line = format!("{line}\n");
            assert_eq!(
                chunks
                    .iter()
                    .map(|c| c.text.matches(&line).count())
                    .sum::<usize>(),
                1
            );
        }
    }

    #[test]
    fn a_code_block_that_no_model_reads_whole_is_split() {
        let body: String = (0..1500)
            .map(|i| format!("key_{i}: value number {i}\n"))
            .collect();
        let content = format!("# Config\n\n```yaml\n{body}```\n");
        let chunks = split_document(&content, TOKENS, OVERLAP);
        let tokenizer = cl100k_base().unwrap();
        assert!(chunks.len() > 5);
        for chunk in &chunks {
            assert!(tokenizer.encode_ordinary(&chunk.text).len() < MAX_CODE_TOKENS + 20);
            assert!(chunk.text.contains("```yaml\n") && chunk.text.ends_with("```"));
        }
        for i in [0, 777, 1499] {
            let line = format!("key_{i}: value number {i}\n");
            assert_eq!(chunks.iter().filter(|c| c.text.contains(&line)).count(), 1);
        }
    }

    /// Enough text to fill more than one chunk.
    fn long_text(topic: &str) -> String {
        format!("The {topic} cluster runs the service with its own settings. ").repeat(60)
    }

    #[test]
    fn a_passage_has_the_h3_it_is_in_and_the_section_above() {
        let content = format!(
            "# Deploy\n\n## Environments\n\n{}\n\n### Staging\n\n{}\n\n### Production\n\n{}\n\n\
             ```sh\n### not a heading\n```\n\n## Rollback\n\n{}",
            long_text("shared"),
            long_text("staging"),
            long_text("production"),
            long_text("previous"),
        );
        let html = crate::rendering::markdown::render_markdown(&content);
        let chunks = split_document(&content, TOKENS, OVERLAP);
        for (topic, path, anchor, h3) in [
            (
                "shared",
                vec!["Deploy", "Environments"],
                "environments",
                None,
            ),
            (
                "staging",
                vec!["Deploy", "Environments", "Staging"],
                "environments",
                Some("staging"),
            ),
            (
                "production",
                vec!["Deploy", "Environments", "Production"],
                "environments",
                Some("production"),
            ),
            ("previous", vec!["Deploy", "Rollback"], "rollback", None),
        ] {
            let about = format!("The {topic} cluster");
            let mostly = |c: &&SplitChunk| {
                c.text.matches(&about).count() * 2 > c.text.matches(" cluster runs").count()
            };
            let found: Vec<_> = chunks.iter().filter(mostly).collect();
            assert!(found.len() > 1, "{topic}");
            for chunk in found {
                assert_eq!(chunk.section_path, path);
                assert_eq!(chunk.section_anchor, anchor);
                assert_eq!(chunk.subsection_anchor.as_deref(), h3);
                for id in [Some(anchor), h3].into_iter().flatten() {
                    assert!(html.contains(&format!("id=\"{id}\"")));
                }
            }
        }
    }

    #[test]
    fn headings_with_the_same_text_have_the_ids_of_the_page() {
        // The short sections are merged, which moves the text after them.
        let content = format!(
            "# API\n\n## Create\n\nPOST.\n\n### Example\n\n{}\n\n## Delete\n\n### Example\n\n{}\n\n\
             ## Notes\n\n### Example\n\nShort.\n\n## Create\n\n### Example\n\n{}",
            long_text("create"),
            long_text("delete"),
            long_text("second"),
        );
        let html = crate::rendering::markdown::render_markdown(&content);
        let chunks = split_document(&content, TOKENS, OVERLAP);
        for (topic, section, anchor, h3) in [
            ("create", "Create", "create", "example"),
            ("delete", "Delete", "delete", "example-1"),
            ("second", "Create", "create-1", "example-3"),
        ] {
            let about = format!("The {topic} cluster");
            for chunk in chunks.iter().filter(|c| c.text.contains(&about)) {
                assert_eq!(chunk.section_path, ["API", section, "Example"]);
                assert_eq!(chunk.section_anchor, anchor);
                assert_eq!(chunk.subsection_anchor.as_deref(), Some(h3));
            }
            for id in [anchor, h3] {
                assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1);
            }
        }
    }

    #[test]
    fn a_heading_that_the_page_shows_as_text_still_names_its_passages() {
        // The tag holds the line below it, as CommonMark reads it.
        let content = format!(
            "# Tips\n\n## Build\n\n<hr></hr>\n### Errors\n\n{}\n\n<hr></hr>\n## Release\n\n{}",
            long_text("build"),
            long_text("release"),
        );
        let chunks = split_document(&content, TOKENS, OVERLAP);
        let first = |topic: &str| {
            let about = format!("The {topic} cluster");
            chunks.iter().find(|c| c.text.contains(&about)).unwrap()
        };
        assert_eq!(first("build").section_path, ["Tips", "Build", "Errors"]);
        assert_eq!(first("build").subsection_anchor.as_deref(), Some("build"));
        assert_eq!(first("release").section_path, ["Tips", "Release"]);
        assert_eq!(first("release").section_anchor, "release");
    }

    #[test]
    fn a_heading_is_never_a_chunk_of_its_own() {
        let table: String = (0..60)
            .map(|i| format!("| name-{i} | value-{i} |\n"))
            .collect();
        let content = format!(
            "# Guide\n\n{0}\n\n## Settings\n\n### Ports\n\n| Name | Value |\n| --- | --- |\n{table}\n\
             <!-- START -->\n\n### Limits\n\n{0}\n\n### Last\n",
            long_text("main").replace(". ", ", "),
        );
        let chunks = split_document(&content, 80, 20);
        for chunk in &chunks {
            assert!(
                chunk.text.chars().count() > 40,
                "near empty: {:?}",
                chunk.text
            );
        }
        for heading in ["### Ports", "### Limits", "### Last"] {
            assert_eq!(
                chunks.iter().filter(|c| c.text.contains(heading)).count(),
                1,
                "{heading}"
            );
        }
        let ports = chunks
            .iter()
            .find(|c| c.text.contains("### Ports"))
            .unwrap();
        assert!(ports.text.contains("| name-0 | value-0 |"));
    }

    #[test]
    fn small_sections_are_merged() {
        let content = "# A\n\nShort.\n\n# B\n\nAlso short.\n";
        let chunks = split_document(content, TOKENS, OVERLAP);
        assert_eq!(chunks.len(), 1, "expected merged into a single chunk");
        assert!(chunks[0].text.contains("Short."));
        assert!(chunks[0].text.contains("Also short."));
    }

    #[test]
    fn headings_inside_code_blocks_are_ignored() {
        let body = "Real content. ".repeat(5);
        let content = format!(
            "# Real Heading\n\n```\n# Not a heading\n## Also not\n```\n\n{}",
            body
        );
        let chunks = split_document(&content, TOKENS, OVERLAP);
        for chunk in &chunks {
            assert_eq!(
                chunk.section_path,
                vec!["Real Heading"],
                "heading inside code block should not split sections"
            );
        }
    }

    #[test]
    fn comment_lines_in_any_code_block_never_become_headings() {
        let body = "Real content about the development flow. ".repeat(5);
        let fences = [
            "```gitattributes\n# denote all files that are truly binary\n*.png binary\n```",
            "~~~\n# tilde comment\n## tilde section\n~~~",
            "~~~~ shell\n# long tilde fence\n~~~\n# still code\n~~~~",
            "````md\n```\n# nested backticks\n```\n# still code\n````",
            "1. Configure git:\n\n   ```\n   # indented in a list\n   ```",
            "    # indented code\n    ## its second line",
        ];
        for fence in fences {
            let content = format!(
                "# Guidelines\n\n## Development Flux\n\n{body}\n\n{fence}\n\n{body}\n\n## After\n\n{body}"
            );
            let chunks = split_document(&content, TOKENS, OVERLAP);
            let fence_chunk = chunks
                .iter()
                .find(|c| c.text.contains(fence.lines().nth(1).unwrap().trim()))
                .unwrap_or_else(|| panic!("fence body missing for {fence:?}"));
            assert_eq!(
                fence_chunk.section_path,
                vec!["Guidelines", "Development Flux"],
                "{fence:?}"
            );
            assert_eq!(fence_chunk.section_anchor, "development-flux", "{fence:?}");
            let paths: Vec<_> = chunks.iter().map(|c| c.section_path.clone()).collect();
            assert!(
                paths.contains(&vec!["Guidelines".to_string(), "After".to_string()]),
                "headings after the fence still split sections: {fence:?}"
            );
        }
    }

    #[test]
    fn large_code_fence_is_not_split() {
        // Code fence body >> chunk_size_tokens should be one oversize chunk.
        let fence_body = "    let x = 1;\n".repeat(250); // ~3750 chars ≈ 937 tokens
        let content = format!(
            "# Section\n\nIntro.\n\n```rust\n{}```\n\nOutro.\n",
            fence_body
        );
        let chunks = split_document(&content, TOKENS, OVERLAP);
        for chunk in &chunks {
            let open_count = chunk.text.matches("```rust").count();
            let close_count = chunk.text.split('\n').filter(|l| l.trim() == "```").count();
            assert_eq!(
                open_count, close_count,
                "fence opened and closed count must match within each chunk"
            );
        }
    }

    #[test]
    fn large_table_is_split_by_rows_with_repeated_header() {
        let header = "| Column A | Column B | Column C |";
        let delimiter = "| --- | --- | --- |";
        let rows: String = (0..60)
            .map(|i| format!("| val-{i} | data-{i} | info-{i} |\n"))
            .collect();
        let table = format!("{header}\n{delimiter}\n{rows}");
        let content =
            format!("# Section\n\nAn introduction before the table.\n\n{table}\nOutro.\n");
        let chunks = split_document(&content, 80, 0);
        let table_chunks = table_chunks(&chunks, header);
        assert!(
            table_chunks.len() > 1,
            "large table should be split into row-group chunks"
        );
        assert_each_table_chunk_has_header(&table_chunks, header, delimiter);
        assert!(table_chunks[0].text.contains("| val-0 |"));
        assert!(table_chunks.last().unwrap().text.contains("| val-59 |"));
        assert_eq!(
            table_chunks[0].byte_offset,
            content.find("| val-0 |").unwrap(),
            "synthetic table chunks should point at their first original data row"
        );
    }

    #[test]
    fn large_table_preserves_each_data_row_once_in_order() {
        let header = "| Row | Description |";
        let delimiter = "| --- | --- |";
        let rows: Vec<String> = (0..36)
            .map(|i| format!("| row-{i:02} | {} |\n", "detail ".repeat(5)))
            .collect();
        let table = format!("{header}\n{delimiter}\n{}", rows.concat());
        let content = format!("# Section\n\n{}\n", table);
        let chunks = split_document(&content, 70, 0);
        let table_chunks = table_chunks(&chunks, header);

        assert!(
            table_chunks.len() > 1,
            "test setup should force row-group splitting"
        );
        assert_each_table_chunk_has_header(&table_chunks, header, delimiter);
        assert_rows_once_in_order(&table_chunks, &rows);
    }

    #[test]
    fn small_table_is_isolated_from_surrounding_text() {
        let header = "| Setting | Value |";
        let delimiter = "| --- | --- |";
        let content = format!(
            "# Section\n\nAn introduction before the block.\n\n{header}\n{delimiter}\n| retries | 3 |\n\nA closing remark after the block.\n"
        );
        let chunks = split_document(&content, TOKENS, OVERLAP);
        let table_chunks = table_chunks(&chunks, header);

        assert_eq!(table_chunks.len(), 1);
        assert_each_table_chunk_has_header(&table_chunks, header, delimiter);
        assert!(table_chunks[0].text.contains("| retries | 3 |"));
        assert!(!table_chunks[0]
            .text
            .contains("An introduction before the block."));
        assert!(!table_chunks[0]
            .text
            .contains("A closing remark after the block."));
    }

    #[test]
    fn small_mermaid_block_is_isolated_from_surrounding_text() {
        let content =
            "# Section\n\nAn introduction before the block.\n\n```mermaid\nflowchart TD\nA --> B\n```\n\nA closing remark after the block.\n";
        let chunks = split_document(content, TOKENS, OVERLAP);
        let mermaid_chunks = mermaid_fenced_chunks(&chunks);

        assert_eq!(mermaid_chunks.len(), 1);
        assert!(mermaid_chunks[0].text.contains("flowchart TD"));
        assert!(!mermaid_chunks[0]
            .text
            .contains("An introduction before the block."));
        assert!(!mermaid_chunks[0]
            .text
            .contains("A closing remark after the block."));
        assert_mermaid_fence_balanced(mermaid_chunks[0]);
    }

    #[test]
    fn gfm_table_alignment_and_empty_cells_are_preserved() {
        let header = "Name | Left | Center | Right | Empty";
        let delimiter = ":--- | :--- | :---: | ---: | ---";
        let content = format!(
            "# Section\n\n{header}\n{delimiter}\nsvc | value | centered | right | \n\nAfter\n"
        );
        let chunks = split_document(&content, TOKENS, OVERLAP);
        let table_chunks = table_chunks(&chunks, header);

        assert_eq!(table_chunks.len(), 1);
        assert_each_table_chunk_has_header(&table_chunks, header, delimiter);
        assert!(table_chunks[0]
            .text
            .contains("svc | value | centered | right | "));
    }

    #[test]
    fn markdown_table_with_escaped_and_inline_code_pipes_stays_intact() {
        let content = "# Section\n\n| Pattern | Meaning |\n| --- | --- |\n| `a|b` | escaped \\| pipe |\n\nAfter\n";
        let chunks = split_document(content, TOKENS, OVERLAP);
        let table_chunks = table_chunks(&chunks, "| Pattern | Meaning |");
        assert_eq!(table_chunks.len(), 1);
        assert!(table_chunks[0].text.contains("`a|b`"));
        assert!(table_chunks[0].text.contains("escaped \\| pipe"));
    }

    #[test]
    fn oversized_table_row_is_not_split() {
        let long_cell = "long-cell ".repeat(120);
        let content = format!(
            "# Section\n\nAn introduction before the table.\n\n| A | B |\n| --- | --- |\n| key | {} |\n",
            long_cell
        );
        let chunks = split_document(&content, 40, 0);
        let table_chunks = table_chunks(&chunks, "| A | B |");
        assert_eq!(table_chunks.len(), 1);
        assert!(table_chunks[0]
            .text
            .contains(&format!("| key | {} |", long_cell)));
        assert_eq!(
            table_chunks[0].byte_offset,
            content.find("| key |").unwrap(),
            "oversized row chunk should point at the original row"
        );
    }

    #[test]
    fn multibyte_chars_in_merged_sections_do_not_panic() {
        // Regression: architecture.md in the demo corpus has box-drawing chars
        // (┌, │, └) inside a code block. A tiny intro before the diagram gets
        // merged by merge_small_sections, adding a '\n' separator that shifts
        // MarkdownSplitter offsets away from content's char boundaries.
        // Slicing content[..abs_byte_offset] used to panic on those boundaries.
        let content = "# Overview\n\nIntro.\n\n## Diagram\n\n```\n┌──────┐\n│ test │\n└──────┘\n```\n\nMore content ".to_string()
            + &"with box ┌─┐└─┘ chars ".repeat(30);
        let chunks = split_document(&content, TOKENS, OVERLAP);
        assert!(!chunks.is_empty());
        // Verify all chunks have valid char_offset (no panic, no overflow)
        let total_chars = content.chars().count();
        for chunk in &chunks {
            assert!(
                chunk.char_offset <= total_chars,
                "char_offset {} exceeds total chars {}",
                chunk.char_offset,
                total_chars
            );
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum MermaidFixtureSize {
        Small,
        Medium,
        Large,
    }

    impl MermaidFixtureSize {
        fn filler_lines(self) -> usize {
            match self {
                Self::Small => 2,
                Self::Medium => 24,
                Self::Large => 120,
            }
        }
    }

    const MERMAID_FIXTURE_TYPES: &[(&str, &str)] = &[
        ("flowchart", "flowchart TD"),
        ("graph", "graph TD"),
        ("sequenceDiagram", "sequenceDiagram"),
        ("classDiagram", "classDiagram"),
        ("stateDiagram", "stateDiagram-v2"),
        ("erDiagram", "erDiagram"),
        ("journey", "journey"),
        ("gantt", "gantt"),
        ("pie", "pie title Usage"),
        ("quadrantChart", "quadrantChart"),
        ("requirementDiagram", "requirementDiagram"),
        ("gitGraph", "gitGraph"),
        ("C4", "C4Context"),
        ("mindmap", "mindmap"),
        ("timeline", "timeline"),
        ("zenuml", "zenuml"),
        ("sankey", "sankey-beta"),
        ("xychart", "xychart-beta"),
        ("block", "block-beta"),
        ("packet", "packet-beta"),
        ("kanban", "kanban"),
        ("architecture", "architecture-beta"),
        ("radar", "radar-beta"),
        ("treemap", "treemap-beta"),
        ("venn", "venn"),
        ("ishikawa", "ishikawa"),
        ("treeView", "treeView"),
    ];

    fn mermaid_fixture(declaration: &str, size: MermaidFixtureSize) -> String {
        let mut body = String::new();
        body.push_str(declaration);
        body.push('\n');
        body.push_str("%% Mermaid splitter fixture\n");
        for i in 0..size.filler_lines() {
            body.push_str(&format!("%% fixture-line-{i}\n"));
        }
        format!("# Diagram\n\n```mermaid\n{body}```\n")
    }

    fn mermaid_fenced_chunks(chunks: &[SplitChunk]) -> Vec<&SplitChunk> {
        chunks
            .iter()
            .filter(|chunk| chunk.text.contains("```mermaid"))
            .collect()
    }

    fn assert_mermaid_fence_balanced(chunk: &SplitChunk) {
        let open_count = chunk.text.matches("```mermaid").count();
        let close_count = chunk
            .text
            .split('\n')
            .filter(|line| line.trim() == "```")
            .count();
        assert_eq!(
            open_count, close_count,
            "Mermaid fence should be balanced in chunk: {}",
            chunk.text
        );
    }

    #[test]
    fn mermaid_fixtures_are_split_or_kept_with_valid_fences() {
        for (name, declaration) in MERMAID_FIXTURE_TYPES {
            for size in [
                MermaidFixtureSize::Small,
                MermaidFixtureSize::Medium,
                MermaidFixtureSize::Large,
            ] {
                let content = mermaid_fixture(declaration, size);
                let chunks = split_document(&content, 80, 0);
                let mermaid_chunks = mermaid_fenced_chunks(&chunks);

                assert!(
                    !mermaid_chunks.is_empty(),
                    "{name} {size:?} should produce at least one Mermaid chunk"
                );
                for chunk in mermaid_chunks {
                    assert!(
                        chunk.text.contains(declaration),
                        "{name} {size:?} chunk should contain its declaration"
                    );
                    assert_mermaid_fence_balanced(chunk);
                }
            }
        }
    }
}
