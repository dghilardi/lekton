use leptos::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::ConfirmDialog;

/// Asset info DTO shared between client and server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetInfo {
    pub key: String,
    pub url: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub uploaded_at: String,
    /// RAG extraction state: `pending` | `in_progress` | `done` | `failed` | `skipped`.
    pub extraction_status: String,
    /// Slugs of the pages recorded as linking the asset.
    pub used_by: Vec<String>,
}

/// Map an [`ExtractionStatus`](crate::db::models::ExtractionStatus) to its label.
#[cfg(feature = "ssr")]
fn extraction_status_label(status: crate::db::models::ExtractionStatus) -> &'static str {
    use crate::db::models::ExtractionStatus::*;
    match status {
        Pending => "pending",
        InProgress => "in_progress",
        Done => "done",
        Failed => "failed",
        Skipped => "skipped",
    }
}

/// Server function: list all assets. Admin only.
#[server(ListAllAssets, "/api")]
pub async fn list_all_assets() -> Result<Vec<AssetInfo>, ServerFnError> {
    let state = expect_context::<crate::app::AppState>();
    crate::server::require_admin_user(&state).await?;
    let assets = state
        .asset_repo
        .list_all()
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(assets
        .into_iter()
        .map(|a| AssetInfo {
            url: format!("/api/v1/assets/{}", a.key),
            key: a.key,
            content_type: a.content_type,
            size_bytes: a.size_bytes,
            uploaded_at: a.uploaded_at.to_rfc3339(),
            extraction_status: extraction_status_label(a.extraction_status).to_string(),
            // One entry per page, whatever the releases that link the asset.
            used_by: a
                .referenced_by
                .into_iter()
                .map(|reference| reference.slug)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
        })
        .collect())
}

/// Server function: delete an asset by key. Admin only.
#[server(DeleteAssetByKey, "/api")]
pub async fn delete_asset_by_key(key: String) -> Result<(), ServerFnError> {
    let state = expect_context::<crate::app::AppState>();
    crate::server::require_admin_user(&state).await?;

    let asset = state
        .asset_repo
        .find_by_key(&key)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .ok_or_else(|| ServerFnError::new(format!("Asset '{}' not found", key)))?;

    state
        .storage_client
        .delete_object(&asset.s3_key)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    state
        .asset_repo
        .delete(&key)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    // Remove any RAG chunks indexed from this attachment.
    if let Some(rag) = &state.rag_service {
        if let Err(e) = rag.delete_attachment(&key).await {
            tracing::warn!(key, "Failed to delete attachment chunks from RAG: {e}");
        }
    }
    if let Some(search) = &state.attachment_search_service {
        if let Err(e) = search.delete_attachment(&key).await {
            tracing::warn!(key, "Failed to delete attachment chunks from search: {e}");
        }
    }

    Ok(())
}

/// Badge label and DaisyUI class for an extraction status string.
fn extraction_badge(status: &str) -> Option<(&'static str, &'static str)> {
    match status {
        "in_progress" => Some(("Indexing…", "badge-info")),
        "done" => Some(("Indexed", "badge-success")),
        "failed" => Some(("Failed", "badge-error")),
        "pending" => Some(("Queued", "badge-ghost")),
        // "skipped" (unsupported type) and anything else: no badge.
        _ => None,
    }
}

/// Format file size in human-readable form.
fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Whether an asset matches the filter, by its path or a page that uses it.
fn matches_filter(asset: &AssetInfo, filter: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    std::iter::once(&asset.key)
        .chain(&asset.used_by)
        .any(|text| text.to_lowercase().contains(&filter))
}

/// What deleting an asset breaks, for the confirmation.
fn delete_warning(used_by: &[String]) -> String {
    const LISTED: usize = 5;
    let usage = match used_by {
        [] => "No page is recorded as using it.".to_string(),
        [page] => format!("The page {page} uses it and will show a broken link or image."),
        pages => {
            let more = pages.len().saturating_sub(LISTED);
            format!(
                "{} pages use it and will show a broken link or image: {}{}.",
                pages.len(),
                pages[..pages.len().min(LISTED)].join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            )
        }
    };
    format!("{usage} The file is deleted from the whole portal and cannot be recovered.")
}

/// Asset management panel for the editor page.
#[component]
pub fn AssetPanel() -> impl IntoView {
    let (refresh_counter, set_refresh_counter) = signal(0u32);
    let (filter, set_filter) = signal(String::new());
    let (delete_error, set_delete_error) = signal(None::<String>);

    let assets_resource =
        crate::components::reader_resource(move || refresh_counter.get(), |_| list_all_assets());

    let refresh = move || set_refresh_counter.update(|c| *c += 1);
    // Suppress warning on SSR where refresh is only used in hydrate cfg blocks
    let _ = &refresh;

    let delete_action = crate::components::browser_action(move |key: &String| {
        let key = key.clone();
        async move {
            let deleted =
                crate::auth::refresh_client::with_auth_retry(|| delete_asset_by_key(key.clone()))
                    .await;
            set_delete_error.set(
                deleted
                    .err()
                    .map(|e| format!("Could not delete \u{201c}{key}\u{201d}: {e}")),
            );
            set_refresh_counter.update(|c| *c += 1);
        }
    });

    view! {
        <div class="collapse collapse-arrow bg-base-200 rounded-lg">
            <input type="checkbox" aria-label="Show assets" />
            <div class="collapse-title font-semibold">
                "Assets"
            </div>
            <div class="collapse-content space-y-3">
                <p class="text-sm text-base-content/75">
                    "Every file uploaded to the portal, not only the ones on this page."
                </p>
                <div class="flex flex-wrap gap-2">
                    <input
                        type="search"
                        class="input input-sm input-bordered w-full sm:w-80"
                        placeholder="Filter by path or page"
                        aria-label="Filter assets"
                        prop:value=filter
                        on:input=move |ev| set_filter.set(event_target_value(&ev))
                    />
                    <button
                        class="btn btn-sm btn-outline"
                        on:click=move |_| {
                            #[cfg(feature = "hydrate")]
                            {
                                let refresh = refresh;
                                leptos::task::spawn_local(async move {
                                    let result = wasm_bindgen_futures::JsFuture::from(
                                        super::component::upload_asset_js()
                                    ).await;
                                    if result.is_ok() {
                                        refresh();
                                    }
                                });
                            }
                        }
                    >
                        "Upload Asset"
                    </button>
                </div>
                {move || delete_error.get().map(|error| view! {
                    <p class="text-sm text-error" role="alert">{error}</p>
                })}

                // Asset list
                <Suspense fallback=move || view! { <span class="loading loading-spinner loading-sm"></span> }>
                    {move || {
                        assets_resource.get().map(|result| match result {
                            Ok(assets) if assets.is_empty() => {
                                view! {
                                    <p class="text-sm text-base-content/70">"No assets uploaded yet."</p>
                                }.into_any()
                            }
                            Ok(assets) => {
                                // Rows are hidden, not rebuilt: that takes too long while typing.
                                let all = assets.clone();
                                let shown = Memo::new(move |_| {
                                    filter.with(|filter| {
                                        all.iter().map(|asset| matches_filter(asset, filter)).collect::<Vec<_>>()
                                    })
                                });
                                view! {
                                    <div class="overflow-x-auto">
                                        <table class="table table-sm">
                                            <thead>
                                                <tr>
                                                    <th>"Path"</th>
                                                    <th>"Used on"</th>
                                                    <th>"Type"</th>
                                                    <th>"Size"</th>
                                                    <th>"Indexing"</th>
                                                    <th>"Actions"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                {assets.into_iter().enumerate().map(|(row, asset)| view! {
                                                    <AssetRow
                                                        asset=asset
                                                        hidden=Signal::derive(move || !shown.with(|shown| shown[row]))
                                                        delete_action=delete_action
                                                    />
                                                }).collect::<Vec<_>>()}
                                            </tbody>
                                        </table>
                                    </div>
                                    <p class="text-sm text-base-content/70" role="status">
                                        {move || shown.with(|shown| !shown.contains(&true)).then_some("No assets match the filter.")}
                                    </p>
                                }.into_any()
                            }
                            Err(e) => {
                                view! {
                                    <p class="text-sm text-error">{format!("Error loading assets: {e}")}</p>
                                }.into_any()
                            }
                        })
                    }}
                </Suspense>
            </div>
        </div>
    }
}

/// One asset, with its own confirmation before deleting it.
#[component]
fn AssetRow(
    asset: AssetInfo,
    hidden: Signal<bool>,
    delete_action: Action<String, ()>,
) -> impl IntoView {
    let confirm_open = RwSignal::new(false);
    let AssetInfo {
        key,
        url,
        content_type,
        size_bytes,
        extraction_status,
        used_by,
        ..
    } = asset;
    let warning = delete_warning(&used_by);
    let title = format!("Delete \u{201c}{key}\u{201d}?");
    // The dialog is named by this id, and a space would end it.
    let dialog_id = format!("delete-asset-{}", key.replace(char::is_whitespace, "-"));
    let insert = content_type.starts_with("image/").then(|| {
        let (url, name) = (url.clone(), key.clone());
        view! {
            <button
                class="btn btn-xs btn-ghost"
                title="Insert into editor"
                on:click=move |_| {
                    #[cfg(feature = "hydrate")]
                    super::component::insert_image_js(
                        super::form::CONTENT_ID,
                        &url,
                        name.rsplit('/').next().unwrap_or(&name),
                    );
                    #[cfg(not(feature = "hydrate"))]
                    let _ = (&url, &name);
                }
            >
                "Insert"
            </button>
        }
    });

    view! {
        <tr hidden=hidden>
            <td class="min-w-48 break-all">{key.clone()}</td>
            <td class="min-w-40">
                {if used_by.is_empty() {
                    view! { <span class="text-xs text-base-content/70">"No page found"</span> }.into_any()
                } else {
                    view! {
                        <ul class="max-h-24 overflow-y-auto text-xs">
                            {used_by.into_iter().map(|slug| view! {
                                <li><a href=format!("/docs/{slug}") target="_blank" class="link break-all">{slug.clone()}</a></li>
                            }).collect::<Vec<_>>()}
                        </ul>
                    }.into_any()
                }}
            </td>
            <td class="text-xs text-base-content/70">{content_type}</td>
            <td class="text-xs">{format_size(size_bytes)}</td>
            <td>
                {extraction_badge(&extraction_status).map(|(label, class)| view! {
                    <span class=format!("badge badge-sm {class}")>{label}</span>
                })}
            </td>
            <td>
                <div class="flex gap-1">
                    {insert}
                    <a href=url target="_blank" class="btn btn-xs btn-ghost" title="Download">
                        "Download"
                    </a>
                    <button
                        class="btn btn-xs btn-ghost text-error"
                        title="Delete asset"
                        on:click=move |_| confirm_open.set(true)
                    >
                        "Delete"
                    </button>
                </div>
                <ConfirmDialog
                    open=confirm_open
                    id=dialog_id
                    title=title
                    message=warning
                    confirm_label="Delete"
                    on_cancel=Callback::new(move |_| confirm_open.set(false))
                    on_confirm=Callback::new(move |_| {
                        confirm_open.set(false);
                        delete_action.dispatch(key.clone());
                    })
                />
            </td>
        </tr>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(count: usize) -> Vec<String> {
        (1..=count).map(|n| format!("guides/page-{n}")).collect()
    }

    #[test]
    fn the_confirmation_names_the_pages_that_break() {
        assert!(delete_warning(&[]).starts_with("No page is recorded as using it."));
        assert!(delete_warning(&pages(1)).starts_with("The page guides/page-1 uses it"));
        assert!(delete_warning(&pages(2)).contains(": guides/page-1, guides/page-2."));
        let many = delete_warning(&pages(7));
        assert!(many.starts_with("7 pages use it"));
        assert!(many.contains("guides/page-5 and 2 more."), "{many}");
    }

    #[test]
    fn the_filter_matches_the_path_or_a_page() {
        let asset = AssetInfo {
            key: "editor/123_Diagram.png".into(),
            url: String::new(),
            content_type: "image/png".into(),
            size_bytes: 1,
            uploaded_at: String::new(),
            extraction_status: "skipped".into(),
            used_by: pages(1),
        };
        for filter in ["", " ", "diagram", "GUIDES/page"] {
            assert!(matches_filter(&asset, filter), "{filter:?}");
        }
        assert!(!matches_filter(&asset, "other"));
    }
}
