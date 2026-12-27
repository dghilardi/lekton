//! The sections of a stored document, for readers that want one part of it.

use pulldown_cmark::{Event, Parser, Tag};
use rmcp::schemars;

use super::markdown::{
    add_heading_ids_simple, html_headings, is_html_body, render_events, TocHeading,
    MARKDOWN_OPTIONS,
};

/// A document split at its headings. Each has the id it has on the page, which
/// is also the `section_anchor` of the passages indexed for search.
pub struct Sections {
    content: String,
    /// Each with the offset in `content` where it starts.
    headings: Vec<(usize, TocHeading)>,
}

/// One entry of a document's outline.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[schemars(inline)]
pub struct OutlineEntry {
    pub level: u8,
    pub title: String,
    pub section_anchor: String,
    /// Characters of the section, as [`Sections::section`] returns it.
    pub chars: usize,
}

impl Sections {
    /// Split a stored body, Markdown or the HTML that the visual editor saves.
    pub fn parse(body: String) -> Self {
        if is_html_body(&body) {
            let content = add_heading_ids_simple(&body);
            let headings = html_headings(&content).collect();
            return Self { content, headings };
        }
        let headings = Parser::new_ext(&body, MARKDOWN_OPTIONS)
            .into_offset_iter()
            .filter(|(event, _)| matches!(event, Event::Start(Tag::Heading { .. })))
            // Not inside a list or a quote: cutting there would break it.
            .filter(|(_, range)| {
                let line = body[..range.start].rsplit('\n').next().unwrap_or_default();
                line.trim().is_empty()
            })
            .filter_map(|(_, range)| {
                let start = range.start;
                let source = Parser::new_ext(&body[range], MARKDOWN_OPTIONS);
                let html = add_heading_ids_simple(&render_events(source));
                let (_, heading) = html_headings(&html).next()?;
                Some((start, heading))
            })
            .collect();
        Self {
            content: body,
            headings,
        }
    }

    pub fn outline(&self) -> Vec<OutlineEntry> {
        self.headings
            .iter()
            .enumerate()
            .map(|(i, (_, heading))| OutlineEntry {
                level: heading.level,
                title: heading.text.clone(),
                section_anchor: heading.id.clone(),
                chars: self.text(i).chars().count(),
            })
            .collect()
    }

    /// The section under `anchor` with its subsections. A level 1 heading is
    /// usually the page title, so it gives only the text before the next level
    /// 1 or 2 heading, as search indexes it. An empty anchor is the text before
    /// the first heading.
    ///
    /// Headings with the same text share an anchor: all their sections are
    /// returned.
    pub fn section(&self, anchor: &str) -> Option<String> {
        if anchor.is_empty() {
            let end = self
                .headings
                .first()
                .map_or(self.content.len(), |(start, _)| *start);
            let intro = self.content[..end].trim();
            return (!intro.is_empty()).then(|| intro.to_string());
        }
        let mut found: Vec<&str> = Vec::new();
        let mut covered = 0;
        for (i, (start, heading)) in self.headings.iter().enumerate() {
            // A subsection of the same name is already in its parent's text.
            if heading.id == anchor && *start >= covered {
                found.push(self.text(i));
                covered = self.end(i);
            }
        }
        (!found.is_empty()).then(|| found.join("\n\n"))
    }

    fn text(&self, index: usize) -> &str {
        self.content[self.headings[index].0..self.end(index)].trim_end()
    }

    fn end(&self, index: usize) -> usize {
        let closing_level = self.headings[index].1.level.max(2);
        self.headings[index + 1..]
            .iter()
            .find(|(_, next)| next.level <= closing_level)
            .map_or(self.content.len(), |(start, _)| *start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "Before.\n\n# Deploy\n\nIntro.\n\n## Setup {#prep}\n\nInstall.\n\n\
        ```sh\n# not a heading\n```\n\n### Example\n\nOne.\n\n\
        ## Use `lekton`\n\nRun.\n\n- # In a list\n\n### Example\n\nTwo.\n";

    fn outline(body: &str) -> Vec<(u8, String, String)> {
        Sections::parse(body.into())
            .outline()
            .into_iter()
            .map(|e| (e.level, e.title, e.section_anchor))
            .collect()
    }

    fn entry(level: u8, title: &str, anchor: &str) -> (u8, String, String) {
        (level, title.into(), anchor.into())
    }

    #[test]
    fn outline_lists_the_headings_with_their_page_ids() {
        assert_eq!(
            outline(PAGE),
            [
                entry(1, "Deploy", "deploy"),
                entry(2, "Setup", "prep"),
                entry(3, "Example", "example"),
                entry(2, "Use lekton", "use-lekton"),
                entry(3, "Example", "example"),
            ]
        );
    }

    #[test]
    fn a_section_holds_its_subsections_and_a_title_only_its_introduction() {
        let page = Sections::parse(PAGE.into());
        let section = |anchor: &str| page.section(anchor).unwrap();

        assert_eq!(section(""), "Before.");
        assert_eq!(section("deploy"), "# Deploy\n\nIntro.");
        assert!(section("prep").starts_with("## Setup {#prep}\n\nInstall."));
        assert!(section("prep").contains("# not a heading"));
        assert!(section("prep").ends_with("### Example\n\nOne."));
        // Two headings with one anchor: neither is hidden by the other.
        assert_eq!(
            section("example"),
            "### Example\n\nOne.\n\n### Example\n\nTwo."
        );
        assert_eq!(page.section("missing"), None);
        for entry in page.outline().iter().filter(|e| e.title != "Example") {
            assert_eq!(entry.chars, section(&entry.section_anchor).chars().count());
        }
    }

    #[test]
    fn a_nested_heading_with_its_parents_anchor_is_not_repeated() {
        let page = Sections::parse("## Setup\n\nA.\n\n### Setup\n\nB.\n".into());
        assert_eq!(
            page.section("setup").unwrap(),
            "## Setup\n\nA.\n\n### Setup\n\nB."
        );
    }

    #[test]
    fn pages_saved_by_the_visual_editor_are_split_too() {
        let body =
            "<p>Before.</p><h2>Ports &amp; hosts</h2><p>80</p><h2 id=\"x\">Next</h2><p>End</p>";
        assert_eq!(
            outline(body),
            [
                entry(2, "Ports & hosts", "ports-amp-hosts"),
                entry(2, "Next", "x")
            ]
        );
        let page = Sections::parse(body.into());
        assert_eq!(page.section("").unwrap(), "<p>Before.</p>");
        assert_eq!(
            page.section("x").unwrap(),
            "<h2 id=\"x\">Next</h2><p>End</p>"
        );
    }

    #[test]
    fn a_page_without_headings_is_one_section() {
        let page = Sections::parse("Just text.\n".into());
        assert!(page.outline().is_empty());
        assert_eq!(page.section("").unwrap(), "Just text.");
        assert_eq!(Sections::parse("## Only\n\nx".into()).section(""), None);
    }
}
