use leptos::prelude::*;
use leptos_tiptap::*;

use super::form::{self, FieldErrors};
#[cfg(feature = "hydrate")]
use super::unsaved::{self, draft_key};
use super::unsaved::{EditorDraft, EditorFields};
use crate::auth::refresh_client::with_auth_retry;
use crate::components::{described_by, focus_element, FieldError};

use super::asset_panel::AssetPanel;

#[cfg(feature = "hydrate")]
use wasm_bindgen::prelude::*;

#[cfg(feature = "hydrate")]
#[wasm_bindgen(module = "/public/js/editor-assets.js")]
extern "C" {
    #[wasm_bindgen(js_name = "visualEditorKeeps")]
    fn visual_editor_keeps(html: &str) -> bool;

    #[wasm_bindgen(js_name = "insertImage")]
    pub fn insert_image_js(editor_id: &str, src: &str, name: &str);

    #[wasm_bindgen(js_name = "uploadAndInsertImage")]
    fn upload_and_insert_image(editor_id: &str) -> js_sys::Promise;

    #[wasm_bindgen(js_name = "uploadAsset")]
    pub fn upload_asset_js() -> js_sys::Promise;
}

/// Why a page synchronised from a source cannot be opened in the editor.
pub const MANAGED_PAGE_MESSAGE: &str =
    "This page is managed outside the editor and can't be edited here.";

/// Why a Content Manager cannot open a page: it is at a level they cannot read.
pub const PAGE_DENIED_MESSAGE: &str = "You can't edit this page";

/// Metadata + body returned to the editor for an existing page.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EditorDoc {
    pub title: String,
    /// Rendered HTML body, ready for the WYSIWYG editor.
    pub html: String,
    /// The body as stored: Markdown, or HTML once saved by the WYSIWYG editor.
    pub source: String,
    pub access_level: String,
    pub parent_slug: Option<String>,
    pub order: u32,
}

/// Server function to fetch a page's content and editable metadata, for a
/// Super Admin or a global Content Manager who can read the page.
/// Returns `Ok(None)` when no page exists at `slug` (the editor then opens in
/// creation mode).
#[server(GetDocContent, "/api")]
pub async fn get_doc_content(slug: String) -> Result<Option<EditorDoc>, ServerFnError> {
    use super::access::{check_levels, editor_reader, StoredPage};
    let state = expect_context::<crate::app::AppState>();
    let user = crate::server::require_any_user(&state).await?;

    async {
        let reader = editor_reader(&state, &user).await?;
        let stored = state.document_repo.find_by_slug(&slug).await?;
        if let Some(reader) = &reader {
            let page = stored.as_ref().map(|d| StoredPage {
                level: &d.access_level,
                draft: d.is_draft,
            });
            check_levels(reader, page, None)?;
        }
        load_editor_page(
            state.document_repo.as_ref(),
            state.storage_client.as_ref(),
            &slug,
        )
        .await
    }
    .await
    .map_err(editor_error)
}

/// Plain text the page can recognise, not "Bad request: …".
#[cfg(feature = "ssr")]
fn editor_error(error: crate::error::AppError) -> ServerFnError {
    use crate::error::AppError;
    match error {
        AppError::BadRequest(message) | AppError::Forbidden(message) => ServerFnError::new(message),
        other => ServerFnError::new(other.to_string()),
    }
}

/// Fields the editor form submits to create or update a hand-authored page.
#[cfg(feature = "ssr")]
pub struct EditorPageInput {
    pub slug: String,
    pub title: String,
    /// The body: HTML from the WYSIWYG editor, or Markdown.
    pub content: String,
    pub access_level: String,
    pub parent_slug: Option<String>,
    pub order: u32,
}

/// Server function to save a hand-authored page (create or update), for a
/// Super Admin or a global Content Manager. Every attempt is audited.
#[server(SaveDocContent, "/api")]
pub async fn save_doc_content(
    slug: String,
    title: String,
    content: String,
    access_level: String,
    parent_slug: Option<String>,
    order: u32,
) -> Result<String, ServerFnError> {
    use super::access::{check_levels, editor_reader, outcome, ContentAudit, StoredPage};
    use crate::auth::authorization::Permission;
    use crate::db::audit_repository::ContentOperation;
    use crate::error::AppError;

    let state = expect_context::<crate::app::AppState>();
    let user = crate::server::require_any_user(&state).await?;
    let mut audit = ContentAudit::new(&state, &user.user_id, Permission::DocumentsEdit);

    let result = async {
        let reader = editor_reader(&state, &user).await?;
        let stored = state.document_repo.find_by_slug(slug.trim()).await?;
        let operation = match stored {
            Some(_) => ContentOperation::Update,
            None => ContentOperation::Create,
        };
        audit.target(Some(operation), slug.trim(), &access_level);
        if let Some(reader) = &reader {
            let page = stored.as_ref().map(|d| StoredPage {
                level: &d.access_level,
                draft: d.is_draft,
            });
            check_levels(reader, page, Some(&access_level))?;
        }
        audit.request().await?;
        save_editor_page(
            state.document_repo.as_ref(),
            state.asset_repo.as_ref(),
            state.document_revision_repo.as_ref(),
            state.revision_keep_last,
            state.search_service.as_deref(),
            state.rag_service.as_deref(),
            state.attachment_search_service.as_deref(),
            state.storage_client.as_ref(),
            &user.user_id,
            EditorPageInput {
                slug,
                title,
                content,
                access_level,
                parent_slug,
                order,
            },
        )
        .await
    }
    .await;
    audit.finish(outcome(&result)).await;
    result.map_err(|e| match e {
        AppError::BadRequest(message) => crate::server::bad_request(message),
        AppError::Forbidden(message) => ServerFnError::new(message),
        other => ServerFnError::new(other.to_string()),
    })
}

/// Load a page's body and editable metadata, or `None` when it does not exist. Errors when the page is managed outside the editor
/// (ingest / lekton-sync / upload form), which is read-only here.
#[cfg(feature = "ssr")]
pub async fn load_editor_page(
    document_repo: &dyn crate::db::repository::DocumentRepository,
    storage: &dyn crate::storage::client::StorageClient,
    slug: &str,
) -> Result<Option<EditorDoc>, crate::error::AppError> {
    use crate::error::AppError;

    let Some(doc) = document_repo.find_by_slug(slug).await? else {
        return Ok(None);
    };

    // Externally-managed (ingest API / lekton-sync) and upload-form documents
    // are read-only in the markdown editor: editing them here would be lost on
    // the next sync, or diverge from the upload form.
    if doc.source_id.as_deref().is_some_and(|s| !s.is_empty()) {
        return Err(AppError::BadRequest(MANAGED_PAGE_MESSAGE.into()));
    }

    let Some(content_bytes) = storage.get_object(&doc.s3_key).await? else {
        return Ok(None);
    };
    let source = String::from_utf8(content_bytes).map_err(|e| AppError::Internal(e.to_string()))?;

    Ok(Some(EditorDoc {
        title: doc.title,
        html: crate::rendering::markdown::render_for_editor(&source),
        source,
        access_level: doc.access_level,
        parent_slug: doc.parent_slug,
        order: doc.order,
    }))
}

/// Create or update a hand-authored page from the editor. Validates the slug and
/// metadata, refuses to overwrite externally-managed pages, keeps the previous
/// body in the page's history, writes the new one to storage, then persists the
/// document and reconciles search / backlinks / asset references.
#[cfg(feature = "ssr")]
#[allow(clippy::too_many_arguments)]
pub async fn save_editor_page(
    document_repo: &dyn crate::db::repository::DocumentRepository,
    asset_repo: &dyn crate::db::asset_repository::AssetRepository,
    revision_repo: &dyn crate::db::document_revision_repository::DocumentRevisionRepository,
    revision_keep_last: usize,
    search_service: Option<&dyn crate::search::client::SearchService>,
    rag_service: Option<&dyn crate::rag::service::RagService>,
    attachment_search: Option<&dyn crate::search::attachment_search::AttachmentSearchService>,
    storage: &dyn crate::storage::client::StorageClient,
    saved_by: &str,
    input: EditorPageInput,
) -> Result<String, crate::error::AppError> {
    use crate::error::AppError;

    let slug = input.slug.trim();
    if slug.is_empty() {
        return Err(AppError::BadRequest("Slug is required".into()));
    }
    if slug.contains("..") || slug.starts_with('/') {
        return Err(AppError::BadRequest("Invalid slug".into()));
    }
    if input.access_level.trim().is_empty() {
        return Err(AppError::BadRequest("Access level is required".into()));
    }
    let parent_slug = crate::api::ingest::normalize_parent_slug(input.parent_slug.as_deref())?;

    let content = input.content;
    let links_out = crate::rendering::links::extract_body_links(&content);

    let old_doc = document_repo.find_by_slug(slug).await?;
    // Refuse to overwrite externally-managed (ingest / lekton-sync) or
    // upload-form documents from the markdown editor.
    if let Some(ref d) = old_doc {
        if d.source_id.as_deref().is_some_and(|s| !s.is_empty()) {
            return Err(AppError::BadRequest(MANAGED_PAGE_MESSAGE.into()));
        }
        // This is the only copy of the page: don't overwrite it unless it is kept.
        if !crate::api::ingest::archive_revision(
            revision_repo,
            storage,
            d,
            content.as_bytes(),
            saved_by,
            revision_keep_last,
        )
        .await?
        {
            return Err(AppError::Storage(
                "the page was not saved, because its previous version could not be archived".into(),
            ));
        }
    }
    let old_links = old_doc
        .as_ref()
        .map(|d| d.links_out.clone())
        .unwrap_or_default();
    let previous_access = old_doc
        .as_ref()
        .map(|d| (d.access_level.clone(), d.is_draft));

    let doc = build_editor_document(
        slug,
        input.title,
        input.access_level,
        parent_slug,
        input.order,
        links_out,
        old_doc,
    );

    // The body lives in storage; finalize_document_save only persists metadata
    // and reconciles the derived indexes, so write the content here first.
    storage
        .put_object(&doc.s3_key, content.clone().into_bytes())
        .await?;

    let result = finalize_document_save(
        document_repo,
        asset_repo,
        search_service,
        rag_service,
        attachment_search,
        storage,
        doc,
        &content,
        &old_links,
        previous_access
            .as_ref()
            .map(|(level, draft)| (level.as_str(), *draft)),
    )
    .await;

    if result.is_ok() {
        metrics::counter!("lekton_editor_saves_total").increment(1);
    }
    result
}

/// Build the `Document` to persist. Metadata the form owns (title, access level,
/// parent, order) comes from the input; fields it does not (summary, draft state,
/// tags, backlinks, visibility, RAG opt-out, service owner) are preserved from the
/// existing page on edit and defaulted on creation. A hand-authored page never carries a
/// `source_id`, so it stays editable here.
#[cfg(feature = "ssr")]
fn build_editor_document(
    slug: &str,
    title: String,
    access_level: String,
    parent_slug: Option<String>,
    order: u32,
    links_out: Vec<String>,
    old_doc: Option<crate::db::models::Document>,
) -> crate::db::models::Document {
    use chrono::Utc;

    let (summary, is_draft, service_owner, tags, backlinks, is_hidden, skip_rag) = match &old_doc {
        Some(d) => (
            d.summary.clone(),
            d.is_draft,
            d.service_owner.clone(),
            d.tags.clone(),
            d.backlinks.clone(),
            d.is_hidden,
            d.skip_rag,
        ),
        None => (
            None,
            false,
            "web-editor".to_string(),
            vec![],
            vec![],
            false,
            false,
        ),
    };

    crate::db::models::Document {
        slug: slug.to_string(),
        title,
        summary,
        s3_key: format!("docs/{}.md", slug.replace('/', "_")),
        access_level,
        is_draft,
        service_owner,
        last_updated: Utc::now(),
        tags,
        links_out,
        backlinks,
        parent_slug,
        order,
        is_hidden,
        content_hash: None,
        metadata_hash: None,
        is_archived: false,
        source_path: None,
        source_id: None,
        release: None,
        is_latest: true,
        needs_reindex: false,
        skip_rag,
    }
}

/// Index the document into search and RAG, persist it, reconcile backlinks and
/// asset references, and report the outcome.
///
/// Indexing runs *before* the metadata upsert so the stored document records
/// whether it is in sync: an indexing failure leaves a durable `needs_reindex`
/// flag (mirroring the ingest API) instead of silently reporting success. Any
/// sink failure (search, RAG or asset reconcile) is surfaced in the returned
/// message rather than swallowed.
#[cfg(feature = "ssr")]
#[allow(clippy::too_many_arguments)]
async fn finalize_document_save(
    document_repo: &dyn crate::db::repository::DocumentRepository,
    asset_repo: &dyn crate::db::asset_repository::AssetRepository,
    search_service: Option<&dyn crate::search::client::SearchService>,
    rag_service: Option<&dyn crate::rag::service::RagService>,
    attachment_search: Option<&dyn crate::search::attachment_search::AttachmentSearchService>,
    storage: &dyn crate::storage::client::StorageClient,
    mut doc: crate::db::models::Document,
    content: &str,
    old_links: &[String],
    previous_access: Option<(&str, bool)>,
) -> Result<String, crate::error::AppError> {
    let slug = doc.slug.clone();
    let links_out = doc.links_out.clone();

    // Index into every enabled index before persisting so `needs_reindex`
    // records whether the stored document is in sync with all of them. RAG
    // too: its chunks carry the access level, so a page moved from public to
    // internal would otherwise stay retrievable by everyone. A hidden page
    // must not be in search or RAG at all, so it is removed from both instead.
    let targets = crate::indexing::IndexTargets {
        search: search_service,
        rag: rag_service,
    };
    let mut warnings = if doc.is_hidden {
        crate::indexing::remove_everywhere(targets, &slug).await
    } else {
        crate::indexing::index_everywhere_replacing(targets, &doc, content, previous_access).await
    };
    for warning in &warnings {
        tracing::warn!(slug = %slug, "Failed to reconcile document indexes: {warning}");
    }
    doc.needs_reindex = !warnings.is_empty();

    document_repo.create_or_update(doc).await?;
    document_repo
        .update_backlinks(&slug, old_links, &links_out)
        .await?;

    // Reconcile asset references so referenced assets record this document.
    let asset_keys = crate::rendering::links::extract_body_asset_keys(content);
    match asset_repo.set_references(&slug, &asset_keys).await {
        Ok(affected) => {
            // Recompute over the full current key set (plus dropped ones) so a
            // change to this document's access_level/draft state propagates to
            // its attachments even when its referenced assets are unchanged.
            if let Some(rag) = rag_service {
                let mut to_recompute = affected;
                for key in &asset_keys {
                    if !to_recompute.contains(key) {
                        to_recompute.push(key.clone());
                    }
                }
                if !to_recompute.is_empty() {
                    crate::rag::attachment_extraction::recompute_access_levels(
                        rag,
                        asset_repo,
                        document_repo,
                        storage,
                        attachment_search,
                        &to_recompute,
                    )
                    .await;
                }
            }
        }
        Err(e) => {
            tracing::warn!(slug = %slug, "Failed to update asset references: {e}");
            warnings.push(format!("asset reference update failed: {e}"));
        }
    }

    if warnings.is_empty() {
        Ok(format!("Document '{slug}' saved successfully"))
    } else {
        Ok(format!(
            "Document '{slug}' saved, but some indexing did not complete: {}. \
             It will be reconciled on the next reindex.",
            warnings.join("; ")
        ))
    }
}

/// The editor page component. Renders the WYSIWYG editor for an existing
/// hand-authored page (edit mode) or, when no page exists at the route slug, a
/// blank editor with an editable slug for creating one (creation mode).
#[component]
pub fn EditorPage() -> impl IntoView {
    let current_user = use_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();
    let editor_error = RwSignal::new(false);
    #[cfg(feature = "hydrate")]
    let editor_ready = RwSignal::new(false);
    #[cfg(feature = "hydrate")]
    Effect::new(move || {
        leptos::task::spawn_local(async move {
            let load = js_sys::eval("import(document.querySelector('meta[name=\"lekton-asset\"][data-path=\"/js/editor-loader.js\"]')?.content || '/js/editor-loader.js').then(m=>m.load())");
            match load {
                Ok(promise) => {
                    match wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(promise)).await
                    {
                        Ok(_) => editor_ready.set(true),
                        Err(_) => editor_error.set(true),
                    }
                }
                Err(_) => editor_error.set(true),
            }
        });
    });

    let params = leptos_router::hooks::use_params_map();
    let route_slug = move || params.read().get("slug").unwrap_or_default();

    #[allow(clippy::redundant_closure)]
    let doc_resource = crate::components::reader_resource(move || route_slug(), get_doc_content);
    let levels_resource = crate::components::reader_resource(|| (), |_| list_levels());
    let nav_resource =
        crate::components::reader_resource(|| (), |_| crate::server::nav::get_navigation(None));

    let (msg, set_msg) = signal(TiptapInstanceMsg::Noop);
    let (value, set_value) = signal(String::new());
    let (title, set_title) = signal(String::new());
    let (slug, set_slug) = signal(String::new());
    let (access_level, set_access_level) = signal(String::new());
    let (parent_slug, set_parent_slug) = signal(String::new());
    let (order, set_order) = signal(0u32);
    let (_selection, set_selection) = signal(TiptapSelectionState::default());
    let (save_status, set_save_status) = signal(String::new());
    let (saving, set_saving) = signal(false);
    // Sentinel: the route slug whose content is currently loaded in the editor
    // signals. The Effect below only prefills when the route changes, so
    // in-progress edits are never clobbered by a resource refetch for the same doc.
    let (loaded_slug, set_loaded_slug) = signal(Option::<String>::None);

    // Unsaved changes are measured against what was last loaded or saved. The
    // body counts as edited once TipTap reports a change, since it normalises
    // the loaded HTML; the other fields compare by value.
    let baseline = RwSignal::new(EditorFields::default());
    let baseline_content = RwSignal::new(String::new());
    let content_edited = RwSignal::new(false);
    // The body as stored. It is saved again as it is unless it was edited:
    // what TipTap is given is only its rendering.
    let source = RwSignal::new(String::new());
    // Whether the body is edited as its source, unknown until TipTap is asked.
    let as_source = RwSignal::new(None::<bool>);
    let source_mode = Memo::new(move |_| as_source.get() == Some(true));
    let current_fields = move || EditorFields {
        slug: slug.get(),
        title: title.get(),
        access_level: access_level.get(),
        parent_slug: parent_slug.get(),
        order: order.get(),
    };
    let dirty = Signal::derive(move || {
        loaded_slug.with(Option::is_some)
            && (content_edited.get() || current_fields() != baseline.get())
    });
    // A local draft left by an earlier visit, offered until restored or discarded.
    let draft_offer = RwSignal::new(None::<EditorDraft>);
    let disabled = Signal::derive(move || draft_offer.with(Option::is_some));
    // Bumped to recreate TipTap, which only reads its content when created.
    let editor_epoch = RwSignal::new(0u32);

    Effect::new(move || {
        let current_slug = route_slug();
        if let Some(Ok(maybe)) = doc_resource.get() {
            if loaded_slug.get_untracked().as_deref() != Some(current_slug.as_str()) {
                let (fields, content, stored) = match maybe {
                    Some(doc) => (
                        EditorFields {
                            slug: current_slug.clone(),
                            title: doc.title,
                            access_level: doc.access_level,
                            parent_slug: doc.parent_slug.unwrap_or_default(),
                            order: doc.order,
                        },
                        doc.html,
                        doc.source,
                    ),
                    // Creation mode: seed the (editable) slug from the route, if any.
                    None => (
                        EditorFields {
                            slug: current_slug.clone(),
                            ..Default::default()
                        },
                        String::new(),
                        String::new(),
                    ),
                };
                set_slug.set(fields.slug.clone());
                set_title.set(fields.title.clone());
                set_value.set(content.clone());
                set_access_level.set(fields.access_level.clone());
                set_parent_slug.set(fields.parent_slug.clone());
                set_order.set(fields.order);
                content_edited.set(false);
                #[cfg(feature = "hydrate")]
                {
                    let key = draft_key(&current_slug);
                    if let Some(draft) = unsaved::browser::load_draft(&key) {
                        let current = if draft.as_source { &stored } else { &content };
                        if draft.differs_from(&fields, current) {
                            draft_offer.set(Some(draft));
                        } else {
                            unsaved::browser::remove_draft(&key);
                        }
                    }
                }
                source.set(stored);
                as_source.set(None);
                baseline.set(fields);
                baseline_content.set(content);
                set_loaded_slug.set(Some(current_slug));
            }
        }
    });

    // A page TipTap would not give back whole is edited as its source.
    #[cfg(feature = "hydrate")]
    Effect::new(move || {
        if !editor_ready.get()
            || loaded_slug.with(Option::is_none)
            || as_source.with(Option::is_some)
        {
            return;
        }
        let keeps = visual_editor_keeps(&value.get_untracked());
        if !keeps {
            let stored = source.get_untracked();
            content_edited.set(false);
            baseline_content.set(stored.clone());
            set_value.set(stored);
        }
        as_source.set(Some(!keeps));
    });

    // Keep a local draft while there are unsaved changes, and drop it once
    // they are saved or reverted; an offered draft is left untouched.
    #[cfg(feature = "hydrate")]
    Effect::new(move || {
        let Some(route) = loaded_slug.get() else {
            return;
        };
        if draft_offer.with(Option::is_some) {
            return;
        }
        let key = draft_key(&route);
        if dirty.get() {
            let draft = EditorDraft {
                fields: current_fields(),
                content: value.get(),
                as_source: source_mode.get(),
                saved_at: unsaved::browser::now(),
            };
            unsaved::browser::store_draft(&key, &draft);
        } else {
            unsaved::browser::remove_draft(&key);
        }
    });
    #[cfg(feature = "hydrate")]
    unsaved::browser::install_leave_guard(dirty);

    let restore_draft = move |_| {
        if let Some(draft) = draft_offer.get_untracked() {
            set_slug.set(draft.fields.slug);
            set_title.set(draft.fields.title);
            set_access_level.set(draft.fields.access_level);
            set_parent_slug.set(draft.fields.parent_slug);
            set_order.set(draft.fields.order);
            content_edited.set(draft.content != baseline_content.get_untracked());
            set_value.set(draft.content);
            as_source.set(draft.as_source.then_some(true));
            editor_epoch.update(|epoch| *epoch += 1);
            draft_offer.set(None);
        }
    };
    let discard_draft = move |_| {
        #[cfg(feature = "hydrate")]
        if let Some(route) = loaded_slug.get_untracked() {
            unsaved::browser::remove_draft(&draft_key(&route));
        }
        draft_offer.set(None);
    };

    // Per-field validation messages, shown next to their field.
    let field_errors = RwSignal::new(FieldErrors::default());
    let field_error = move |pick: fn(&FieldErrors) -> &Option<String>| {
        Signal::derive(move || field_errors.with(|errors| pick(errors).clone()))
    };
    let slug_error = field_error(|e| &e.slug);
    let title_error = field_error(|e| &e.title);
    let access_error = field_error(|e| &e.access_level);
    let invalid =
        |error: Signal<Option<String>>| move || error.with(Option::is_some).then_some("true");
    let describe = |error: Signal<Option<String>>, error_id: &'static str| {
        move || described_by(None, error_id, error.with(Option::is_some))
    };

    let save_action = crate::components::browser_action(move |_: &()| {
        let current_slug = slug.get();
        let current_title = title.get();
        let current_content = value.get();
        let body = if content_edited.get() {
            current_content.clone()
        } else {
            source.get()
        };
        let current_access_level = access_level.get();
        let current_parent = {
            let p = parent_slug.get();
            if p.is_empty() {
                None
            } else {
                Some(p)
            }
        };
        let current_order = order.get();
        let saved_fields = EditorFields {
            slug: current_slug.clone(),
            title: current_title.clone(),
            access_level: current_access_level.clone(),
            parent_slug: current_parent.clone().unwrap_or_default(),
            order: current_order,
        };
        async move {
            set_saving.set(true);
            set_save_status.set(String::new());
            let saved_body = body.clone();
            match with_auth_retry(move || {
                save_doc_content(
                    current_slug.clone(),
                    current_title.clone(),
                    body.clone(),
                    current_access_level.clone(),
                    current_parent.clone(),
                    current_order,
                )
            })
            .await
            {
                Ok(msg) => {
                    // Edits made while saving stay unsaved.
                    content_edited.set(value.get_untracked() != current_content);
                    baseline_content.set(current_content);
                    source.set(saved_body);
                    baseline.set(saved_fields);
                    set_save_status.set(msg);
                }
                Err(e) => {
                    let message = e.to_string();
                    match form::field_errors_from_server(&message) {
                        Some(errors) => {
                            if let Some(id) = errors.first_invalid_id() {
                                focus_element(id);
                            }
                            field_errors.set(errors);
                        }
                        None => set_save_status
                            .set(format!("Error: {}", form::server_message(&message))),
                    }
                }
            }
            set_saving.set(false);
        }
    });

    let on_save = move |_| {
        if disabled.get_untracked() {
            return;
        }
        let errors = form::validate(&current_fields());
        if let Some(id) = errors.first_invalid_id() {
            field_errors.set(errors);
            focus_element(id);
            return;
        }
        field_errors.set(FieldErrors::default());
        save_action.dispatch(());
    };

    view! {
        <Suspense fallback=move || view! { <div class="loading loading-spinner loading-lg"></div> }>
            {move || {
                doc_resource.get().map(|result| match result {
                    Ok(existing) => {
                        let is_new = existing.is_none();
                        view! {
                            <div class="space-y-4">
                                <leptos_meta::Title text=move || {
                                    let page = if is_new { "Create page".to_string() } else { format!("Edit {}", route_slug()) };
                                    crate::components::page_title(&[&page, "Editor"])
                                } />
                                <h2 class="text-2xl font-bold">
                                    {if is_new { "Create Page" } else { "Edit Page" }}
                                </h2>

                                {move || draft_offer.get().map(|_| view! {
                                    <div class="alert alert-info" role="status">
                                        <span>"This page has unsaved changes from an earlier visit, kept in this browser. Restore or discard the draft before editing."</span>
                                        <div class="flex gap-2">
                                            <button type="button" class="btn btn-sm btn-primary" on:click=restore_draft>"Restore draft"</button>
                                            <button type="button" class="btn btn-sm btn-ghost" on:click=discard_draft>"Discard draft"</button>
                                        </div>
                                    </div>
                                })}

                                <fieldset disabled=move || disabled.get() class="min-w-0 space-y-4 border-0 p-0" aria-label="Page editor">
                                // Slug — editable only when creating a new page.
                                <div class="form-control">
                                    <label class="label" for=form::SLUG_ID>
                                        <span class="label-text font-semibold">"Slug (page path)"</span>
                                    </label>
                                    {if is_new {
                                        view! {
                                            <input
                                                id=form::SLUG_ID
                                                type="text"
                                                class="input input-bordered w-full"
                                                placeholder="e.g. guides/getting-started"
                                                required=true
                                                aria-invalid=invalid(slug_error)
                                                aria-describedby=describe(slug_error, "editor-slug-error")
                                                prop:value=slug
                                                on:input=move |ev| {
                                                    field_errors.update(|e| e.slug = None);
                                                    set_slug.set(event_target_value(&ev));
                                                }
                                            />
                                        }.into_any()
                                    } else {
                                        view! {
                                            <input id=form::SLUG_ID type="text" class="input input-bordered w-full" prop:value=slug disabled=true />
                                        }.into_any()
                                    }}
                                    <FieldError id="editor-slug-error" error=slug_error />
                                </div>

                                // Title input
                                <div class="form-control">
                                    <label class="label" for=form::TITLE_ID>
                                        <span class="label-text font-semibold">"Document Title"</span>
                                    </label>
                                    <input
                                        id=form::TITLE_ID
                                        type="text"
                                        class="input input-bordered w-full"
                                        required=true
                                        aria-invalid=invalid(title_error)
                                        aria-describedby=describe(title_error, "editor-title-error")
                                        prop:value=title
                                        on:input=move |ev| {
                                            field_errors.update(|e| e.title = None);
                                            set_title.set(event_target_value(&ev));
                                        }
                                    />
                                    <FieldError id="editor-title-error" error=title_error />
                                </div>

                                // Access level
                                <div class="form-control">
                                    <label class="label" for=form::ACCESS_LEVEL_ID>
                                        <span class="label-text font-semibold">"Access level"</span>
                                    </label>
                                    <Suspense fallback=move || view! { <span class="loading loading-spinner loading-sm"></span> }>
                                        {move || {
                                            let levels = levels_resource.get().and_then(|r| r.ok()).unwrap_or_default();
                                            view! {
                                                <select
                                                    id=form::ACCESS_LEVEL_ID
                                                    class="select select-bordered w-full"
                                                    required=true
                                                    aria-invalid=invalid(access_error)
                                                    aria-describedby=describe(access_error, "editor-access-level-error")
                                                    prop:value=move || access_level.get()
                                                    on:change=move |e| {
                                                        field_errors.update(|e| e.access_level = None);
                                                        set_access_level.set(event_target_value(&e));
                                                    }
                                                >
                                                    <option value="" disabled selected=move || access_level.get().is_empty()>
                                                        "Select an access level…"
                                                    </option>
                                                    {levels.into_iter().map(|l| {
                                                        let name = l.name.clone();
                                                        let name_sel = l.name.clone();
                                                        let label = if l.label.is_empty() { l.name.clone() } else { l.label.clone() };
                                                        view! {
                                                            <option value=name.clone() selected=move || access_level.get() == name_sel>
                                                                {format!("{label} ({name})")}
                                                            </option>
                                                        }
                                                    }).collect::<Vec<_>>()}
                                                </select>
                                            }
                                        }}
                                    </Suspense>
                                    <FieldError id="editor-access-level-error" error=access_error />
                                </div>

                                // Parent + order
                                <div class="grid grid-cols-1 sm:grid-cols-3 gap-4">
                                    <div class="form-control sm:col-span-2">
                                        <label class="label" for=form::PARENT_ID><span class="label-text font-semibold">"Parent (optional)"</span></label>
                                        <Suspense fallback=move || view! { <span class="loading loading-spinner loading-sm"></span> }>
                                            {move || {
                                                let nav = nav_resource.get().and_then(|r| r.ok()).unwrap_or_default();
                                                let mut flat = Vec::new();
                                                flatten_nav(&nav, 0, &mut flat);
                                                view! {
                                                    <select
                                                        id=form::PARENT_ID
                                                        class="select select-bordered w-full"
                                                        prop:value=move || parent_slug.get()
                                                        on:change=move |e| set_parent_slug.set(event_target_value(&e))
                                                    >
                                                        <option value="">"— Top level —"</option>
                                                        {flat.into_iter().map(|(slug, label)| {
                                                            let slug_sel = slug.clone();
                                                            view! {
                                                                <option value=slug.clone() selected=move || parent_slug.get() == slug_sel>
                                                                    {label}
                                                                </option>
                                                            }
                                                        }).collect::<Vec<_>>()}
                                                    </select>
                                                }
                                            }}
                                        </Suspense>
                                    </div>
                                    <div class="form-control">
                                        <label class="label" for=form::ORDER_ID><span class="label-text font-semibold">"Order"</span></label>
                                        <input
                                            id=form::ORDER_ID
                                            type="number"
                                            min="0"
                                            class="input input-bordered w-full"
                                            prop:value=move || order.get().to_string()
                                            on:input=move |e| {
                                                if let Ok(n) = event_target_value(&e).parse::<u32>() {
                                                    set_order.set(n);
                                                }
                                            }
                                        />
                                    </div>
                                </div>

                                {move || source_mode.get().then(|| view! {
                                    <div class="alert" role="status">
                                        <span>"The visual editor would lose part of this page (such as tables, checklists or diagrams), so it opens as Markdown source."</span>
                                    </div>
                                })}

                                // Toolbar
                                <div class="flex flex-wrap gap-1 p-2 bg-base-200 rounded-lg" role="toolbar" aria-label="Formatting" aria-controls=form::CONTENT_ID>
                                    <Show when=move || !source_mode.get()>
                                        <button type="button" class="btn btn-sm btn-ghost" aria-label="Bold" title="Bold"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::Bold)>
                                            <strong aria-hidden="true">"B"</strong>
                                        </button>
                                        <button type="button" class="btn btn-sm btn-ghost" aria-label="Italic" title="Italic"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::Italic)>
                                            <em aria-hidden="true">"I"</em>
                                        </button>
                                        <button type="button" class="btn btn-sm btn-ghost" aria-label="Strikethrough" title="Strikethrough"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::Strike)>
                                            <s aria-hidden="true">"S"</s>
                                        </button>
                                        <div class="divider divider-horizontal mx-0" aria-hidden="true"></div>
                                        <button type="button" class="btn btn-sm btn-ghost" aria-label="Heading 1 (H1)" title="Heading 1"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::H1)>
                                            "H1"
                                        </button>
                                        <button type="button" class="btn btn-sm btn-ghost" aria-label="Heading 2 (H2)" title="Heading 2"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::H2)>
                                            "H2"
                                        </button>
                                        <button type="button" class="btn btn-sm btn-ghost" aria-label="Heading 3 (H3)" title="Heading 3"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::H3)>
                                            "H3"
                                        </button>
                                        <div class="divider divider-horizontal mx-0" aria-hidden="true"></div>
                                        <button type="button" class="btn btn-sm btn-ghost"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::BulletList)>
                                            "Bulleted list"
                                        </button>
                                        <button type="button" class="btn btn-sm btn-ghost"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::OrderedList)>
                                            "Numbered list"
                                        </button>
                                        <button type="button" class="btn btn-sm btn-ghost"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::Blockquote)>
                                            "Quote"
                                        </button>
                                        <button type="button" class="btn btn-sm btn-ghost"
                                            on:click=move |_| set_msg.set(TiptapInstanceMsg::Highlight)>
                                            "Highlight"
                                        </button>
                                        <div class="divider divider-horizontal mx-0" aria-hidden="true"></div>
                                    </Show>
                                    <button type="button" class="btn btn-sm btn-ghost"
                                        on:click=move |_| {
                                            #[cfg(feature = "hydrate")]
                                            leptos::task::spawn_local(async {
                                                let _ = wasm_bindgen_futures::JsFuture::from(
                                                    upload_and_insert_image(form::CONTENT_ID)
                                                ).await;
                                            });
                                        }>
                                        "Insert image"
                                    </button>
                                </div>

                                // Editor
                                {move || if source_mode.get() {
                                    view! {
                                        <div class="form-control">
                                            <label class="label" for=form::CONTENT_ID>
                                                <span class="label-text font-semibold">"Page content (Markdown)"</span>
                                            </label>
                                            <textarea
                                                id=form::CONTENT_ID
                                                class="textarea textarea-bordered w-full min-h-[28rem] resize-y font-mono text-sm leading-7"
                                                prop:value=value
                                                on:input=move |ev| {
                                                    let text = event_target_value(&ev);
                                                    content_edited.set(baseline_content.with_untracked(|b| *b != text));
                                                    set_value.set(text);
                                                }
                                            ></textarea>
                                        </div>
                                    }.into_any()
                                } else {
                                    view! {
                                        <div class="border border-base-300 rounded-lg min-h-[400px] p-4 bg-base-100 prose prose-lg max-w-none">
                                            <Show when=move || as_source.with(Option::is_some) fallback=move || view! {
                                                <p role="status">{move || if editor_error.get() { "The editor could not load. Reload the page to try again." } else { "Loading editor…" }}</p>
                                            }>
                                            {move || {
                                                editor_epoch.track();
                                                view! {
                                                    <TiptapInstance
                                                        id=Signal::derive(|| form::CONTENT_ID.to_string())
                                                        msg=msg
                                                        disabled=disabled
                                                        value=value
                                                        set_value=Callback::new(move |(v,): (TiptapContent,)| {
                                                            content_edited.set(true);
                                                            set_value.set(match v {
                                                                TiptapContent::Html(content) => content,
                                                                TiptapContent::Json(content) => content,
                                                            });
                                                        })
                                                        on_selection_change=Callback::new(move |(state,): (TiptapSelectionState,)| {
                                                            set_selection.set(state);
                                                        })
                                                    />
                                                }
                                            }}
                                            </Show>
                                        </div>
                                    }.into_any()
                                }}

                                // Save controls
                                <div class="flex items-center gap-4">
                                    <button
                                        class="btn btn-primary"
                                        prop:disabled=saving
                                        on:click=on_save
                                    >
                                        {move || if saving.get() {
                                            "Saving...".to_string()
                                        } else if is_new {
                                            "Create Page".to_string()
                                        } else {
                                            "Save Document".to_string()
                                        }}
                                    </button>
                                    <a
                                        href=move || {
                                            let s = slug.get();
                                            if s.is_empty() { "/".to_string() } else { format!("/docs/{s}") }
                                        }
                                        class="btn btn-ghost"
                                    >
                                        "Cancel"
                                    </a>
                                    {move || {
                                        let status = save_status.get();
                                        if status.is_empty() {
                                            view! { <span class="text-sm text-base-content/70" role="status">{move || if dirty.get() { "Unsaved changes" } else { "" }}</span> }.into_any()
                                        } else if status.starts_with("Error") {
                                            view! { <span class="text-error" role="alert">{status}</span> }.into_any()
                                        } else {
                                            view! { <span class="text-success" role="status">{status}</span> }.into_any()
                                        }
                                    }}
                                </div>

                                // Browsing and deleting every asset stays with Super Admins.
                                {move || {
                                    let admin = current_user
                                        .and_then(|user| user.get())
                                        .is_some_and(|user| user.is_admin);
                                    admin.then(|| view! { <AssetPanel /> })
                                }}
                                </fieldset>
                            </div>
                        }.into_any()
                    }
                    Err(e) => view! { <EditorUnavailable error=e slug=route_slug() /> }.into_any(),
                })
            }}
        </Suspense>
    }
}

/// Shown instead of the form when the page cannot be edited here.
#[component]
fn EditorUnavailable(error: ServerFnError, slug: String) -> impl IntoView {
    use crate::components::{PageState, RequireRole, StatePanel};
    let message = match &error {
        ServerFnError::ServerError(message) => message.as_str(),
        _ => "",
    };
    let access_message = match message {
        PAGE_DENIED_MESSAGE => Some("This page is at an access level you can't read, so you can't edit it."),
        "Insufficient permissions" | crate::auth::models::ADMIN_REQUIRED_MESSAGE => Some(
            "Editing pages is limited to administrators and Content Managers. Ask an administrator for the Content Manager role.",
        ),
        _ => None,
    };
    if crate::auth::refresh_client::is_auth_error(&error) || access_message.is_some() {
        let signed_in = !crate::auth::refresh_client::is_auth_error(&error);
        return view! {
            <RequireRole
                signed_in=Signal::derive(move || signed_in)
                action="Editing pages"
                access_message=access_message
            />
        }
        .into_any();
    }
    if message == MANAGED_PAGE_MESSAGE {
        let page_href = format!("/docs/{slug}");
        let source = crate::components::reader_resource(
            move || slug.clone(),
            |slug| crate::app::get_doc_html(slug, None),
        );
        return view! {
            <StatePanel
                kind=PageState::Managed
                title="This page is published from its source"
                message="It is synchronized from a repository, so changes made here would be overwritten. Edit the source file instead."
            >
                <Suspense fallback=|| ()>
                    {move || {
                        let source_url = source.get().and_then(Result::ok).flatten().and_then(|page| page.source_view_url);
                        // The source link leads when the repository is known.
                        let back_class = if source_url.is_some() { "btn btn-ghost" } else { "btn btn-primary" };
                        view! {
                            {source_url.map(|url| view! {
                                <a href=url target="_blank" rel="noopener" class="btn btn-primary">"View source"</a>
                            })}
                            <a href=page_href.clone() class=back_class>"Back to the page"</a>
                        }
                    }}
                </Suspense>
            </StatePanel>
        }
        .into_any();
    }
    view! { <crate::components::ReaderErrorState error=error /> }.into_any()
}

/// Wrapper so `LocalResource` gets a plain async fn for the access-level picker.
async fn list_levels() -> Result<Vec<crate::server::access_levels::AccessLevelInfo>, ServerFnError>
{
    list_editor_access_levels().await
}

/// Levels the caller may save a new page at: every level for a Super Admin,
/// the levels a Content Manager can read otherwise.
#[server(ListEditorAccessLevels, "/api")]
pub async fn list_editor_access_levels(
) -> Result<Vec<crate::server::access_levels::AccessLevelInfo>, ServerFnError> {
    let state = expect_context::<crate::app::AppState>();
    let user = crate::server::require_any_user(&state).await?;

    async {
        let reader = super::access::editor_reader(&state, &user).await?;
        let levels = state.access_level_repo.list_all().await?;
        Ok(levels
            .into_iter()
            .filter(|l| reader.as_ref().is_none_or(|r| r.can_read(&l.name)))
            .map(|l| crate::server::access_levels::AccessLevelInfo {
                name: l.name,
                label: l.label,
                description: l.description,
                inherits_from: l.inherits_from,
                is_system: l.is_system,
                can_delegate: false,
                can_receive: false,
                can_delete: false,
            })
            .collect())
    }
    .await
    .map_err(editor_error)
}

/// Flatten the navigation tree into `(slug, indented_title)` pairs for the
/// parent-page picker.
fn flatten_nav(items: &[crate::app::NavItem], depth: usize, out: &mut Vec<(String, String)>) {
    for item in items {
        let prefix = "\u{00a0}\u{00a0}".repeat(depth);
        out.push((item.slug.clone(), format!("{prefix}{}", item.title)));
        flatten_nav(&item.children, depth + 1, out);
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;
    use crate::db::asset_repository::{AssetRepository, ExtractionUpdate};
    use crate::db::document_revision_repository::{DocumentRevision, DocumentRevisionRepository};
    use crate::db::models::{Asset, Document};
    use crate::db::repository::DocumentRepository;
    use crate::error::AppError;
    use crate::search::client::{SearchDocument, SearchHit, SearchService};
    use crate::storage::client::StorageClient;
    use crate::test_utils::MockStorage;
    use async_trait::async_trait;
    use chrono::Utc;
    use std::sync::Mutex;

    /// Document repo that records the last persisted document so tests can
    /// assert what was written (in particular `needs_reindex`).
    #[derive(Default)]
    struct CapturingDocumentRepo {
        saved: Mutex<Option<Document>>,
    }

    #[async_trait]
    impl DocumentRepository for CapturingDocumentRepo {
        async fn create_or_update(&self, doc: Document) -> Result<(), AppError> {
            *self.saved.lock().unwrap() = Some(doc);
            Ok(())
        }
        async fn find_by_slug(&self, _: &str) -> Result<Option<Document>, AppError> {
            Ok(self.saved.lock().unwrap().clone())
        }
        async fn find_by_slugs(&self, _: &[String]) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn list_all(&self) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn list_by_access_levels(
            &self,
            _: Option<&[String]>,
            _: bool,
            _: &crate::versioning::ReleasePins,
        ) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn update_backlinks(
            &self,
            _: &str,
            _: &[String],
            _: &[String],
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_slug_prefix(&self, _: &str) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn set_archived(&self, _: &str, _: Option<&str>, _: bool) -> Result<(), AppError> {
            Ok(())
        }
        async fn rename_slug(&self, _: &str, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_source_path(&self, _: &str) -> Result<Option<Document>, AppError> {
            Ok(None)
        }
        async fn find_all_by_source_id(&self, _: &str) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
    }

    /// Asset repo whose `set_references` result is configurable.
    #[derive(Default)]
    struct StubAssetRepo {
        fail_set_references: bool,
    }

    #[async_trait]
    impl AssetRepository for StubAssetRepo {
        async fn create_or_update(&self, _: Asset) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_key(&self, _: &str) -> Result<Option<Asset>, AppError> {
            Ok(None)
        }
        async fn find_by_keys(&self, _: &[String]) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
        async fn list_all(&self) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
        async fn list_by_prefix(&self, _: &str) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
        async fn delete(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn update_extraction(&self, _: &str, _: ExtractionUpdate) -> Result<(), AppError> {
            Ok(())
        }
        async fn set_release_references(
            &self,
            _: &crate::db::models::DocumentReference,
            _: &[String],
        ) -> Result<Vec<String>, AppError> {
            if self.fail_set_references {
                Err(AppError::Database(
                    "simulated set_references failure".to_string(),
                ))
            } else {
                Ok(vec![])
            }
        }
        async fn list_unfinished_extractions(&self) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
    }

    /// Search service whose `index_document` result is configurable.
    #[derive(Default)]
    struct StubSearchService {
        fail_index: bool,
    }

    #[async_trait]
    impl SearchService for StubSearchService {
        async fn index_document(&self, _: &SearchDocument) -> Result<(), AppError> {
            if self.fail_index {
                Err(AppError::Internal(
                    "simulated search index failure".to_string(),
                ))
            } else {
                Ok(())
            }
        }
        async fn delete_document(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn search(
            &self,
            _: &str,
            _: Option<&[String]>,
            _: bool,
        ) -> Result<Vec<SearchHit>, AppError> {
            Ok(vec![])
        }
        async fn configure_index(&self) -> Result<(), AppError> {
            Ok(())
        }
        async fn health_check(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    fn make_doc() -> Document {
        Document {
            slug: "guide".to_string(),
            title: "Guide".to_string(),
            summary: None,
            s3_key: "docs/guide.md".to_string(),
            access_level: "public".to_string(),
            is_draft: false,
            service_owner: "web-editor".to_string(),
            last_updated: Utc::now(),
            tags: vec![],
            links_out: vec![],
            backlinks: vec![],
            parent_slug: None,
            order: 0,
            is_hidden: false,
            content_hash: None,
            metadata_hash: None,
            is_archived: false,
            source_path: None,
            source_id: None,
            release: None,
            is_latest: true,
            needs_reindex: false,
            skip_rag: false,
        }
    }

    /// Revision repo that cannot record a revision.
    struct FailingRevisionRepo;

    #[async_trait]
    impl DocumentRevisionRepository for FailingRevisionRepo {
        async fn next_revision_number(&self, _: &str) -> Result<u64, AppError> {
            Ok(1)
        }
        async fn create(&self, _: DocumentRevision) -> Result<(), AppError> {
            Err(AppError::Database("simulated create failure".to_string()))
        }
        async fn list_slugs(&self) -> Result<Vec<String>, AppError> {
            unreachable!()
        }
        async fn key_is_referenced(&self, _: &str) -> Result<bool, AppError> {
            unreachable!()
        }
        async fn delete(&self, _: &str) -> Result<bool, AppError> {
            unreachable!()
        }
        async fn find_latest(&self, _: &str) -> Result<Option<DocumentRevision>, AppError> {
            unreachable!()
        }
        async fn list_by_slug(&self, _: &str) -> Result<Vec<DocumentRevision>, AppError> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn save_refuses_to_overwrite_a_body_it_cannot_archive() {
        let doc_repo = CapturingDocumentRepo::default();
        *doc_repo.saved.lock().unwrap() = Some(make_doc());
        let storage = MockStorage::new();
        storage
            .put_object("docs/guide.md", b"| a |\n|---|".to_vec())
            .await
            .unwrap();
        let save = |content: &str| {
            save_editor_page(
                &doc_repo,
                &StubAssetRepo {
                    fail_set_references: false,
                },
                &FailingRevisionRepo,
                10,
                None,
                None,
                None,
                &storage,
                "writer",
                EditorPageInput {
                    slug: "guide".into(),
                    title: "New title".into(),
                    content: content.into(),
                    access_level: "public".into(),
                    parent_slug: None,
                    order: 0,
                },
            )
        };

        let error = save("<p>a</p>").await.unwrap_err();
        assert!(error.to_string().contains("could not be archived"));
        let body = storage.get_object("docs/guide.md").await.unwrap().unwrap();
        assert_eq!(body, b"| a |\n|---|");
        assert_eq!(
            doc_repo.saved.lock().unwrap().as_ref().unwrap().title,
            "Guide"
        );

        // The same body needs no history.
        save("| a |\n|---|").await.unwrap();
    }

    #[tokio::test]
    async fn save_flags_needs_reindex_and_warns_when_search_index_fails() {
        let doc_repo = CapturingDocumentRepo::default();
        let asset_repo = StubAssetRepo::default();
        let search = StubSearchService { fail_index: true };
        let storage = MockStorage::new();

        let msg = finalize_document_save(
            &doc_repo,
            &asset_repo,
            Some(&search),
            None,
            None,
            &storage,
            make_doc(),
            "<p>body</p>",
            &[],
            None,
        )
        .await
        .unwrap();

        let saved = doc_repo.saved.lock().unwrap().clone().unwrap();
        assert!(
            saved.needs_reindex,
            "a failed search index must leave needs_reindex set"
        );
        assert!(
            msg.contains("search indexing failed"),
            "message must surface the failure, got: {msg}"
        );
        assert!(
            msg.contains("reindex"),
            "message must be actionable, got: {msg}"
        );
    }

    #[tokio::test]
    async fn save_warns_when_asset_reconcile_fails() {
        let doc_repo = CapturingDocumentRepo::default();
        let asset_repo = StubAssetRepo {
            fail_set_references: true,
        };
        let search = StubSearchService::default();
        let storage = MockStorage::new();

        let msg = finalize_document_save(
            &doc_repo,
            &asset_repo,
            Some(&search),
            None,
            None,
            &storage,
            make_doc(),
            "<p>body</p>",
            &[],
            None,
        )
        .await
        .unwrap();

        assert!(
            msg.contains("asset reference update failed"),
            "message must surface the asset failure, got: {msg}"
        );
    }

    #[tokio::test]
    async fn save_reports_success_when_all_sinks_ok() {
        let doc_repo = CapturingDocumentRepo::default();
        let asset_repo = StubAssetRepo::default();
        let search = StubSearchService::default();
        let storage = MockStorage::new();

        let msg = finalize_document_save(
            &doc_repo,
            &asset_repo,
            Some(&search),
            None,
            None,
            &storage,
            make_doc(),
            "<p>body</p>",
            &[],
            None,
        )
        .await
        .unwrap();

        let saved = doc_repo.saved.lock().unwrap().clone().unwrap();
        assert!(!saved.needs_reindex);
        assert!(msg.contains("saved successfully"), "got: {msg}");
    }

    #[test]
    fn build_editor_document_defaults_a_new_page() {
        let doc = build_editor_document(
            "guides/intro",
            "Intro".to_string(),
            "internal".to_string(),
            Some("guides".to_string()),
            3,
            vec!["docs/other".to_string()],
            None,
        );

        assert_eq!(doc.slug, "guides/intro");
        // Slashes are flattened in the storage key.
        assert_eq!(doc.s3_key, "docs/guides_intro.md");
        assert_eq!(doc.title, "Intro");
        assert_eq!(doc.access_level, "internal");
        assert_eq!(doc.parent_slug.as_deref(), Some("guides"));
        assert_eq!(doc.order, 3);
        assert_eq!(doc.links_out, vec!["docs/other".to_string()]);
        // A hand-authored page: web-editor owned, no external source, published.
        assert_eq!(doc.service_owner, "web-editor");
        assert_eq!(doc.source_id, None);
        assert!(!doc.is_draft);
        assert!(!doc.is_archived);
    }

    #[tokio::test]
    async fn save_of_a_hidden_page_removes_it_from_search_and_rag() {
        let doc_repo = CapturingDocumentRepo::default();
        let asset_repo = StubAssetRepo::default();
        let search = crate::test_utils::RecordingSearch::default();
        let rag = crate::test_utils::RecordingRag::default();
        let storage = MockStorage::new();
        let mut hidden = make_doc();
        hidden.is_hidden = true;

        finalize_document_save(
            &doc_repo,
            &asset_repo,
            Some(&search),
            Some(&rag),
            None,
            &storage,
            hidden,
            "<p>body</p>",
            &[],
            None,
        )
        .await
        .unwrap();

        assert!(search.indexed().is_empty());
        assert_eq!(search.deleted(), vec!["guide"]);
        assert_eq!(rag.deleted(), vec!["guide"]);
        let saved = doc_repo.saved.lock().unwrap().clone().unwrap();
        assert!(!saved.needs_reindex);
    }

    #[tokio::test]
    async fn save_of_a_visible_page_reindexes_it_in_search_and_rag() {
        let doc_repo = CapturingDocumentRepo::default();
        let asset_repo = StubAssetRepo::default();
        let search = crate::test_utils::RecordingSearch::default();
        let rag = crate::test_utils::RecordingRag::default();
        let storage = MockStorage::new();

        finalize_document_save(
            &doc_repo,
            &asset_repo,
            Some(&search),
            Some(&rag),
            None,
            &storage,
            make_doc(),
            "<p>body</p>",
            &[],
            None,
        )
        .await
        .unwrap();

        assert_eq!(search.indexed(), vec!["guide"]);
        // A changed access level must reach the RAG chunks too.
        assert_eq!(rag.indexed(), vec!["guide"]);
        assert!(
            !doc_repo
                .saved
                .lock()
                .unwrap()
                .clone()
                .unwrap()
                .needs_reindex
        );
    }

    #[tokio::test]
    async fn save_flags_needs_reindex_when_rag_indexing_fails() {
        let doc_repo = CapturingDocumentRepo::default();
        let asset_repo = StubAssetRepo::default();
        let search = crate::test_utils::RecordingSearch::default();
        let rag = crate::test_utils::RecordingRag::default();
        rag.fail_index
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let storage = MockStorage::new();

        let msg = finalize_document_save(
            &doc_repo,
            &asset_repo,
            Some(&search),
            Some(&rag),
            None,
            &storage,
            make_doc(),
            "<p>body</p>",
            &[],
            None,
        )
        .await
        .unwrap();

        assert!(
            doc_repo
                .saved
                .lock()
                .unwrap()
                .clone()
                .unwrap()
                .needs_reindex
        );
        assert!(msg.contains("rag indexing failed"), "got: {msg}");
    }

    #[tokio::test]
    async fn save_of_a_skip_rag_page_keeps_it_out_of_rag() {
        let mut existing = make_doc();
        existing.skip_rag = true;
        let doc = build_editor_document(
            "guide",
            "Guide".to_string(),
            "public".to_string(),
            None,
            0,
            vec![],
            Some(existing),
        );
        assert!(
            doc.skip_rag,
            "skip_rag is not a form field and must be kept"
        );

        let doc_repo = CapturingDocumentRepo::default();
        let search = crate::test_utils::RecordingSearch::default();
        let rag = crate::test_utils::RecordingRag::default();
        finalize_document_save(
            &doc_repo,
            &StubAssetRepo::default(),
            Some(&search),
            Some(&rag),
            None,
            &MockStorage::new(),
            doc,
            "<p>body</p>",
            &[],
            None,
        )
        .await
        .unwrap();

        assert!(rag.indexed().is_empty());
        assert_eq!(rag.deleted(), vec!["guide"]);
        assert_eq!(search.indexed(), vec!["guide"]);
    }

    #[tokio::test]
    async fn a_failed_rag_index_after_an_access_change_drops_the_old_chunks() {
        let rag = crate::test_utils::RecordingRag::default();
        rag.fail_index
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut narrowed = make_doc();
        narrowed.access_level = "internal".to_string();

        // Was public: the old chunks would stay retrievable by everyone.
        finalize_document_save(
            &CapturingDocumentRepo::default(),
            &StubAssetRepo::default(),
            None,
            Some(&rag),
            None,
            &MockStorage::new(),
            narrowed.clone(),
            "<p>body</p>",
            &[],
            Some(("public", false)),
        )
        .await
        .unwrap();
        assert_eq!(rag.deleted(), vec!["guide"]);

        // Same access as before: the old chunks stay until a retry.
        let rag = crate::test_utils::RecordingRag::default();
        rag.fail_index
            .store(true, std::sync::atomic::Ordering::SeqCst);
        finalize_document_save(
            &CapturingDocumentRepo::default(),
            &StubAssetRepo::default(),
            None,
            Some(&rag),
            None,
            &MockStorage::new(),
            narrowed,
            "<p>body</p>",
            &[],
            Some(("internal", false)),
        )
        .await
        .unwrap();
        assert!(rag.deleted().is_empty());
    }

    #[test]
    fn build_editor_document_applies_form_metadata_but_preserves_untouched_fields() {
        // An existing hand-authored page with fields the form does not manage.
        let mut existing = make_doc();
        existing.is_draft = true;
        existing.is_hidden = true;
        existing.tags = vec!["kept".to_string()];
        existing.backlinks = vec!["docs/ref".to_string()];
        existing.access_level = "public".to_string();
        existing.order = 0;
        existing.parent_slug = None;

        let doc = build_editor_document(
            "guide",
            "Guide v2".to_string(),
            "internal".to_string(), // changed via the form
            Some("handbook".to_string()),
            9,
            vec![],
            Some(existing),
        );

        // Form-owned metadata is taken from the input.
        assert_eq!(doc.title, "Guide v2");
        assert_eq!(doc.access_level, "internal");
        assert_eq!(doc.parent_slug.as_deref(), Some("handbook"));
        assert_eq!(doc.order, 9);
        // Fields the form does not manage are preserved from the existing page.
        assert!(doc.is_draft);
        assert!(doc.is_hidden);
        assert_eq!(doc.tags, vec!["kept".to_string()]);
        assert_eq!(doc.backlinks, vec!["docs/ref".to_string()]);
        assert_eq!(doc.service_owner, "web-editor");
    }
}
