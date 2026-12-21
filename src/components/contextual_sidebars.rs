#[allow(unused_imports)]
use crate::api::schemas::SchemaListItem;
#[allow(unused_imports)]
use crate::app::{get_navigation, NavItem};
use crate::pages::chat::ChatContext;
use leptos::prelude::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
struct SchemaTreeNode {
    name: String,
    full_name: String,
    is_schema: bool,
    children: Vec<SchemaTreeNode>,
}

fn build_schema_tree(schemas: Vec<SchemaListItem>) -> Vec<SchemaTreeNode> {
    #[derive(Default)]
    struct BuilderNode {
        is_schema: bool,
        children: BTreeMap<String, BuilderNode>,
    }

    fn insert(node: &mut BuilderNode, parts: &[&str]) {
        if parts.is_empty() {
            node.is_schema = true;
            return;
        }
        let child = node.children.entry(parts[0].to_string()).or_default();
        insert(child, &parts[1..]);
    }

    fn finalize(name: String, full_name: String, node: BuilderNode) -> SchemaTreeNode {
        let mut children = node
            .children
            .into_iter()
            .map(|(child_name, child)| {
                let child_full_name = if full_name.is_empty() {
                    child_name.clone()
                } else {
                    format!("{full_name}/{child_name}")
                };
                finalize(child_name, child_full_name, child)
            })
            .collect::<Vec<_>>();

        children.sort_by(|a, b| a.name.cmp(&b.name));

        SchemaTreeNode {
            name,
            full_name,
            is_schema: node.is_schema,
            children,
        }
    }

    let mut root = BuilderNode::default();
    for schema in schemas {
        let parts = schema
            .name
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>();
        insert(&mut root, &parts);
    }

    root.children
        .into_iter()
        .map(|(name, node)| finalize(name.clone(), name, node))
        .collect()
}

#[component]
fn SchemaTreeItem(
    node: SchemaTreeNode,
    pathname: Memo<String>,
    #[prop(optional)] level: u32,
) -> impl IntoView {
    let has_children = !node.children.is_empty();
    let full_name = node.full_name.clone();
    let title = node.name.clone();
    let children = node.children.clone();
    let is_schema = node.is_schema;

    // `pathname` comes from RegistrySidebar: items render when the schema list
    // resolves, and a router context lookup at that point fails once an
    // aborted response has torn the router down. `try_get` only tolerates such
    // an already-disposed handle; it does not guard concurrent first reads,
    // which Layout prevents by computing `pathname` before any Suspense renders.
    let is_active = {
        let full_name = full_name.clone();
        move || pathname.try_get().unwrap_or_default() == format!("/schemas/{full_name}")
    };
    let is_in_active_branch = {
        let full_name = full_name.clone();
        move || {
            let current = pathname.try_get().unwrap_or_default();
            current == format!("/schemas/{full_name}")
                || current.starts_with(&format!("/schemas/{full_name}/"))
        }
    };

    if has_children {
        let href = format!("/schemas/{}", full_name);
        view! {
            <li>
                <details open=is_in_active_branch>
                    <summary class="transition-colors font-medium text-sm">
                        <span class="truncate">{title.clone()}</span>
                    </summary>
                    <ul class="before:w-[1px] before:bg-base-300 ml-2 border-l border-base-200/50 mt-1">
                        {if is_schema {
                            view! {
                                <li>
                                    <a
                                        href=href
                                        aria-current=move || if is_active() { Some("page") } else { None }
                                        class="lekton-sidebar-link transition-colors text-sm py-1.5"
                                    >
                                        {"Overview"}
                                    </a>
                                </li>
                            }.into_any()
                        } else {
                            ().into_any()
                        }}
                        {children.into_iter().map(|child| {
                            view! { <SchemaTreeItem node=child pathname level=level + 1 /> }
                        }).collect::<Vec<_>>()}
                    </ul>
                </details>
            </li>
        }.into_any()
    } else {
        let href = format!("/schemas/{}", full_name);
        view! {
            <li>
                <a
                    href=href
                    aria-current=move || if is_active() { Some("page") } else { None }
                    class="lekton-sidebar-link transition-colors text-sm py-1.5"
                >
                    {title}
                </a>
            </li>
        }
        .into_any()
    }
}

/// Sidebar for Documentation section.
/// This is just a wrapper around NavigationTree (existing).
#[component]
pub fn DocsSidebar() -> impl IntoView {
    use super::navigation::NavigationTree;
    view! {
        <ul class="flex flex-col gap-1 mt-6">
            <li class="menu-title text-xs font-semibold tracking-wider text-base-content/70 uppercase mb-1">"Navigation"</li>
            <NavigationTree />
        </ul>
    }
}

/// Sidebar for Schema Registry.
/// Shows a searchable list of all registered schemas.
#[component]
pub fn RegistrySidebar() -> impl IntoView {
    let schemas_resource = crate::schema::component::use_schemas();
    let pathname = leptos_router::hooks::use_location().pathname;

    view! {
        <Suspense fallback=|| view! { <span role="status">"Loading schemas…"</span> }>
        <ul class="flex flex-col gap-1 mt-6">
            <li class="menu-title text-xs font-semibold tracking-wider text-base-content/70 uppercase mb-1">"Schemas"</li>
            {move || {
                schemas_resource.try_get().flatten().map(|result| match result {
                    Ok(schemas) => {
                        if schemas.is_empty() {
                            view! { <li class="px-3 py-2 text-xs italic opacity-50">"No schemas found"</li> }.into_any()
                        } else {
                            let tree = build_schema_tree(schemas);
                            view! {
                                {tree.into_iter().map(|node| {
                                    view! { <SchemaTreeItem node=node pathname level=0 /> }
                                }).collect::<Vec<_>>()}
                            }.into_any()
                        }
                    }
                    Err(e) if crate::auth::refresh_client::is_auth_error(&e) => {
                        let login_href = crate::components::use_login_href();
                        view! { <li><a href=move || login_href.get() class="text-sm">"Log in to restore navigation"</a></li> }.into_any()
                    }
                    Err(_) => view! { <li class="text-error italic text-xs px-3 py-2">"Error loading schemas"</li> }.into_any(),
                })
                .unwrap_or_else(|| view! { <li><span class="loading loading-spinner loading-sm"></span></li> }.into_any())
            }}
        </ul>
        </Suspense>
    }
}

/// First `/admin/*` route a reader may open from the portal navigation, in
/// sidebar order. Returns `None` for readers without any `/admin/*` section
/// (including pure Content Managers whose editor lives at `/edit`) and while
/// delegated navigation hints are still loading.
pub(super) fn admin_landing_href(
    is_admin: bool,
    hints: Option<&crate::server::auth_fns::NavigationHints>,
    features: Option<crate::app::FeatureFlags>,
) -> Option<&'static str> {
    if is_admin {
        return Some("/admin/tokens");
    }
    let hints = hints?;
    let features = features.unwrap_or_default();
    if features.documentation_feedback && hints.can_manage_feedback {
        Some("/admin/documentation-feedback")
    } else if features.sources && hints.can_manage_sources {
        Some("/admin/sources")
    } else if hints.can_manage_access {
        Some("/admin/access-levels")
    } else if (features.search || features.rag || features.schema_registry) && hints.can_reindex {
        Some("/admin/rag")
    } else if hints.can_read_audit {
        Some("/admin/audit")
    } else {
        None
    }
}

/// Sidebar for Admin Panel.
/// Shows navigation links filtered to the sections the current reader can open.
#[component]
pub fn AdminSidebar() -> impl IntoView {
    let pathname = leptos_router::hooks::use_location().pathname;
    let current_user = use_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();
    let navigation = use_context::<crate::app::DelegatedNavigation>();
    let doc_feedback_enabled = crate::app::use_feature(|f| f.documentation_feedback);
    let indexes_enabled = crate::app::use_feature(|f| f.search || f.rag || f.schema_registry);
    let upload_enabled = crate::app::use_feature(|f| f.document_upload);
    let editor_enabled = crate::app::use_feature(|f| f.editor);
    let sources_enabled = crate::app::use_feature(|f| f.sources);

    let is_admin = move || {
        current_user
            .and_then(|sig| sig.get())
            .is_some_and(|user| user.is_admin)
    };
    let has_hint = move |pred: fn(&crate::server::auth_fns::NavigationHints) -> bool| {
        navigation
            .and_then(|nav| nav.0.get())
            .is_some_and(|hints| pred(&hints))
    };

    view! {
        <ul class="flex flex-col gap-1 mt-6">
            <li class="menu-title text-xs font-semibold tracking-wider text-base-content/70 uppercase mb-1">"Administration"</li>
            <Show when=is_admin>
            <li>
                <a href="/admin/tokens" aria-current=move || if pathname.get() == "/admin/tokens" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 7a2 2 0 012 2m4 0a6 6 0 01-7.743 5.743L11 17H9v2H7v2H4a1 1 0 01-1-1v-2.586a1 1 0 01.293-.707l5.964-5.964A6 6 0 1121 9z"></path></svg>
                    "Service Tokens"
                </a>
            </li>
            <li>
                <a href="/admin/pats" aria-current=move || if pathname.get() == "/admin/pats" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="8" r="4"/><path d="M20 21a8 8 0 1 0-16 0"/></svg>
                    "Personal Tokens"
                </a>
            </li>
            </Show>
            <Show when=move || doc_feedback_enabled.get() && (is_admin() || has_hint(|h| h.can_manage_feedback))>
            <li>
                <a href="/admin/documentation-feedback" aria-current=move || if pathname.get() == "/admin/documentation-feedback" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"></path><path d="M8 10h8"></path><path d="M8 14h6"></path></svg>
                    "Documentation Feedback"
                </a>
            </li>
            </Show>
            <Show when=move || editor_enabled.get() && (is_admin() || has_hint(|h| h.can_edit_pages))>
            <li>
                <a href="/edit" aria-current=move || if pathname.get() == "/edit" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9"/><path d="M16.5 3.5a2.121 2.121 0 0 1 3 3L7 19l-4 1 1-4Z"/></svg>
                    "Create Page"
                </a>
            </li>
            </Show>
            <Show when=move || upload_enabled.get() && (is_admin() || has_hint(|h| h.can_upload_documents))>
            <li>
                <a href="/admin/upload" aria-current=move || if pathname.get() == "/admin/upload" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/></svg>
                    "Upload Document"
                </a>
            </li>
            </Show>
            <Show when=move || sources_enabled.get() && (is_admin() || has_hint(|h| h.can_manage_sources))>
            <li>
                <a href="/admin/sources" aria-current=move || if pathname.get() == "/admin/sources" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7v10a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-6l-2-2H5a2 2 0 0 0-2 2z"/></svg>
                    "Sources"
                </a>
            </li>
            </Show>
            <Show when=move || is_admin() || has_hint(|h| h.can_manage_access)>
            <li>
                <a href="/admin/access-levels" aria-current=move || if pathname.get() == "/admin/access-levels" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="11" width="18" height="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/></svg>
                    "Access Levels"
                </a>
            </li>
            <li>
                <a href="/admin/users" aria-current=move || if pathname.get() == "/admin/users" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>
                    "Users"
                </a>
            </li>
            </Show>
            <Show when=is_admin>
            <li>
                <a href="/admin/ai-usage" aria-current=move || if pathname.get() == "/admin/ai-usage" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3v18h18"/><path d="M7 16v-5"/><path d="M12 16V8"/><path d="M17 16v-9"/></svg>
                    "AI Usage"
                </a>
            </li>
            <li>
                <a href="/admin/navigation" aria-current=move || if pathname.get() == "/admin/navigation" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6h16M4 10h16M4 14h16M4 18h16"></path></svg>
                    "Nav Ordering"
                </a>
            </li>
            <li>
                <a href="/admin/css" aria-current=move || if pathname.get() == "/admin/css" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2L2 7l10 5 10-5-10-5Z"/><path d="M2 17l10 5 10-5"/><path d="M2 12l10 5 10-5"/></svg>
                    "Custom CSS"
                </a>
            </li>
            </Show>
            <Show when=move || indexes_enabled.get() && (is_admin() || has_hint(|h| h.can_reindex))>
            <li>
                <a href="/admin/rag" aria-current=move || if pathname.get() == "/admin/rag" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m3 9 9-7 9 7v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><polyline points="9 22 9 12 15 12 15 22"/></svg>
                    "Indexes"
                </a>
            </li>
            </Show>
            <Show when=move || is_admin() || has_hint(|h| h.can_read_audit)>
            <li>
                <a href="/admin/audit" aria-current=move || if pathname.get() == "/admin/audit" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 12h6"/><path d="M9 16h6"/><path d="M9 8h6"/><rect x="4" y="3" width="16" height="18" rx="2"/></svg>
                    "Audit Log"
                </a>
            </li>
            </Show>
            <Show when=is_admin>
            <li>
                <a href="/admin/maintenance" aria-current=move || if pathname.get() == "/admin/maintenance" { Some("page") } else { None } class="gap-3 group transition-colors">
                    <svg class="w-4 h-4 opacity-70" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="12" cy="5" rx="9" ry="3"/><path d="M3 5v14c0 1.66 4 3 9 3s9-1.34 9-3V5"/><path d="M3 12c0 1.66 4 3 9 3s9-1.34 9-3"/></svg>
                    "Data Maintenance"
                </a>
            </li>
            </Show>
        </ul>
    }
}

/// Sidebar for AI Chat history.
#[component]
pub fn ChatSidebar() -> impl IntoView {
    let context = use_context::<ChatContext>();

    view! {
        <ul class="flex flex-col gap-1 mt-6">
            <li class="menu-title text-xs font-semibold tracking-wider text-base-content/70 uppercase mb-1">"AI Chat"</li>
            {move || match context {
                Some(ctx) => {
                    let sessions = ctx.sessions;
                    let session_id = ctx.session_id;
                    let messages = ctx.messages;
                    let error_msg = ctx.error_msg;

                    let start_new_session = move |_| {
                        session_id.set(None);
                        messages.set(Vec::new());
                        error_msg.set(None);
                    };

                    let delete_session = move |sid: String| {
                        let _ = &sid; // suppress unused_variables warning in non-hydrate builds
                        #[cfg(feature = "hydrate")]
                        {
                            use crate::pages::chat::fetch_delete_session;
                            use leptos::task::spawn_local;
                            let current_sid = session_id.get_untracked();
                            spawn_local(async move {
                                match fetch_delete_session(&sid).await {
                                    Ok(()) => {
                                        sessions.update(|sessions| {
                                            sessions.retain(|s| s.id != sid);
                                        });
                                        if current_sid.as_deref() == Some(&sid) {
                                            session_id.set(None);
                                            messages.set(Vec::new());
                                        }
                                    }
                                    Err(err) => {
                                        error_msg.set(Some(format!(
                                            "Failed to delete chat session: {err}"
                                        )));
                                    }
                                }
                            });
                        }
                    };

                    view! {
                        <li class="mb-3">
                            <button class="btn btn-primary btn-sm w-full gap-2" on:click=start_new_session>
                                <svg class="w-4 h-4" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14"/><path d="M5 12h14"/></svg>
                                "New Chat"
                            </button>
                        </li>
                        <For
                            each=move || sessions.get()
                            key=|s| s.id.clone()
                            children=move |session| {
                                let sid_click = session.id.clone();
                                let sid_delete = session.id.clone();
                                let is_active = {
                                    let sid = session.id.clone();
                                    Memo::new(move |_| session_id.get().as_deref() == Some(sid.as_str()))
                                };
                                view! {
                                    <li class="relative group/session list-none">
                                        // Colours come from the --lekton-sidebar-* tokens.
                                        <button
                                            data-lekton-chat-session
                                            aria-current=move || is_active.get().then_some("true")
                                            class=move || format!(
                                                "w-full flex items-start gap-2 px-2 py-1.5 rounded-lg text-xs transition-colors text-left pr-8 {}",
                                                if is_active.get() { "font-medium" } else { "" }
                                            )
                                            on:click={
                                                let sid = sid_click.clone();
                                                move |_| {
                                                    #[allow(unused_variables)]
                                                    let sid_clone = sid.clone();
                                                    session_id.set(Some(sid.clone()));
                                                    messages.set(Vec::new());
                                                    error_msg.set(None);
                                                    #[cfg(feature = "hydrate")]
                                                    {
                                                        use crate::pages::chat::fetch_session_messages;
                                                        use leptos::task::spawn_local;
                                                        spawn_local(async move {
                                                            if let Ok(msgs) = fetch_session_messages(&sid_clone).await {
                                                                messages.set(msgs);
                                                            }
                                                        });
                                                    }
                                                }
                                            }
                                        >
                                            <svg class="mt-0.5 w-3.5 h-3.5 flex-shrink-0 opacity-50" aria-hidden="true" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/></svg>
                                            // Two lines and the time of the last message, so
                                            // questions that start alike can be told apart.
                                            <span class="min-w-0 flex-1">
                                                <span class="block line-clamp-2 break-words">{session.title.clone()}</span>
                                                {session_time(&session.updated_at).map(|time| view! {
                                                    <span class="block text-[0.75rem] opacity-80">{time}</span>
                                                })}
                                            </span>
                                        </button>
                                        <button
                                            class="absolute right-1 top-1.5 p-1 rounded opacity-0 group-hover/session:opacity-100 focus-visible:opacity-100 hover:text-error hover:bg-error/10 transition-all"
                                            aria-label=format!("Delete chat session: {}", session.title)
                                            on:click={
                                                let sid = sid_delete.clone();
                                                move |_| delete_session(sid.clone())
                                            }
                                        >
                                            <svg class="w-3 h-3" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>
                                        </button>
                                    </li>
                                }
                            }
                        />
                    }.into_any()
                }
                None => view! { <li class="px-3 py-2 text-xs italic opacity-50">"No chat session active"</li> }.into_any(),
            }}
        </ul>
    }
}

/// When a chat session last changed, in the reader's locale and time zone.
fn session_time(updated_at: &str) -> Option<String> {
    #[cfg(feature = "hydrate")]
    {
        if updated_at.is_empty() {
            return None;
        }
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(updated_at));
        if date.get_time().is_nan() {
            return None;
        }
        let options = js_sys::Object::new();
        for (key, value) in [
            ("day", "numeric"),
            ("month", "short"),
            ("hour", "2-digit"),
            ("minute", "2-digit"),
        ] {
            let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
        }
        date.to_locale_string("default", &options).as_string()
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = updated_at;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::admin_landing_href;
    use crate::app::FeatureFlags;
    use crate::server::auth_fns::NavigationHints;

    fn all_features() -> FeatureFlags {
        FeatureFlags {
            mcp: true,
            rag: true,
            editor: true,
            schema_registry: true,
            search: true,
            prompt_library: true,
            documentation_feedback: true,
            attachment_indexing: true,
            document_upload: true,
            sources: true,
            learn: true,
            doc_versioning: true,
        }
    }

    #[test]
    fn super_admin_always_lands_on_tokens_without_waiting_for_hints() {
        assert_eq!(admin_landing_href(true, None, None), Some("/admin/tokens"));
    }

    #[test]
    fn regular_reader_and_loading_hints_hide_admin_entry() {
        assert_eq!(admin_landing_href(false, None, Some(all_features())), None);
        assert_eq!(
            admin_landing_href(
                false,
                Some(&NavigationHints::default()),
                Some(all_features())
            ),
            None
        );
    }

    #[test]
    fn pure_content_manager_stays_out_of_admin_navigation() {
        let hints = NavigationHints {
            can_edit_pages: true,
            can_upload_documents: true,
            can_archive_documents: true,
            ..Default::default()
        };
        assert_eq!(
            admin_landing_href(false, Some(&hints), Some(all_features())),
            None
        );
    }

    #[test]
    fn delegated_landing_matches_sidebar_order_and_respects_feature_flags() {
        let all_delegated = NavigationHints {
            can_manage_feedback: true,
            can_manage_sources: true,
            can_manage_access: true,
            can_reindex: true,
            can_read_audit: true,
            can_edit_pages: true,
            can_upload_documents: true,
            can_archive_documents: true,
        };
        let mut features = all_features();
        assert_eq!(
            admin_landing_href(false, Some(&all_delegated), Some(features)),
            Some("/admin/documentation-feedback")
        );

        features.documentation_feedback = false;
        assert_eq!(
            admin_landing_href(false, Some(&all_delegated), Some(features)),
            Some("/admin/sources")
        );

        features.sources = false;
        assert_eq!(
            admin_landing_href(false, Some(&all_delegated), Some(features)),
            Some("/admin/access-levels")
        );

        let reindex_and_audit = NavigationHints {
            can_reindex: true,
            can_read_audit: true,
            ..Default::default()
        };
        assert_eq!(
            admin_landing_href(false, Some(&reindex_and_audit), Some(features)),
            Some("/admin/rag")
        );

        features.search = false;
        features.rag = false;
        features.schema_registry = false;
        assert_eq!(
            admin_landing_href(false, Some(&reindex_and_audit), Some(features)),
            Some("/admin/audit")
        );

        let reindex_only = NavigationHints {
            can_reindex: true,
            ..Default::default()
        };
        assert_eq!(
            admin_landing_href(false, Some(&reindex_only), Some(features)),
            None
        );
    }

    #[test]
    fn feature_gated_delegates_stay_hidden_until_flags_resolve() {
        let feedback_only = NavigationHints {
            can_manage_feedback: true,
            ..Default::default()
        };
        assert_eq!(admin_landing_href(false, Some(&feedback_only), None), None);

        let sources_only = NavigationHints {
            can_manage_sources: true,
            ..Default::default()
        };
        assert_eq!(admin_landing_href(false, Some(&sources_only), None), None);

        let reindex_only = NavigationHints {
            can_reindex: true,
            ..Default::default()
        };
        assert_eq!(admin_landing_href(false, Some(&reindex_only), None), None);
    }
}
