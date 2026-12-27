//! The documents and files of an offline evaluation, indexed with the access
//! rules of production so that the evaluation can also ask as a reader.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::Deserialize;

use crate::api::assets::safe_content_type_from_filename;
use crate::auth::models::UserContext;
use crate::db::models::Document;
use crate::rag::attachment_acl::{attachment_access_levels, ReferencingDoc};
use crate::rag::eval::{QueryReport, RetrievedChunk};
use crate::rag::extraction::{AttachmentExtractors, ExtractionOutcome};
use crate::rag::service::RagService;
use crate::search::attachment_search::AttachmentSearchService;
use crate::search::client::{build_search_document, SearchService};

/// What a page declares between two `+++` lines at its start, all optional.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FrontMatter {
    access_level: String,
    is_draft: bool,
    tags: Vec<String>,
    source_id: Option<String>,
    release: Option<String>,
}

impl Default for FrontMatter {
    fn default() -> Self {
        Self {
            access_level: "public".into(),
            is_draft: false,
            tags: Vec::new(),
            source_id: None,
            release: None,
        }
    }
}

struct Page {
    document: Document,
    content: String,
}

/// A file linked by at least one page, whose access levels it takes.
struct Attachment {
    name: String,
    path: PathBuf,
    access_levels: Vec<String>,
    /// Slug and title of the first page that links it.
    link: (String, String),
}

pub struct Corpus {
    pages: Vec<Page>,
    attachments: Vec<Attachment>,
}

impl Corpus {
    /// Read `<bench_dir>/docs/*.md` and, if there are any,
    /// `<bench_dir>/attachments/*`. A page's slug is its file name without the
    /// extension, an attachment's key its file name.
    pub fn load(bench_dir: &Path) -> Result<Self, String> {
        let docs_dir = bench_dir.join("docs");
        let mut pages = Vec::new();
        for path in files_in(&docs_dir)? {
            if path.extension().is_some_and(|extension| extension == "md") {
                let text = fs::read_to_string(&path)
                    .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                let slug = path.file_stem().unwrap_or_default().to_string_lossy();
                let page = parse_page(&slug, &text)
                    .map_err(|e| format!("front matter of {}: {e}", path.display()))?;
                pages.push(page);
            }
        }
        if pages.is_empty() {
            return Err(format!("no .md files found in {}", docs_dir.display()));
        }

        let attachments_dir = bench_dir.join("attachments");
        let mut attachments = Vec::new();
        if attachments_dir.exists() {
            for path in files_in(&attachments_dir)? {
                attachments.push(attachment(path, &pages)?);
            }
        }
        Ok(Self { pages, attachments })
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn attachment_count(&self) -> usize {
        self.attachments.len()
    }

    /// Index every page and file, in the search indexes too when given.
    pub async fn ingest(
        &self,
        rag: &dyn RagService,
        search: Option<(&dyn SearchService, &dyn AttachmentSearchService)>,
    ) -> Result<(), String> {
        for Page { document, content } in &self.pages {
            let failed = |e| format!("indexing '{}': {e}", document.slug);
            rag.index_document(
                &document.slug,
                &document.title,
                content,
                &document.access_level,
                document.is_draft,
                &document.tags,
                document.source_id.as_deref(),
                document.release.as_deref(),
            )
            .await
            .map_err(failed)?;
            if let Some((pages, _)) = search {
                let entry = build_search_document(document, content);
                pages.index_document(&entry).await.map_err(failed)?;
            }
        }

        // No model for scanned pages: a fixture must have its text in the file.
        let extractors = AttachmentExtractors::new(0, None);
        for file in &self.attachments {
            let failed = |e| format!("indexing '{}': {e}", file.name);
            let bytes = fs::read(&file.path)
                .map_err(|e| format!("cannot read {}: {e}", file.path.display()))?;
            let content_type = safe_content_type_from_filename(&file.name);
            let extracted = extractors.extract(&bytes, content_type).await;
            let ExtractionOutcome::Extracted(pages) = extracted.map_err(failed)? else {
                return Err(format!("'{}' is not a PDF or text file", file.name));
            };
            rag.index_attachment(&file.name, &file.name, &pages, &file.access_levels, &[])
                .await
                .map_err(failed)?;
            if let Some((_, attachments)) = search {
                let (slug, title) = &file.link;
                attachments
                    .index_pages(
                        &file.name,
                        &file.name,
                        slug,
                        title,
                        &pages,
                        &file.access_levels,
                    )
                    .await
                    .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// The first source in `report` that `reader` has no right to see.
    pub fn leaked_source<'a>(
        &self,
        reader: &UserContext,
        report: &'a QueryReport,
    ) -> Option<&'a str> {
        report
            .retrieved_pre
            .iter()
            .chain(&report.retrieved_post)
            .chain(&report.retrieved_context)
            .map(RetrievedChunk::source)
            .find(|source| !self.readable(reader, source))
    }

    fn readable(&self, reader: &UserContext, source: &str) -> bool {
        let page = self.pages.iter().find(|p| p.document.slug == source);
        if let Some(Page { document, .. }) = page {
            return if document.is_draft {
                reader.can_read_draft(&document.access_level)
            } else {
                reader.can_read(&document.access_level)
            };
        }
        self.attachments
            .iter()
            .find(|file| file.name == source)
            .is_some_and(|file| file.access_levels.iter().any(|l| reader.can_read(l)))
    }
}

/// The files of a directory, by name.
fn files_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
            .path();
        if path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn parse_page(slug: &str, text: &str) -> Result<Page, String> {
    let (front_matter, content) = match text.strip_prefix("+++\n") {
        Some(rest) => {
            let (front_matter, content) = rest
                .split_once("\n+++\n")
                .ok_or("the closing `+++` line is missing")?;
            let parsed: FrontMatter = toml::from_str(front_matter).map_err(|e| e.to_string())?;
            (parsed, content)
        }
        None => (FrontMatter::default(), text),
    };
    let title = content
        .lines()
        .find_map(|line| line.strip_prefix("# "))
        .map_or_else(|| slug.replace('-', " "), |title| title.trim().to_string());
    let document = Document {
        slug: slug.to_string(),
        title,
        summary: None,
        s3_key: String::new(),
        access_level: front_matter.access_level,
        is_draft: front_matter.is_draft,
        service_owner: String::new(),
        last_updated: Utc::now(),
        tags: front_matter.tags,
        links_out: vec![],
        backlinks: vec![],
        parent_slug: None,
        order: 0,
        is_hidden: false,
        content_hash: None,
        metadata_hash: None,
        is_archived: false,
        source_path: None,
        source_id: front_matter.source_id,
        release: front_matter.release,
        is_latest: true,
        needs_reindex: false,
        skip_rag: false,
    };
    Ok(Page {
        document,
        content: content.to_string(),
    })
}

fn attachment(path: PathBuf, pages: &[Page]) -> Result<Attachment, String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let link = format!("/{name})");
    let linked_by: Vec<&Document> = pages
        .iter()
        .filter(|page| page.content.contains(&link))
        .map(|page| &page.document)
        .collect();
    let first = linked_by
        .first()
        .ok_or_else(|| format!("no page links the attachment '{name}'"))?;
    let levels: Vec<ReferencingDoc> = linked_by
        .iter()
        .map(|document| ReferencingDoc {
            access_level: &document.access_level,
            is_draft: document.is_draft,
            is_archived: false,
        })
        .collect();
    Ok(Attachment {
        access_levels: attachment_access_levels(&levels),
        link: (first.slug.clone(), first.title.clone()),
        name,
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rag::eval::read_queries;

    #[test]
    fn a_page_without_front_matter_is_public() {
        let page = parse_page("getting-started", "Welcome\n").unwrap();
        assert_eq!(page.document.title, "getting started");
        assert_eq!(page.document.access_level, "public");
        assert!(!page.document.is_draft);
        assert_eq!(page.content, "Welcome\n");
    }

    #[test]
    fn front_matter_is_read_and_left_out_of_the_text() {
        let page = parse_page(
            "plan",
            "+++\naccess_level = \"internal\"\nis_draft = true\n+++\n# The plan\n",
        )
        .unwrap();
        assert_eq!(page.document.title, "The plan");
        assert_eq!(page.document.access_level, "internal");
        assert!(page.document.is_draft);
        assert_eq!(page.content, "# The plan\n");
        // A typo in the name must not leave a private page public.
        assert!(parse_page("plan", "+++\naccess_levels = \"internal\"\n+++\n").is_err());
        assert!(parse_page("plan", "+++\nis_draft = true\n").is_err());
    }

    /// The committed suite holds together: what each question expects exists
    /// and its reader can see it.
    #[test]
    fn the_public_suite_is_consistent() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("eval");
        let corpus = Corpus::load(&dir).unwrap();
        let queries = read_queries(&dir.join("queries.jsonl")).unwrap();
        assert!(queries.iter().filter(|q| !q.unanswerable).count() >= 50);
        assert!(queries.iter().any(|q| q.unanswerable));

        let mut ids = std::collections::HashSet::new();
        for query in &queries {
            let id = query.id.as_deref().unwrap();
            assert!(ids.insert(id), "{id} is used twice");
            let reader = query.reader();
            let mut text = String::new();
            for source in &query.expected_doc_slugs {
                assert!(
                    corpus.readable(&reader, source),
                    "{id} cannot read {source}"
                );
                let page = corpus.pages.iter().find(|p| p.document.slug == *source);
                match page {
                    Some(page) => text.push_str(&page.content.to_lowercase()),
                    None if source.ends_with(".txt") => {
                        let file = dir.join("attachments").join(source);
                        text.push_str(&fs::read_to_string(file).unwrap().to_lowercase());
                    }
                    // Needs libpdfium, which not every test machine has.
                    None => continue,
                }
            }
            if query.expected_doc_slugs.iter().any(|s| s.ends_with(".pdf")) {
                continue;
            }
            for fragment in &query.expected_text_fragments {
                assert!(
                    text.contains(&fragment.to_lowercase()),
                    "{id}: no page has '{fragment}'"
                );
            }
        }
    }
}
