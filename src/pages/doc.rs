use leptos::prelude::*;
use serde::{Deserialize, Serialize};

use crate::app::{get_doc_html, NavItem};
use crate::auth::refresh_client::with_auth_retry;
use crate::components::{nav_path, pinned_doc_href, use_navigation, MarkdownContent};
use crate::rendering::markdown::TocHeading;
use crate::server::document_upload::archive_document;

const LINK_ICON: &str = "M13.828 10.172a4 4 0 00-5.656 0l-4 4a4 4 0 105.656 5.656l1.102-1.101m-.758-4.899a4 4 0 005.656 0l4-4a4 4 0 00-5.656-5.656l-1.1 1.1";
const SPARKLES_ICON: &str = "M9.813 15.904 9 18.75l-.813-2.846a4.5 4.5 0 0 0-3.09-3.09L2.25 12l2.846-.813a4.5 4.5 0 0 0 3.09-3.09L9 5.25l.813 2.846a4.5 4.5 0 0 0 3.09 3.09L15.75 12l-2.846.813a4.5 4.5 0 0 0-3.09 3.09ZM18.259 8.715 18 9.75l-.259-1.035a3.375 3.375 0 0 0-2.455-2.456L14.25 6l1.036-.259a3.375 3.375 0 0 0 2.455-2.456L18 2.25l.259 1.035a3.375 3.375 0 0 0 2.456 2.456L21.75 6l-1.035.259a3.375 3.375 0 0 0-2.456 2.456ZM16.894 20.567 16.5 21.75l-.394-1.183a2.25 2.25 0 0 0-1.423-1.423L13.5 18.75l1.183-.394a2.25 2.25 0 0 0 1.423-1.423l.394-1.183.394 1.183a2.25 2.25 0 0 0 1.423 1.423l1.183.394-1.183.394a2.25 2.25 0 0 0-1.423 1.423Z";

/// The page URL as the browser shows it (release pins and anchor included).
fn page_url() -> String {
    #[cfg(feature = "hydrate")]
    {
        web_sys::window()
            .and_then(|w| w.location().href().ok())
            .unwrap_or_default()
    }
    #[cfg(not(feature = "hydrate"))]
    String::new()
}

/// Icon-only button that copies `text` and confirms in its tooltip.
#[component]
fn CopyLinkButton(
    label: &'static str,
    icon: &'static str,
    text: Callback<(), String>,
) -> impl IntoView {
    let copied = RwSignal::new(false);
    view! {
        <div class="tooltip tooltip-bottom tooltip-end" data-tip=move || if copied.get() { "Copied!" } else { label }>
            <button
                type="button"
                aria-label=label
                class="btn btn-ghost btn-sm btn-square text-base-content/70 hover:text-primary"
                on:click=move |_| {
                    let value = text.run(());
                    #[cfg(feature = "hydrate")]
                    crate::components::copy_to_clipboard(&value);
                    let _ = value;
                    copied.set(true);
                    set_timeout(move || copied.set(false), std::time::Duration::from_millis(1500));
                }
            >
                <svg class="w-4 h-4" fill="none" stroke="currentColor" stroke-width="1.75" viewBox="0 0 24 24">
                    <path stroke-linecap="round" stroke-linejoin="round" d=icon></path>
                </svg>
            </button>
        </div>
    }
}

/// Whether the text of a page leaves its title out. Imported pages often have
/// it only in their metadata. A first heading that repeats it is title enough.
fn lacks_title(title: &str, html: &str, headings: &[TocHeading]) -> bool {
    !html.contains("<h1")
        && headings
            .first()
            .is_none_or(|first| !first.text.eq_ignore_ascii_case(title))
}

/// Data returned for rendering a document page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocPageData {
    pub title: String,
    pub html: String,
    pub headings: Vec<TocHeading>,
    pub last_updated: String,
    pub tags: Vec<String>,
    /// True when the document was created through the admin upload form, so the
    /// page can offer to edit it via that form rather than the markdown editor.
    pub is_upload_doc: bool,
    /// True when the document is managed by an external source (ingest API /
    /// lekton-sync). Such pages are read-only in the portal — editing them would
    /// be overwritten on the next sync — so no edit affordance is shown.
    pub is_sync_doc: bool,
    /// Asset key of the linked PDF for upload documents. When present (together
    /// with `is_upload_doc`), the page renders a specialized PDF layout with a
    /// prominent download card and the summary, instead of the bare stub body.
    /// `html` then holds only the rendered summary. `None` for other documents.
    pub pdf_asset_key: Option<String>,
    /// For externally-managed (sync) documents whose source is registered with a
    /// recognized provider repo URL, a link to view the source file on that repo.
    /// `None` when the source is unregistered, has no repo URL, or the host is
    /// not a known provider. Shown to all users.
    pub source_view_url: Option<String>,
    /// The import source owning this document, needed to build a release pin.
    /// `None` for documents with no source.
    pub source_id: Option<String>,
    /// The release being shown. `None` when the source is not release-managed.
    pub current_release: Option<String>,
    /// Every release this source has published, newest-published first. Empty
    /// unless versioning is enabled and the source publishes releases; the
    /// selector stays hidden below two entries, since a single release is not a
    /// choice.
    pub releases: Vec<String>,
    /// Which release currently carries the `latest` alias, so the selector can
    /// mark it and link to the unpinned URL for it.
    pub latest_release: Option<String>,
}

/// Where a page sits, by the titles and the folders of the sidebar: its URL can
/// say otherwise.
#[component]
fn Breadcrumbs(
    navigation: Resource<Result<Vec<NavItem>, ServerFnError>>,
    slug: String,
    title: String,
) -> impl IntoView {
    let folders = move || {
        let items = navigation.get().and_then(Result::ok).unwrap_or_default();
        nav_path(&items, &slug)
            .into_iter()
            .filter(|folder| folder.slug != slug)
            .map(|folder| {
                let href = pinned_doc_href(&format!("/docs/{}", folder.slug));
                view! { <li><a href=href class="hover:underline">{folder.title.clone()}</a></li> }
            })
            .collect::<Vec<_>>()
    };
    view! {
        <nav aria-label="Breadcrumb" class="breadcrumbs text-sm">
            <ol class="flex-wrap whitespace-normal wrap-anywhere">
                <li><a href="/" class="hover:underline">"Home"</a></li>
                {folders}
                // On a phone the heading right below says it.
                <li aria-current="page" class="max-sm:hidden">{title}</li>
            </ol>
        </nav>
    }
}

/// "3 sections, 12 pages": what a section holds, one level down.
fn section_contents(entries: &[NavItem]) -> String {
    let sections = entries.iter().filter(|e| !e.children.is_empty()).count();
    [(sections, "section"), (entries.len() - sections, "page")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, kind)| format!("{count} {kind}{}", if count == 1 { "" } else { "s" }))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Stands in for the page a section does not have: its entries, as the sidebar
/// lists them.
#[component]
fn SectionPage(
    navigation: Resource<Result<Vec<NavItem>, ServerFnError>>,
    section: NavItem,
) -> impl IntoView {
    view! {
        <div class="max-w-4xl">
            <div class="flex items-center justify-between gap-4 mb-5">
                <Breadcrumbs navigation slug=section.slug title=section.title.clone() />
                <CopyLinkButton label="Copy page link" icon=LINK_ICON text=Callback::new(|()| page_url()) />
            </div>
            <header class="border-b border-base-200 pb-4 mb-6">
                <h1 class="text-3xl font-bold mb-2 wrap-anywhere">{section.title}</h1>
                <p class="text-sm text-base-content/70">{section_contents(&section.children)}</p>
            </header>
            <ul class="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3" role="list">
                {section.children.into_iter().map(|entry| {
                    let href = format!("/docs/{}", entry.slug);
                    let (kind, icon) = if entry.children.is_empty() {
                        ("Page", "M9 12h6m-6 4h6m2 5H7a2 2 0 01-2-2V5a2 2 0 012-2h5.586a1 1 0 01.707.293l5.414 5.414a1 1 0 01.293.707V19a2 2 0 01-2 2z")
                    } else {
                        ("Section", "M3 7a2 2 0 012-2h4l2 2h6a2 2 0 012 2v7a2 2 0 01-2 2H5a2 2 0 01-2-2V7z")
                    };
                    view! {
                        <li>
                            <a
                                href=move || pinned_doc_href(&href)
                                class="group card h-full bg-base-100 shadow-sm border border-base-200 hover:-translate-y-0.5 hover:shadow-lg hover:border-primary/30"
                            >
                                <div class="card-body flex-row items-start gap-3 p-5">
                                    <div class="mt-0.5 rounded-lg bg-primary/10 p-2 text-primary" aria-hidden="true">
                                        <svg class="h-5 w-5" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d=icon></path>
                                        </svg>
                                    </div>
                                    <div class="min-w-0">
                                        <p class="text-[0.7rem] font-semibold uppercase tracking-[0.14em] text-base-content/70">{kind}</p>
                                        <h2 class="mt-1 text-lg font-semibold leading-snug wrap-anywhere transition-colors group-hover:text-primary">{entry.title}</h2>
                                    </div>
                                </div>
                            </a>
                        </li>
                    }
                }).collect::<Vec<_>>()}
            </ul>
        </div>
    }
}

/// Index of the heading being read: the last one that has scrolled up to the
/// top of the page. `None` above the first.
#[cfg(feature = "hydrate")]
fn heading_in_view(ids: &[String]) -> Option<usize> {
    // Just below where a link to a heading brings it.
    const READING_LINE: f64 = 120.0;
    let page = document().document_element()?;
    let below = page.scroll_height() - page.client_height() - page.scroll_top();
    // The last sections can be too short to ever reach the top.
    let read = if page.scroll_top() > 0 && below <= 1 {
        ids.len()
    } else {
        ids.partition_point(|id| {
            document()
                .get_element_by_id(id)
                .is_some_and(|h| h.get_bounding_client_rect().top() < READING_LINE)
        })
    };
    read.checked_sub(1)
}

/// Links to a page's headings, marking the one being read.
#[component]
fn TableOfContents(headings: Vec<TocHeading>) -> impl IntoView {
    if headings.is_empty() {
        return ().into_any();
    }
    let current = RwSignal::new(None::<usize>);
    let list = NodeRef::<leptos::html::Nav>::new();
    #[cfg(feature = "hydrate")]
    {
        let ids: Vec<_> = headings.iter().map(|h| h.id.clone()).collect();
        let update = move || {
            let index = heading_in_view(&ids);
            if index == current.get_untracked() {
                return;
            }
            current.set(index);
            if let (Some(list), Some(index)) = (list.get_untracked(), index) {
                if let Ok(Some(entry)) =
                    list.query_selector(&format!("li:nth-child({})", index + 1))
                {
                    crate::components::keep_in_view(&list, &entry);
                }
            }
        };
        let on_scroll = window_event_listener(leptos::ev::scroll, {
            let update = update.clone();
            move |_| update()
        });
        Effect::new(move |_| update());
        on_cleanup(move || on_scroll.remove());
    }

    view! {
        <nav
            node_ref=list
            aria-label="On this page"
            class="sticky top-20 hidden xl:block w-64 ml-8 max-h-[calc(100vh-6rem)] overflow-y-auto"
        >
            <div class="text-sm font-semibold mb-4">"On This Page"</div>
            <ul class="border-l border-base-300 text-sm">
                {headings.into_iter().enumerate().map(|(index, heading)| view! {
                    <li>
                        <a
                            href=format!("#{}", heading.id)
                            aria-current=move || (current.get() == Some(index)).then_some("location")
                            class=format!(
                                "block -ml-px border-l-2 border-transparent py-1 pr-2 wrap-anywhere text-base-content/70 hover:text-primary transition-colors aria-[current]:border-primary aria-[current]:text-base-content {}",
                                if heading.level == 3 { "pl-8" } else { "pl-4" },
                            )
                        >
                            {heading.text}
                        </a>
                    </li>
                }).collect::<Vec<_>>()}
            </ul>
        </nav>
    }
    .into_any()
}

/// Specialized layout for upload documents backed by a PDF: a prominent
/// open/download card plus the AI-generated summary, in place of the bare
/// markdown stub. Used when the document has a linked PDF asset.
#[component]
fn PdfDocContent(
    title: String,
    /// Pre-rendered, sanitized HTML of the summary (may be empty).
    summary_html: String,
    /// Asset key of the linked PDF (served at `/api/v1/assets/{key}`).
    asset_key: String,
    tags: Vec<String>,
) -> impl IntoView {
    let has_tags = !tags.is_empty();
    let has_summary = !summary_html.trim().is_empty();
    let asset_url = format!("/api/v1/assets/{asset_key}");
    let download_url = asset_url.clone();

    view! {
        <header class="mb-6">
            <h1 class="text-3xl font-bold mb-3 break-words">{title}</h1>
            <Show when=move || has_tags>
                <div class="flex flex-wrap gap-2">
                    {tags.iter().map(|tag| {
                        let tag_text = tag.clone();
                        view! { <span class="badge badge-outline badge-sm lekton-doc-tag">{tag_text}</span> }
                    }).collect::<Vec<_>>()}
                </div>
            </Show>
        </header>

        // Prominent PDF card — the primary affordance for this page.
        <div class="card bg-base-200/60 border border-base-300 mb-8">
            <div class="card-body flex-row items-center gap-4 py-4">
                <div class="flex items-center justify-center w-11 h-11 rounded-lg bg-error/10 text-error flex-shrink-0">
                    <svg class="w-6 h-6" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2"
                            d="M7 21h10a2 2 0 002-2V9.414a1 1 0 00-.293-.707l-5.414-5.414A1 1 0 0012.586 3H7a2 2 0 00-2 2v14a2 2 0 002 2z" />
                    </svg>
                </div>
                <div class="flex-1 min-w-0">
                    <div class="font-semibold leading-tight">"PDF document"</div>
                    <div class="text-sm text-base-content/70">"View the full source file"</div>
                </div>
                <div class="flex gap-2 flex-shrink-0">
                    <a href=asset_url target="_blank" rel="noopener"
                        class="btn btn-primary btn-sm gap-1.5">
                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2"
                                d="M10 6H6a2 2 0 00-2 2v10a2 2 0 002 2h10a2 2 0 002-2v-4M14 4h6m0 0v6m0-6L10 14" />
                        </svg>
                        "Open"
                    </a>
                    <a href=download_url download
                        class="btn btn-ghost btn-sm gap-1.5">
                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2"
                                d="M4 16v1a3 3 0 003 3h10a3 3 0 003-3v-1m-4-4l-4 4m0 0l-4-4m4 4V4" />
                        </svg>
                        "Download"
                    </a>
                </div>
            </div>
        </div>

        // AI-generated summary of the document.
        <Show when=move || has_summary>
            <section>
                <h2 class="text-xs font-semibold uppercase tracking-wider text-base-content/65 mb-3">
                    "Summary"
                </h2>
                <div class="prose prose-lg max-w-none">
                    <MarkdownContent html=summary_html.clone() />
                </div>
            </section>
        </Show>
    }
}

/// Document viewer page — renders markdown content fetched from S3.
#[component]
pub fn DocPage() -> impl IntoView {
    let params = leptos_router::hooks::use_params_map();
    let slug = move || params.read().get("slug").unwrap_or_default();

    // Release pins live in the URL, so changing one re-runs the resource and the
    // page re-resolves against the newly pinned release.
    let query = leptos_router::hooks::use_query_map();
    let pins = move || {
        query
            .read()
            .get_all(crate::versioning::PIN_PARAM)
            .unwrap_or_default()
    };

    // Each result keeps the slug it was read for: the URL changes first.
    let doc_resource = crate::components::reader_resource(
        move || (slug(), pins()),
        |(slug, pins)| async move {
            get_doc_html(slug.clone(), Some(pins))
                .await
                .map(|page| (slug, page))
        },
    );

    let nav_tree = use_navigation();
    // One `Title` for all the pages read here: leptos_meta 0.8 goes back to the
    // first text of a title that is built again under a `Suspense`.
    let tab_title = ArcRwSignal::new(String::new());
    let show_archive_confirm = RwSignal::new(false);
    let archiving = RwSignal::new(false);
    let archive_error = RwSignal::new(Option::<String>::None);
    let navigate = leptos_router::hooks::use_navigate();

    view! {
        <leptos_meta::Title text={
            let tab_title = tab_title.clone();
            move || tab_title.get()
        } />
        <Suspense fallback=move || view! {
            <div class="flex justify-center py-12">
                <span class="loading loading-spinner loading-lg"></span>
            </div>
        }>
            {move || {
                let name_tab = |page: &str| tab_title.set(crate::components::page_title(&[page, "Docs"]));
                name_tab("");
                doc_resource.get().map(|result| match result {
                    Ok((current_slug, Some(data))) => {
                        name_tab(&data.title);
                        let has_tags = !data.tags.is_empty();
                        let tags = data.tags.clone();
                        let current_user = use_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();
                        let navigation = expect_context::<crate::app::DelegatedNavigation>().0;
                        let editor_enabled = crate::app::use_feature(|f| f.editor);
                        let upload_enabled = crate::app::use_feature(|f| f.document_upload);
                        let is_admin = move || {
                            current_user
                                .and_then(|s| s.get())
                                .map(|u| u.is_admin)
                                .unwrap_or(false)
                        };
                        let is_upload_doc = data.is_upload_doc;
                        let is_sync_doc = data.is_sync_doc;
                        // Edit affordance by provenance: upload-origin docs use the
                        // upload form, hand-made docs use the markdown editor, and
                        // externally-managed (sync) docs are read-only (no button).
                        let hint = move |pred: fn(&crate::server::auth_fns::NavigationHints) -> bool| {
                            is_admin() || navigation.get().is_some_and(|h| pred(&h))
                        };
                        let can_edit_upload = move || {
                            upload_enabled.get() && is_upload_doc && hint(|h| h.can_upload_documents)
                        };
                        let can_archive = move || {
                            upload_enabled.get() && is_upload_doc && hint(|h| h.can_archive_documents)
                        };
                        // Content Managers edit hand-authored pages; the server checks levels.
                        let can_edit = move || {
                            editor_enabled.get() && hint(|h| h.can_edit_pages) && !is_upload_doc && !is_sync_doc
                        };
                        let edit_href = format!("/edit/{current_slug}");
                        let upload_edit_href = format!("/admin/upload?edit={current_slug}");
                        // Externally-managed docs are read-only in the portal, but
                        // when their source repo is registered with a recognized
                        // provider we link out to the file. Shown to all users.
                        let source_view_url = data.source_view_url.clone();
                        // MCP resource URI, handy as a reference for agentic chats.
                        let mcp_enabled = crate::app::use_feature(|f| f.mcp);
                        let lekton_uri = format!("lekton://docs/{current_slug}");

                        // Release selector inputs; the component hides itself when
                        // the source has fewer than two releases.
                        let sel_source_id = data.source_id.clone();
                        let sel_current = data.current_release.clone();
                        let sel_releases = data.releases.clone();
                        let sel_latest = data.latest_release.clone();

                        // Upload documents backed by a PDF get a specialized layout
                        // (download card + summary, no table of contents); everything
                        // else renders the full markdown body with its ToC.
                        let render_pdf = is_upload_doc && data.pdf_asset_key.is_some();
                        let content = if render_pdf {
                            let asset_key = data.pdf_asset_key.clone().unwrap_or_default();
                            view! {
                                <PdfDocContent
                                    title=data.title.clone()
                                    summary_html=data.html.clone()
                                    asset_key=asset_key
                                    tags=tags.clone()
                                />
                            }.into_any()
                        } else {
                            view! {
                                // Tags — shown between breadcrumb and content
                                <Show when=move || has_tags>
                                    <div class="flex flex-wrap gap-2 mb-6">
                                        {tags.iter().map(|tag| {
                                            let tag_text = tag.clone();
                                            view! {
                                                <span class="badge badge-outline badge-sm lekton-doc-tag">{tag_text}</span>
                                            }
                                        }).collect::<Vec<_>>()}
                                    </div>
                                </Show>
                                <article class="prose prose-lg max-w-none">
                                    {lacks_title(&data.title, &data.html, &data.headings)
                                        .then(|| view! { <h1>{data.title.clone()}</h1> })}
                                    <MarkdownContent html=data.html />
                                </article>
                            }.into_any()
                        };
                        let toc = if render_pdf {
                            ().into_any()
                        } else {
                            view! { <TableOfContents headings=data.headings /> }.into_any()
                        };
                        view! {
                            <div class="flex gap-8 items-start">
                                <div class="flex-1 min-w-0 max-w-4xl">
                                    // Breadcrumb row + edit button — single meta strip
                                    <div class="flex items-center justify-between gap-4 mb-5">
                                        <Breadcrumbs navigation=nav_tree slug=current_slug.clone() title=data.title.clone() />
                                        <crate::components::ReleaseSelector
                                            source_id=sel_source_id.clone()
                                            current_release=sel_current.clone()
                                            releases=sel_releases.clone()
                                            latest_release=sel_latest.clone()
                                        />
                                        <Show when=can_edit>
                                            <a
                                                href=edit_href.clone()
                                                class="btn btn-ghost btn-sm flex-shrink-0 gap-1.5 text-base-content/70 hover:text-primary"
                                            >
                                                <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                                    <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2"
                                                        d="M15.232 5.232l3.536 3.536m-2.036-5.036a2.5 2.5 0 113.536 3.536L6.5 21.036H3v-3.572L16.732 3.732z">
                                                    </path>
                                                </svg>
                                                "Edit"
                                            </a>
                                        </Show>
                                        <Show when=can_edit_upload>
                                            <a
                                                href=upload_edit_href.clone()
                                                class="btn btn-ghost btn-sm flex-shrink-0 gap-1.5 text-base-content/70 hover:text-primary"
                                            >
                                                <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                                    <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2"
                                                        d="M15.232 5.232l3.536 3.536m-2.036-5.036a2.5 2.5 0 113.536 3.536L6.5 21.036H3v-3.572L16.732 3.732z">
                                                    </path>
                                                </svg>
                                                "Edit"
                                            </a>
                                        </Show>
                                        <Show when=can_archive>
                                            <button
                                                type="button"
                                                on:click=move |_| show_archive_confirm.set(true)
                                                class="btn btn-ghost btn-sm flex-shrink-0 gap-1.5 text-base-content/70 hover:text-error"
                                            >
                                                <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                                    <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2"
                                                        d="M19 7l-.867 12.142A2 2 0 0116.138 21H7.862a2 2 0 01-1.995-1.858L5 7m5 4v6m4-6v6m1-10V4a1 1 0 00-1-1h-4a1 1 0 00-1 1v3M4 7h16">
                                                    </path>
                                                </svg>
                                                "Archive"
                                            </button>
                                        </Show>
                                        // Icon-only reader actions; the label shows as a tooltip.
                                        <div class="flex items-center flex-shrink-0">
                                            <CopyLinkButton
                                                label="Copy page link"
                                                icon=LINK_ICON
                                                text=Callback::new(|()| page_url())
                                            />
                                            <Show when=move || mcp_enabled.get()>
                                                <CopyLinkButton
                                                    label="Copy lekton:// link for AI agents"
                                                    icon=SPARKLES_ICON
                                                    text=Callback::new({
                                                        let uri = lekton_uri.clone();
                                                        move |()| uri.clone()
                                                    })
                                                />
                                            </Show>
                                            <Show when={
                                                let has = source_view_url.is_some();
                                                move || has
                                            }>
                                                <div class="tooltip tooltip-bottom tooltip-end" data-tip="View source">
                                                    <a
                                                        href=source_view_url.clone().unwrap_or_default()
                                                        target="_blank"
                                                        rel="noopener"
                                                        aria-label="View source"
                                                        class="btn btn-ghost btn-sm btn-square text-base-content/70 hover:text-primary"
                                                    >
                                                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5"
                                                                d="M17.25 6.75 22.5 12l-5.25 5.25m-10.5 0L1.5 12l5.25-5.25m7.5-3-4.5 16.5">
                                                            </path>
                                                        </svg>
                                                    </a>
                                                </div>
                                            </Show>
                                        </div>
                                    </div>
                                    {content}
                                    <div class="divider mt-12"></div>
                                    <div class="flex items-center gap-2 text-sm text-base-content/65 pb-4">
                                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2"
                                                d="M12 8v4l3 3m6-3a9 9 0 11-18 0 9 9 0 0118 0z">
                                            </path>
                                        </svg>
                                        <span>"Last updated: " {data.last_updated}</span>
                                    </div>
                                </div>
                                {toc}
                            </div>
                        }.into_any()
                    }
                    // Nothing before the navigation: a not-found state built
                    // meanwhile would leave its 404 on a section's page.
                    Ok((slug, None)) => nav_tree.get().map(|items| match items {
                        Ok(items) => match nav_path(&items, &slug).last() {
                            Some(&section) if section.slug == slug && !section.children.is_empty() => {
                                name_tab(&section.title);
                                view! { <SectionPage navigation=nav_tree section=section.clone() /> }.into_any()
                            }
                            _ => {
                                name_tab("Page not found");
                                view! { <crate::pages::NotFoundState /> }.into_any()
                            }
                        },
                        Err(e) => view! { <crate::components::ReaderErrorState error=e /> }.into_any(),
                    }).into_any(),
                    Err(e) => {
                        view! {
                            <crate::components::ReaderErrorState error=e />
                        }.into_any()
                    }
                })
            }}
        </Suspense>
        <Show when=move || show_archive_confirm.get()>
            {
                let navigate = navigate.clone();
                view! {
                    <div class="modal modal-open">
                        <div class="modal-box">
                            <h3 class="font-bold text-lg">"Archive this document?"</h3>
                            <p class="py-4 text-sm text-base-content/70">
                                "The page will no longer be listed or searchable. The linked PDF is kept and can be re-linked from a new upload. This can be undone by re-uploading with the same slug."
                            </p>
                            <Show when=move || archive_error.get().is_some()>
                                <div class="alert alert-error text-sm mb-2">
                                    <span>{move || archive_error.get().unwrap_or_default()}</span>
                                </div>
                            </Show>
                            <div class="modal-action">
                                <button
                                    type="button"
                                    class="btn btn-ghost"
                                    disabled=move || archiving.get()
                                    on:click=move |_| show_archive_confirm.set(false)
                                >
                                    "Cancel"
                                </button>
                                <button
                                    type="button"
                                    class="btn btn-error"
                                    disabled=move || archiving.get()
                                    on:click=move |_| {
                                        let current_slug = slug();
                                        let navigate = navigate.clone();
                                        archiving.set(true);
                                        archive_error.set(None);
                                        leptos::task::spawn_local(async move {
                                            match with_auth_retry(move || archive_document(current_slug.clone())).await {
                                                Ok(()) => {
                                                    navigate("/", Default::default());
                                                }
                                                Err(e) => {
                                                    archiving.set(false);
                                                    archive_error.set(Some(e.to_string()));
                                                }
                                            }
                                        });
                                    }
                                >
                                    {move || if archiving.get() { "Archiving…" } else { "Archive" }}
                                </button>
                            </div>
                        </div>
                    </div>
                }
            }
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_counts_its_subsections_apart_from_its_pages() {
        let entry = |children| NavItem {
            slug: "entry".into(),
            title: "Entry".into(),
            parent_slug: None,
            order: 0,
            has_page: true,
            children,
        };
        let page = || entry(vec![]);
        let section = || entry(vec![page(), page()]);
        assert_eq!(section_contents(&[page()]), "1 page");
        assert_eq!(section_contents(&[section(), section()]), "2 sections");
        assert_eq!(
            section_contents(&[page(), section(), page()]),
            "1 section, 2 pages"
        );
    }

    #[test]
    fn a_page_shows_its_title_unless_the_text_already_does() {
        let heading = |text: &str| TocHeading {
            level: 2,
            text: text.into(),
            id: "id".into(),
        };
        let setup = [heading("Setup"), heading("Linux")];
        assert!(lacks_title("Setup", "<p>Run it.</p>", &[]));
        assert!(lacks_title("Linux", "<h2 id=\"setup\">Setup</h2>", &setup));
        assert!(!lacks_title("setup", "<h2 id=\"setup\">Setup</h2>", &setup));
        assert!(!lacks_title("Guide", "<h1 id=\"setup\">Setup</h1>", &[]));
    }
}
