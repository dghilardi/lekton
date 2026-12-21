use leptos::prelude::*;

use crate::app::IsDemoMode;

/// User menu in the navbar: shows login link for anonymous users, or a
/// dropdown with the user's email and a logout button when authenticated.
#[component]
pub fn UserMenu() -> impl IntoView {
    let current_user = use_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>()
        .expect("UserMenu must be inside App");
    let is_demo_mode = use_context::<IsDemoMode>()
        .expect("UserMenu must be inside App")
        .0;
    let navigation = expect_context::<crate::app::DelegatedNavigation>().0;
    let has_indexes = crate::app::use_feature(|f| f.search || f.rag || f.schema_registry);
    let sources_enabled = crate::app::use_feature(|f| f.sources);
    let feedback_enabled = crate::app::use_feature(|f| f.documentation_feedback);
    let login_href = crate::components::use_login_href();
    let prompt_library_enabled = crate::app::use_feature(|f| f.prompt_library);

    let logout_action = crate::components::browser_action(move |_: &()| async move {
        #[cfg(feature = "hydrate")]
        {
            use gloo_net::http::Request;
            use leptos::web_sys::window;

            let path = if is_demo_mode.get_untracked() {
                "/api/auth/logout"
            } else {
                "/auth/refresh/logout"
            };
            let _ = Request::post(path).send().await;

            if let Some(w) = window() {
                let _ = w.location().assign("/");
            }
        }
    });

    view! {
        {move || {
            match current_user.get() {
                Some(user) => {
                    let display = user.name.clone().unwrap_or_else(|| user.email.clone());
                    let is_admin = user.is_admin;
                    view! {
                        <div class="dropdown dropdown-end">
                            <div
                                tabindex="0"
                                role="button"
                                aria-label="Open user menu"
                                class="btn btn-ghost btn-sm gap-2 font-medium"
                            >
                                // Icon on small screens, name on sm+
                                <svg class="sm:hidden w-5 h-5" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="8" r="4"/><path d="M20 21a8 8 0 1 0-16 0"/></svg>
                                <span class="hidden sm:inline truncate max-w-[120px]">{display}</span>
                                {if is_admin {
                                    view! { <span class="hidden sm:inline badge badge-primary badge-xs">"Admin"</span> }.into_any()
                                } else {
                                    view! { <span /> }.into_any()
                                }}
                            </div>
                            <ul tabindex="0" class="dropdown-content menu bg-base-100 rounded-box z-[1] w-52 p-2 shadow border border-base-200 mt-2"
                                on:click=|_| {
                                    // Client-side navigation keeps the header mounted. Release
                                    // focus so the dropdown doesn't cover the page's actions.
                                    use leptos::wasm_bindgen::JsCast;
                                    if let Some(link) = document().active_element()
                                        .and_then(|el| el.dyn_into::<leptos::web_sys::HtmlAnchorElement>().ok())
                                    {
                                        let _ = link.blur();
                                    }
                                }
                            >
                                <li class="menu-title text-xs opacity-60 px-2 pb-1 truncate">{user.email.clone()}</li>
                                <div class="divider my-1"></div>
                                {move || if prompt_library_enabled.get() { view! {
                                <li>
                                    <a href="/prompts">
                                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 12h6M9 16h6M9 8h6M5 6h.01M5 10h.01M5 14h.01M5 18h.01" />
                                        </svg>
                                        "Prompt Library"
                                    </a>
                                </li>
                                }.into_any() } else { view! { <span></span> }.into_any() }}
                                <Show when=move || !is_admin && navigation.get().is_some_and(|h| h.can_manage_access)>
                                    <li><a href="/admin/users">"User Management"</a></li>
                                    <li><a href="/admin/access-levels">"Access Levels"</a></li>
                                </Show>
                                <Show when=move || is_admin || navigation.get().is_some_and(|h| h.can_read_audit)>
                                    <li><a href="/admin/audit">"Audit Log"</a></li>
                                </Show>
                                <Show when=move || !is_admin && navigation.get().is_some_and(|h| h.can_reindex) && has_indexes.get()>
                                    <li><a href="/admin/rag">"Index Management"</a></li>
                                </Show>
                                <Show when=move || !is_admin && sources_enabled.get() && navigation.get().is_some_and(|h| h.can_manage_sources)>
                                    <li><a href="/admin/sources">"Documentation Sources"</a></li>
                                </Show>
                                <Show when=move || !is_admin && navigation.get().is_some_and(|h| h.can_edit_pages)>
                                    <li><a href="/edit">"Create Page"</a></li>
                                </Show>
                                <Show when=move || !is_admin && feedback_enabled.get() && navigation.get().is_some_and(|h| h.can_manage_feedback)>
                                    <li><a href="/admin/documentation-feedback">"Documentation Feedback"</a></li>
                                </Show>
                                <li>
                                    <a href="/profile">
                                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M15 7a4 4 0 11-8 0 4 4 0 018 0zM21 21a9 9 0 10-18 0" />
                                        </svg>
                                        "Profile & Tokens"
                                    </a>
                                </li>
                                <li>
                                    <button
                                        class="text-error"
                                        on:click=move |_| { logout_action.dispatch(()); }
                                    >
                                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M17 16l4-4m0 0l-4-4m4 4H7m6 4v1a3 3 0 01-3 3H6a3 3 0 01-3-3V7a3 3 0 013-3h4a3 3 0 013 3v1" />
                                        </svg>
                                        "Log Out"
                                    </button>
                                </li>
                            </ul>
                        </div>
                    }.into_any()
                }
                None => {
                    // In demo mode, link to the in-app login form.
                    // In OAuth mode, link directly to the auth redirect endpoint.
                    let is_demo = is_demo_mode.get();
                    // Back to this page afterwards; OAuth goes straight to the provider.
                    let href = if is_demo {
                        login_href.get()
                    } else {
                        login_href.get().replacen("/login", "/auth/login", 1)
                    };
                    let rel = if is_demo { "" } else { "external" };
                    view! {
                        <a
                            href=href
                            rel=rel
                            aria-label="Log in"
                            class="btn btn-ghost btn-sm font-medium whitespace-nowrap"
                        >
                            <svg class="sm:hidden w-5 h-5" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="8" r="4"/><path d="M20 21a8 8 0 1 0-16 0"/></svg>
                            <span class="hidden sm:inline">"Log In"</span>
                        </a>
                    }.into_any()
                }
            }
        }}
    }
}
