use leptos::prelude::*;

#[allow(unused_imports)]
use crate::app::{
    admin_list_pats, admin_toggle_pat, complete_documentation_delivery, create_admin_access_level,
    create_service_token, deactivate_service_token, delete_admin_access_level, get_custom_css,
    get_navigation, get_navigation_order, get_rag_reindex_status,
    get_schema_endpoint_reindex_status, get_search_reindex_status, list_admin_access_levels,
    list_admin_users, list_documentation_feedback, list_documentation_feedback_choices,
    list_service_tokens, mark_documentation_feedback_duplicate, resolve_documentation_feedback,
    save_custom_css, save_navigation_order, set_admin_user_access_levels, trigger_rag_reindex,
    trigger_schema_endpoint_reindex, trigger_search_reindex, update_admin_access_level,
    AccessLevelInfo, CreateTokenResult, DocumentationDeliveryItem, DocumentationFeedbackAdminItem,
    DocumentationFeedbackAdminListResult, DocumentationFeedbackChoice, NavItem,
    NavigationOrderEntry, ServiceTokenInfo,
};
#[allow(unused_imports)]
use crate::auth::refresh_client::with_auth_retry;

#[component]
pub fn DocumentationFeedbackAdminPanel() -> impl IntoView {
    let (refresh_counter, set_refresh_counter) = signal(0u32);
    let (page, set_page) = signal(0u64);
    let (query, set_query) = signal(String::new());
    let (kind_filter, set_kind_filter) = signal(String::new());
    let (status_filter, set_status_filter) = signal("open".to_string());

    let list_resource = LocalResource::new(move || {
        let page = page.get();
        let query = query.get();
        let kind = kind_filter.get();
        let status = status_filter.get();
        let _ = refresh_counter.get();
        async move {
            with_auth_retry(|| {
                list_documentation_feedback(
                    page,
                    20,
                    (!query.trim().is_empty()).then_some(query.clone()),
                    (!kind.trim().is_empty()).then_some(kind.clone()),
                    (!status.trim().is_empty()).then_some(status.clone()),
                )
            })
            .await
        }
    });

    // Candidates for "Duplicate of", and titles for the ids shown in details.
    let choices_resource = LocalResource::new(move || {
        let _ = refresh_counter.get();
        async move { with_auth_retry(list_documentation_feedback_choices).await }
    });
    let choices = Signal::derive(move || {
        choices_resource
            .get()
            .and_then(Result::ok)
            .unwrap_or_default()
    });
    // Only one item is expanded at a time, so the page stays a short list.
    let expanded = RwSignal::new(None::<String>);

    let trigger_refresh = move || set_refresh_counter.update(|value| *value += 1);

    view! {
        <div class="card bg-base-100 shadow-xl border border-base-200 overflow-hidden">
            <div class="card-body p-0">
                <div class="p-8 pb-6">
                    <div class="grid grid-cols-1 gap-4 md:grid-cols-4 md:items-end">
                        <label class="form-control md:col-span-2">
                            <span class="label-text font-bold text-xs uppercase tracking-wider text-base-content/70 mb-2">"Search"</span>
                            <input
                                type="text"
                                class="input input-bordered h-12 w-full focus:input-primary"
                                placeholder="Search by title, summary or proposal"
                                prop:value=move || query.get()
                                on:input=move |ev| {
                                    set_page.set(0);
                                    set_query.set(event_target_value(&ev));
                                }
                            />
                        </label>

                        <label class="form-control">
                            <span class="label-text font-bold text-xs uppercase tracking-wider text-base-content/70 mb-2">"Kind"</span>
                            <select
                                class="select select-bordered h-12 w-full focus:select-primary"
                                prop:value=move || kind_filter.get()
                                on:change=move |ev| {
                                    set_page.set(0);
                                    set_kind_filter.set(event_target_value(&ev));
                                }
                            >
                                <option value="">"All kinds"</option>
                                <option value="missing_info">"Missing info"</option>
                                <option value="improvement">"Improvement"</option>
                            </select>
                        </label>

                        <label class="form-control">
                            <span class="label-text font-bold text-xs uppercase tracking-wider text-base-content/70 mb-2">"Status"</span>
                            <select
                                class="select select-bordered h-12 w-full focus:select-primary"
                                prop:value=move || status_filter.get()
                                on:change=move |ev| {
                                    set_page.set(0);
                                    set_status_filter.set(event_target_value(&ev));
                                }
                            >
                                <option value="open">"Open"</option>
                                <option value="in_progress">"In progress"</option>
                                <option value="in_review">"In review"</option>
                                <option value="resolved">"Resolved"</option>
                                <option value="">"All statuses"</option>
                            </select>
                        </label>
                    </div>
                </div>

                <div class="px-8 pb-8">
                    <Suspense fallback=move || view! {
                        <div role="status" class="flex flex-col items-center justify-center py-12 gap-4">
                            <span aria-hidden="true" class="loading loading-spinner loading-lg text-primary"></span>
                            <p class="text-sm font-medium animate-pulse">"Loading documentation feedback…"</p>
                        </div>
                    }>
                        {move || list_resource.get().map(|result| match result {
                            Ok(result) => view! {
                                <DocumentationFeedbackList
                                    result=result
                                    page=page
                                    set_page=set_page
                                    trigger_refresh=trigger_refresh
                                    expanded=expanded
                                    choices=choices
                                />
                            }.into_any(),
                            Err(e) => view! {
                                <div role="alert" class="alert alert-error shadow-sm border-none bg-error/10 text-error">
                                    <span>{format!("Failed to load documentation feedback: {e}")}</span>
                                </div>
                            }.into_any(),
                        })}
                    </Suspense>
                </div>
            </div>
        </div>
    }
}

/// Readable label for a feedback kind (`missing_info` → "Missing information").
pub fn feedback_kind_label(kind: &str) -> String {
    match kind {
        "missing_info" => "Missing information".to_string(),
        "improvement" => "Improvement".to_string(),
        other => other.replace('_', " "),
    }
}

/// Readable label for a feedback status (`in_progress` → "In progress").
pub fn feedback_status_label(status: &str) -> String {
    match status {
        "open" => "Open".to_string(),
        "in_progress" => "In progress".to_string(),
        "in_review" => "In review".to_string(),
        "resolved" => "Resolved".to_string(),
        other => other.replace('_', " "),
    }
}

/// Pull request URLs are stored as given; migrated claims may hold any text,
/// so only web URLs become links.
pub fn web_link(url: &str) -> Option<&str> {
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

/// In-app link for a `lekton://docs/<slug>` resource URI, if it is one.
pub fn docs_uri_href(uri: &str) -> Option<String> {
    let slug = uri.trim().strip_prefix("lekton://docs/")?;
    (!slug.is_empty()).then(|| format!("/docs/{slug}"))
}

#[allow(unused_variables)]
#[component]
fn DocumentationFeedbackList(
    result: DocumentationFeedbackAdminListResult,
    page: ReadSignal<u64>,
    set_page: WriteSignal<u64>,
    trigger_refresh: impl Fn() + Copy + Send + Sync + 'static,
    expanded: RwSignal<Option<String>>,
    choices: Signal<Vec<DocumentationFeedbackChoice>>,
) -> impl IntoView {
    if result.items.is_empty() {
        let has_prev = result.page > 0;
        return view! {
            <div role="status" class="flex flex-col items-center justify-center py-10 px-4 text-center border-2 border-dashed border-base-300 rounded-xl bg-base-200/20">
                <h2 class="font-bold text-lg text-base-content/70">"No matching feedback items"</h2>
                <p class="text-sm text-base-content/65 max-w-xl mt-1">
                    "Try a different search or select All statuses to see more feedback in your scope."
                </p>
                {has_prev.then(|| view! {
                    <button
                        type="button"
                        class="btn btn-sm btn-outline mt-4"
                        on:click=move |_| set_page.set(result.page - 1)
                    >
                        "Previous page"
                    </button>
                })}
            </div>
        }.into_any();
    }

    let total_pages = result.total.div_ceil(result.per_page).max(1);
    let has_prev = result.page > 0;
    let has_next = result.page + 1 < total_pages;

    view! {
        <div class="space-y-4">
            <div class="flex flex-wrap items-center justify-between gap-2 text-sm text-base-content/70">
                <span role="status">{format!("Matching items: {}", result.total)}</span>
                <span>{format!("Page {} of {}", result.page + 1, total_pages)}</span>
            </div>

            <ul class="divide-y divide-base-200 overflow-hidden rounded-xl border border-base-200">
                {result
                    .items
                    .into_iter()
                    .map(|item| view! {
                        <DocumentationFeedbackRow
                            item=item
                            expanded=expanded
                            choices=choices
                            trigger_refresh=trigger_refresh
                        />
                    })
                    .collect::<Vec<_>>()}
            </ul>

            <div class="flex items-center justify-end gap-3 pt-2">
                <button
                    class="btn btn-outline btn-sm"
                    disabled=!has_prev
                    on:click=move |_| {
                        expanded.set(None);
                        set_page.update(|value| {
                            if *value > 0 {
                                *value -= 1;
                            }
                        })
                    }
                >
                    "Previous"
                </button>
                <button
                    class="btn btn-outline btn-sm"
                    disabled=!has_next
                    on:click=move |_| {
                        expanded.set(None);
                        set_page.update(|value| *value += 1)
                    }
                >
                    "Next"
                </button>
            </div>
        </div>
    }.into_any()
}

/// One feedback item: a one-line summary that expands into the details and
/// the resolve / duplicate form.
#[component]
fn DocumentationFeedbackRow(
    item: DocumentationFeedbackAdminItem,
    expanded: RwSignal<Option<String>>,
    choices: Signal<Vec<DocumentationFeedbackChoice>>,
    trigger_refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let id = item.id.clone();
    let panel_id = format!("feedback-{}", item.id);
    let is_open = Memo::new({
        let id = id.clone();
        move |_| expanded.get().as_deref() == Some(id.as_str())
    });
    let status_badge_class = match item.status.as_str() {
        "open" => "badge badge-sm badge-outline badge-primary",
        "in_progress" | "in_review" => "badge badge-sm badge-outline badge-info",
        _ => "badge badge-sm badge-outline badge-ghost",
    };
    let kind_badge_class = if item.kind == "missing_info" {
        "badge badge-sm badge-soft badge-warning"
    } else {
        "badge badge-sm badge-soft badge-info"
    };
    let header = view! {
        <button
            class="flex w-full items-start gap-3 px-4 py-3 text-left transition-colors hover:bg-base-200/50"
            aria-expanded=move || if is_open.get() { "true" } else { "false" }
            aria-controls=panel_id.clone()
            on:click=move |_| {
                expanded.update(|current| {
                    *current = if current.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
                })
            }
        >
            <svg
                class=move || format!("mt-1 h-4 w-4 shrink-0 opacity-60 transition-transform {}", if is_open.get() { "rotate-90" } else { "" })
                viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
            ><path d="m9 18 6-6-6-6"/></svg>
            <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-2">
                    <span class=kind_badge_class>{feedback_kind_label(&item.kind)}</span>
                    <span class=status_badge_class>{feedback_status_label(&item.status)}</span>
                    <span class="font-semibold">{item.title.clone()}</span>
                </div>
                <p class="mt-0.5 text-sm text-base-content/65 line-clamp-1 break-all sm:break-normal">{item.summary.clone()}</p>
            </div>
            <div class="hidden shrink-0 text-right text-xs leading-relaxed text-base-content/70 sm:block">
                <div class="max-w-[14rem] truncate">{item.created_by.clone()}</div>
                <div class="whitespace-nowrap">{item.created_at.clone()}</div>
            </div>
        </button>
    };
    let panel_id = format!("feedback-{}", item.id);
    let item = StoredValue::new(item);

    view! {
        <li>
            {header}
            <Show when=move || is_open.get() fallback=|| ()>
                <div id=panel_id.clone() class="border-t border-base-200 bg-base-200/20 px-4 py-5 sm:px-11">
                    <DocumentationFeedbackDetail item=item.get_value() choices=choices trigger_refresh=trigger_refresh />
                </div>
            </Show>
        </li>
    }
}

#[component]
fn DocumentationFeedbackDetail(
    item: DocumentationFeedbackAdminItem,
    choices: Signal<Vec<DocumentationFeedbackChoice>>,
    trigger_refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let status_is_actionable = item.status != "resolved";
    let item_id = StoredValue::new(item.id.clone());
    let item_id_for_resolve = item.id.clone();
    let item_id_for_duplicate = item.id.clone();
    let (resolution_note, set_resolution_note) =
        signal(item.resolution_note.clone().unwrap_or_default());
    let (duplicate_of, set_duplicate_of) = signal(item.duplicate_of.clone().unwrap_or_default());
    let (error, set_error) = signal(Option::<String>::None);
    // The server scopes deliveries independently of the feedback item.
    let delivery_box = (item.claimed_by.is_some() || !item.deliveries.is_empty()).then(|| {
        let claimed_by = item.claimed_by.clone();
        let claimed_at = item.claimed_at.clone();
        let feedback_id = item.id.clone();
        let deliveries = item.deliveries.clone();
        view! {
            <div class="rounded-xl border border-info/30 bg-info/10 px-4 py-3 text-sm">
                <div class="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-base-content/70">
                    {claimed_by.map(|c| view! {
                        <span><span class="font-semibold text-base-content/80">"Claimed by "</span>{c}</span>
                    })}
                    {claimed_at.map(|c| view! { <span>{c}</span> })}
                </div>
                <ul aria-label="Deliveries" class="mt-2 space-y-2 text-xs empty:hidden">
                    {deliveries.into_iter().map(|delivery| view! {
                        <DeliveryRow
                            feedback_id=feedback_id.clone()
                            delivery=delivery
                            set_error=set_error
                            trigger_refresh=trigger_refresh
                        />
                    }).collect_view()}
                </ul>
            </div>
        }
    });

    let resolve_action = crate::components::browser_action(move |_: &()| {
        let id = item_id_for_resolve.clone();
        let note = resolution_note.get_untracked();
        async move {
            set_error.set(None);
            match with_auth_retry(|| {
                resolve_documentation_feedback(
                    id.clone(),
                    (!note.trim().is_empty()).then_some(note.clone()),
                )
            })
            .await
            {
                Ok(()) => trigger_refresh(),
                Err(err) => set_error.set(Some(err.to_string())),
            }
        }
    });

    let duplicate_action = crate::components::browser_action(move |_: &()| {
        let id = item_id_for_duplicate.clone();
        let duplicate_of_value = duplicate_of.get_untracked();
        let note = resolution_note.get_untracked();
        async move {
            set_error.set(None);
            match with_auth_retry(|| {
                mark_documentation_feedback_duplicate(
                    id.clone(),
                    duplicate_of_value.clone(),
                    (!note.trim().is_empty()).then_some(note.clone()),
                )
            })
            .await
            {
                Ok(()) => trigger_refresh(),
                Err(err) => set_error.set(Some(err.to_string())),
            }
        }
    });

    let sections: Vec<AnyView> = [
        resource_list_view("Related resources", item.related_resources.clone()),
        text_list_view("Search queries", item.search_queries.clone()),
        text_view("User goal", item.user_goal.clone()),
        text_view("Missing information", item.missing_information.clone()),
        text_view("Impact", item.impact.clone()),
        resource_view(
            "Suggested target resource",
            item.suggested_target_resource.clone(),
        ),
        resource_view("Target resource", item.target_resource_uri.clone()),
        text_view("Problem summary", item.problem_summary.clone()),
        text_view("Proposal", item.proposal.clone()),
        resource_list_view("Supporting resources", item.supporting_resources.clone()),
        text_view("Expected benefit", item.expected_benefit.clone()),
        feedback_refs_view(
            "Related feedback",
            item.related_feedback_ids.clone(),
            choices,
        ),
        feedback_refs_view(
            "Duplicate of",
            item.duplicate_of.clone().into_iter().collect(),
            choices,
        ),
        text_view("Resolution note", item.resolution_note.clone()),
    ]
    .into_iter()
    .flatten()
    .collect();

    view! {
        <div class="space-y-5">
            <div class="space-y-1">
                <p class="text-sm whitespace-pre-wrap break-words">{item.summary.clone()}</p>
                <p class="text-xs text-base-content/70">
                    <span class="sm:hidden">{format!("{} · {} · ", item.created_by, item.created_at)}</span>
                    <span class="font-mono break-all">{item.id.clone()}</span>
                </p>
            </div>

            <Show when=move || error.get().is_some()>
                <div role="alert" class="alert alert-error shadow-sm border-none bg-error/10 text-error text-sm">
                    <span>{move || error.get().unwrap_or_default()}</span>
                </div>
            </Show>

            {delivery_box}

            <div class="grid grid-cols-1 gap-5 text-sm lg:grid-cols-2">
                {sections}
            </div>

            <Show when=move || status_is_actionable>
                <div class="border-t border-base-200 pt-5">
                    <div class="grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,1fr)_20rem]">
                        <label class="form-control">
                            <span class="label-text font-bold text-xs uppercase tracking-wider text-base-content/70 mb-2">"Resolution note"</span>
                            <textarea
                                class="textarea textarea-bordered min-h-24 w-full focus:textarea-primary"
                                placeholder="Optional note describing how the item was resolved or why it was marked duplicate."
                                prop:value=move || resolution_note.get()
                                on:input=move |ev| set_resolution_note.set(event_target_value(&ev))
                            ></textarea>
                        </label>

                        <div class="flex h-full flex-col gap-3">
                            <label class="form-control flex-1">
                                <span class="label-text font-bold text-xs uppercase tracking-wider text-base-content/70 mb-2">"Duplicate of"</span>
                                <select
                                    class="select select-bordered w-full focus:select-primary"
                                    prop:value=move || duplicate_of.get()
                                    on:change=move |ev| set_duplicate_of.set(event_target_value(&ev))
                                >
                                    <option value="">"Choose the original item…"</option>
                                    {move || {
                                        let current = item_id.get_value();
                                        choices
                                            .get()
                                            .into_iter()
                                            .filter(|choice| choice.id != current)
                                            .map(|choice| {
                                                let label = format!(
                                                    "{} — {} · {}",
                                                    choice.title,
                                                    feedback_status_label(&choice.status),
                                                    choice.created_at
                                                );
                                                view! { <option value=choice.id>{label}</option> }
                                            })
                                            .collect::<Vec<_>>()
                                    }}
                                </select>
                            </label>

                            <div class="flex flex-col gap-3 sm:flex-row xl:justify-end">
                                <button
                                    class="btn btn-outline sm:flex-1 xl:flex-none"
                                    on:click=move |_| { resolve_action.dispatch(()); }
                                >
                                    "Resolve"
                                </button>

                                <button
                                    class="btn btn-primary sm:flex-1 xl:flex-none"
                                    disabled=move || duplicate_of.get().trim().is_empty()
                                    on:click=move |_| { duplicate_action.dispatch(()); }
                                >
                                    "Mark Duplicate"
                                </button>
                            </div>
                        </div>
                    </div>
                </div>
            </Show>
        </div>
    }
}

/// One delivery. A pending one can be completed by hand with a note, e.g.
/// when a squash merge dropped its trailer.
#[component]
fn DeliveryRow(
    feedback_id: String,
    delivery: DocumentationDeliveryItem,
    set_error: WriteSignal<Option<String>>,
    trigger_refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let link = delivery
        .pull_request_url
        .as_deref()
        .and_then(web_link)
        .map(str::to_string);
    let text = delivery.pull_request_url.clone().filter(|_| link.is_none());
    let completed = delivery.completed_by.clone().map(|by| {
        let when = delivery.completed_at.clone().unwrap_or_default();
        format!("completed by {by} · {when}")
    });
    let note_label = format!("Completion note for {}", delivery.id);
    let complete_label = format!(
        "Mark completed for {} ({})",
        delivery.source_id, delivery.id
    );
    let is_pending = delivery.status == "pending";
    let (note, set_note) = signal(String::new());
    let delivery_id = delivery.id.clone();
    let complete_action = crate::components::browser_action(move |_: &()| {
        let feedback_id = feedback_id.clone();
        let delivery_id = delivery_id.clone();
        let note = note.get_untracked();
        async move {
            set_error.set(None);
            match with_auth_retry(|| {
                complete_documentation_delivery(
                    feedback_id.clone(),
                    delivery_id.clone(),
                    note.clone(),
                )
            })
            .await
            {
                Ok(()) => trigger_refresh(),
                Err(err) => set_error.set(Some(err.to_string())),
            }
        }
    });

    view! {
        <li class="space-y-1">
            <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
                <span class="badge badge-xs badge-outline">{delivery.status}</span>
                <span class="font-mono">{delivery.source_id}</span>
                <span class="font-mono text-base-content/60">{delivery.id}</span>
                {link.map(|href| view! {
                    <a class="link link-primary" href=href target="_blank" rel="noopener">"pull request"</a>
                })}
                {text.map(|t| view! { <span class="break-all">{t}</span> })}
                {completed.map(|c| view! { <span class="text-base-content/70">{c}</span> })}
            </div>
            {delivery.completion_note.map(|n| view! {
                <p class="whitespace-pre-wrap break-words text-base-content/70">{n}</p>
            })}
            <Show when=move || is_pending>
                <div class="flex flex-col gap-2 sm:flex-row">
                    <input
                        class="input input-bordered input-xs flex-1"
                        placeholder="Explain how this delivery was completed"
                        aria-label=note_label.clone()
                        required
                        prop:value=move || note.get()
                        on:input=move |ev| set_note.set(event_target_value(&ev))
                    />
                    <button
                        class="btn btn-xs btn-outline"
                        aria-label=complete_label.clone()
                        disabled=move || note.get().trim().is_empty() || complete_action.pending().get()
                        on:click=move |_| { complete_action.dispatch(()); }
                    >
                        "Mark completed"
                    </button>
                </div>
            </Show>
        </li>
    }
}

fn section_title(title: &'static str) -> impl IntoView {
    view! { <div class="text-xs font-bold uppercase tracking-wider text-base-content/65">{title}</div> }
}

/// A resource reference: `lekton://docs/…` URIs become links into the portal.
fn resource_link(value: String) -> AnyView {
    match docs_uri_href(&value) {
        Some(href) => view! {
            <a class="link link-primary font-mono text-xs break-all" href=href>{value}</a>
        }
        .into_any(),
        None => view! { <span class="font-mono text-xs break-all">{value}</span> }.into_any(),
    }
}

fn resource_list_view(title: &'static str, values: Vec<String>) -> Option<AnyView> {
    if values.is_empty() {
        return None;
    }
    Some(view! {
        <div class="space-y-2">
            {section_title(title)}
            <ul class="space-y-1">
                {values.into_iter().map(|value| view! { <li>{resource_link(value)}</li> }).collect::<Vec<_>>()}
            </ul>
        </div>
    }.into_any())
}

fn resource_view(title: &'static str, value: Option<String>) -> Option<AnyView> {
    let value = value.filter(|value| !value.trim().is_empty())?;
    Some(
        view! {
            <div class="space-y-2">
                {section_title(title)}
                <div>{resource_link(value)}</div>
            </div>
        }
        .into_any(),
    )
}

fn text_list_view(title: &'static str, values: Vec<String>) -> Option<AnyView> {
    if values.is_empty() {
        return None;
    }
    Some(view! {
        <div class="space-y-2">
            {section_title(title)}
            <div class="space-y-2">
                {values.into_iter().map(|value| view! {
                    <div class="rounded-xl border border-base-300/70 bg-base-100 px-3 py-2 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words overflow-hidden">
                        {value}
                    </div>
                }).collect::<Vec<_>>()}
            </div>
        </div>
    }.into_any())
}

fn text_view(title: &'static str, value: Option<String>) -> Option<AnyView> {
    let value = value.filter(|value| !value.trim().is_empty())?;
    Some(view! {
        <div class="space-y-2">
            {section_title(title)}
            <div class="rounded-xl bg-base-100 px-4 py-3 whitespace-pre-wrap break-words">{value}</div>
        </div>
    }.into_any())
}

/// Other feedback items referenced by id, shown by title when known.
fn feedback_refs_view(
    title: &'static str,
    ids: Vec<String>,
    choices: Signal<Vec<DocumentationFeedbackChoice>>,
) -> Option<AnyView> {
    if ids.is_empty() {
        return None;
    }
    Some(view! {
        <div class="space-y-2">
            {section_title(title)}
            <ul class="space-y-1">
                {ids.into_iter().map(|id| {
                    let label = {
                        let id = id.clone();
                        move || {
                            choices
                                .get()
                                .into_iter()
                                .find(|choice| choice.id == id)
                                .map(|choice| format!("{} ({})", choice.title, feedback_status_label(&choice.status)))
                        }
                    };
                    view! {
                        <li>
                            {move || label().map(|l| view! { <span>{l}</span> })}
                            <span class="ml-1 font-mono text-xs text-base-content/70 break-all">{id.clone()}</span>
                        </li>
                    }
                }).collect::<Vec<_>>()}
            </ul>
        </div>
    }.into_any())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ssr")]
    #[test]
    fn manual_completion_is_labeled_and_only_offered_for_pending_deliveries() {
        Owner::new().with(|| {
            for status in ["pending", "completed", "cancelled"] {
                let delivery = DocumentationDeliveryItem {
                    id: "lkd_42".into(),
                    source_id: "docs".into(),
                    status: status.into(),
                    pull_request_url: None,
                    completed_by: None,
                    completed_at: None,
                    completion_note: None,
                };
                let (_, set_error) = signal(None::<String>);
                let html = view! {
                    <DeliveryRow feedback_id="item".to_string() delivery=delivery
                        set_error=set_error trigger_refresh=|| () />
                }
                .to_html();
                if status == "pending" {
                    assert!(html.contains("Completion note for lkd_42"));
                    assert!(html.contains("Mark completed for docs (lkd_42)"));
                    assert!(html.contains("disabled"));
                } else {
                    assert!(
                        !html.contains("<input") && !html.contains("<button"),
                        "{html}"
                    );
                }
            }
        });
    }

    #[test]
    fn docs_uris_link_into_the_portal() {
        assert_eq!(
            docs_uri_href("lekton://docs/docs/guides/getting-started").as_deref(),
            Some("/docs/docs/guides/getting-started")
        );
        assert_eq!(docs_uri_href("lekton://docs/").as_deref(), None);
        assert_eq!(docs_uri_href("https://example.test/page"), None);
    }

    #[test]
    fn kinds_and_statuses_have_readable_labels() {
        assert_eq!(feedback_kind_label("missing_info"), "Missing information");
        assert_eq!(feedback_kind_label("improvement"), "Improvement");
        assert_eq!(feedback_status_label("in_progress"), "In progress");
        assert_eq!(feedback_status_label("in_review"), "In review");
        assert_eq!(web_link("https://x/pr/1"), Some("https://x/pr/1"));
        assert_eq!(web_link("javascript:alert(1)"), None);
        assert_eq!(feedback_kind_label("new_kind"), "new kind");
    }
}
