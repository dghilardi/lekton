use leptos::prelude::*;
use leptos_router::hooks::use_params;
use leptos_router::params::Params;

use crate::app::CreateTokenResult;

mod access_levels;
mod ai_usage;
mod audit;
mod custom_css;
mod document_upload;
mod documentation_feedback;
mod maintenance;
mod navigation_order;
mod pats;
mod reindex;
pub(super) mod roles;
mod service_tokens;
mod source_tokens;
mod sources;
mod users;

use access_levels::AccessLevelManager;
use ai_usage::AiUsageReport;
use custom_css::CustomCssEditor;
use document_upload::DocumentUploadManager;
use documentation_feedback::DocumentationFeedbackAdminPanel;
use maintenance::DataMaintenancePanel;
use navigation_order::NavigationOrderEditor;
use pats::AdminPatManager;
use reindex::{RagReindexSection, SchemaEndpointReindexSection, SearchReindexSection};
use service_tokens::ServiceTokenManager;
use sources::SourcesAdminPanel;
use users::UserManager;

#[derive(Params, PartialEq, Clone, Debug)]
pub struct AdminParams {
    pub section: String,
}

/// The `d` attribute of the header icon for each admin section, so the icon
/// reflects the section instead of a generic gear everywhere.
fn section_icon_path(section: &str) -> &'static str {
    match section {
        // key
        "tokens" => "M15 7a2 2 0 012 2m4 0a6 6 0 01-7.743 5.743L11 17H9v2H7v2H4a1 1 0 01-1-1v-2.586a1 1 0 01.293-.707l5.964-5.964A6 6 0 1121 9z",
        // id badge
        "pats" => "M16 7a4 4 0 11-8 0 4 4 0 018 0zM12 14a7 7 0 00-7 7h14a7 7 0 00-7-7z",
        // chat bubble
        "documentation-feedback" => "M8 12h.01M12 12h.01M16 12h.01M21 12c0 4.418-4.03 8-9 8a9.863 9.863 0 01-4.255-.949L3 20l1.395-3.72C3.512 15.042 3 13.574 3 12c0-4.418 4.03-8 9-8s9 3.582 9 8z",
        // list
        "navigation" => "M4 6h16M4 12h16M4 18h16",
        // color swatch
        "css" => "M7 21a4 4 0 01-4-4V5a2 2 0 012-2h4a2 2 0 012 2v12a4 4 0 01-4 4zm0 0h12a2 2 0 002-2v-4a2 2 0 00-2-2h-2.343M11 7.343l1.657-1.657a2 2 0 012.828 0l2.829 2.829a2 2 0 010 2.828l-8.486 8.485",
        // database
        "rag" => "M4 7v10c0 2.21 3.582 4 8 4s8-1.79 8-4V7M4 7c0 2.21 3.582 4 8 4s8-1.79 8-4M4 7c0-2.21 3.582-4 8-4s8 1.79 8 4",
        // shield-check
        "access-levels" => "M9 12l2 2 4-4m5.618-4.016A11.955 11.955 0 0112 2.944a11.955 11.955 0 01-8.618 3.04A12.02 12.02 0 003 9c0 5.591 3.824 10.29 9 11.622 5.176-1.332 9-6.03 9-11.622 0-1.042-.133-2.052-.382-3.016z",
        // database (stacked cylinder)
        "maintenance" => "M4 7c0 2.21 3.582 4 8 4s8-1.79 8-4M4 7c0-2.21 3.582-4 8-4s8 1.79 8 4M4 7v10c0 2.21 3.582 4 8 4s8-1.79 8-4V7M4 12c0 2.21 3.582 4 8 4s8-1.79 8-4",
        // chart bars
        "ai-usage" => "M9 19v-6a2 2 0 00-2-2H5a2 2 0 00-2 2v6a2 2 0 002 2h2a2 2 0 002-2zm0 0V9a2 2 0 012-2h2a2 2 0 012 2v10m-6 0a2 2 0 002 2h2a2 2 0 002-2m0 0V5a2 2 0 012-2h2a2 2 0 012 2v14a2 2 0 01-2 2h-2a2 2 0 01-2-2z",
        // history
        "audit" => "M3 12a9 9 0 1 1 2.64 6.36M3 5v7h7M12 7v5l3 2",
        // users
        "users" => "M17 20h5v-2a4 4 0 00-3-3.87M9 20H4v-2a4 4 0 013-3.87m9-4a4 4 0 11-8 0 4 4 0 018 0z",
        // upload
        "upload" => "M7 16a4 4 0 01-.88-7.903A5 5 0 1115.9 6L16 6a5 5 0 011 9.9M15 13l-3-3m0 0l-3 3m3-3v12",
        // folder-git (source repositories)
        "sources" => "M3 7v10a2 2 0 002 2h14a2 2 0 002-2V9a2 2 0 00-2-2h-6l-2-2H5a2 2 0 00-2 2z",
        // gear (default)
        _ => "M10.325 4.317c.426-1.756 2.924-1.756 3.35 0a1.724 1.724 0 002.573 1.066c1.543-.94 3.31.826 2.37 2.37a1.724 1.724 0 001.065 2.572c1.756.426 1.756 2.924 0 3.35a1.724 1.724 0 00-1.066 2.573c.94 1.543-.826 3.31-2.37 2.37a1.724 1.724 0 00-2.572 1.065c-.426 1.756-2.924 1.756-3.35 0a1.724 1.724 0 00-2.573-1.066c-1.543.94-3.31-.826-2.37-2.37a1.724 1.724 0 00-1.065-2.572c-1.756-.426-1.756-2.924 0-3.35a1.724 1.724 0 001.066-2.573c-.94-1.543.826-3.31 2.37-2.37.996.608 2.296.07 2.572-1.065z",
    }
}

/// Admin settings page with service token management and theming.
/// The heading and document title of an admin section.
/// The name of a section, the same as in `AdminSidebar`.
fn section_title(section: &str) -> &'static str {
    match section {
        "tokens" => "Service Tokens",
        "pats" => "Personal Tokens",
        "documentation-feedback" => "Documentation Feedback",
        "navigation" => "Nav Ordering",
        "css" => "Custom CSS",
        "rag" => "Indexes",
        "access-levels" => "Access Levels",
        "audit" => "Audit Log",
        "users" => "Users",
        "ai-usage" => "AI Usage",
        "upload" => "Upload Document",
        "sources" => "Sources",
        "maintenance" => "Data Maintenance",
        _ => "Administration",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SectionAccess {
    Disabled,
    Checking,
    Denied,
    Allowed,
}

fn section_access(
    admin: bool,
    hints: Option<crate::server::auth_fns::NavigationHints>,
    section: &str,
    section_enabled: Option<bool>,
) -> SectionAccess {
    if matches!(section, "documentation-feedback" | "sources") {
        match section_enabled {
            None => return SectionAccess::Checking,
            Some(false) => return SectionAccess::Disabled,
            Some(true) => {}
        }
    }
    if admin {
        return SectionAccess::Allowed;
    }
    let allowed = match section {
        "rag" => hints.map(|h| h.can_reindex),
        "audit" => hints.map(|h| h.can_read_audit),
        "users" | "access-levels" => hints.map(|h| h.can_manage_access),
        "sources" => hints.map(|h| h.can_manage_sources),
        "documentation-feedback" => hints.map(|h| h.can_manage_feedback),
        "upload" => hints.map(|h| h.can_upload_documents),
        _ => Some(false),
    };
    match allowed {
        None => SectionAccess::Checking,
        Some(false) => SectionAccess::Denied,
        Some(true) => SectionAccess::Allowed,
    }
}

#[component]
pub fn AdminSettingsPage() -> impl IntoView {
    let current_user = use_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();

    let navigation = expect_context::<crate::app::DelegatedNavigation>().0;
    let features = expect_context::<crate::app::Features>().0;
    let is_admin = move || {
        current_user
            .and_then(|sig| sig.get())
            .map(|u| u.is_admin)
            .unwrap_or(false)
    };

    let params = use_params::<AdminParams>();
    let route = Memo::new(move |_| {
        let section = params.with(|p| {
            p.as_ref()
                .map(|p| p.section.clone())
                .unwrap_or_else(|_| "tokens".to_string())
        });
        let access = section_access(
            is_admin(),
            navigation.get(),
            &section,
            features.get().map(|f| {
                if section == "sources" {
                    f.sources
                } else {
                    f.documentation_feedback
                }
            }),
        );
        (section, access)
    });

    move || {
        let (section, access) = route.get();
        match access {
            SectionAccess::Disabled => view! { <crate::pages::NotFound /> }.into_any(),
            SectionAccess::Checking => {
                view! { <p role="status">"Checking permissions…"</p> }.into_any()
            }
            SectionAccess::Denied => {
                let message = match section.as_str() {
                    "documentation-feedback" => Some("Administrators, Feedback Managers and Source Maintainers can manage documentation feedback."),
                    "sources" => Some("Ask an administrator for the Source Maintainer role on the sources you manage."),
                    _ => None,
                };
                view! {
                    <leptos_meta::Title text=crate::components::page_title(&["Administration"]) />
                    <crate::components::RequireRole
                        signed_in=Signal::derive(move || current_user.is_some_and(|user| user.get().is_some()))
                        action="Administration"
                        access_message=message
                    />
                }.into_any()
            }
            SectionAccess::Allowed => view! {
                <div class="animate-in fade-in slide-in-from-bottom-4 duration-500">
                    <AdminSettingsContent section=section admin=is_admin() />
                </div>
            }
            .into_any(),
        }
    }
}

/// Only mount a panel after checking access to its section.
#[component]
fn AdminSettingsContent(section: String, admin: bool) -> impl IntoView {
    // Created token (shown once in modal)
    let (created_token, set_created_token) = signal(Option::<CreateTokenResult>::None);

    let title = section_title(&section);
    let subtitle = match section.as_str() {
        "tokens" => "Long-lived, scoped tokens for CI/CD pipelines and external service integrations.",
        "pats" => "Personal tokens scoped to your own access, for scripts and local tooling.",
        "documentation-feedback" => "Review feedback reported through MCP. Only feedback and deliveries you can manage are shown.",
        "navigation" => "Choose the order of sections and categories in the documentation navigation.",
        "css" => "Inject custom CSS to tune the portal's theme and branding at runtime.",
        "access-levels" => "Manage content access levels and their inheritance hierarchy.",
        "audit" => "Review role, access, feedback, source, token and page changes, including CI publications. Select a request ID to see related events. Only Applied confirms success.",
        "users" => "Assign access levels and permissions to registered users.",
        "ai-usage" => "Who is spending on AI features, and how much.",
        "rag" => "Rebuild derived search and retrieval indexes from the canonical document store.",
        "upload" => "Upload a PDF and publish it as a page with a description and download link.",
        "sources" if !admin => "Edit names, descriptions and external contacts for your sources. Administrators manage repositories, automation and linked users.",
        "sources" => "Attach repository metadata and maintainers to the import sources your documents come from.",
        "maintenance" => "Reclaim storage that the current configuration no longer uses.",
        _ => "Manage your instance configuration, service tokens, and theming.",
    };

    view! {
        <div class="max-w-5xl mx-auto space-y-8 pb-20">
            <leptos_meta::Title text=crate::components::page_title(&[title, "Admin"]) />
            <header class="flex flex-col items-start gap-4 border-b border-base-200 pb-8 sm:flex-row sm:items-center">
                <div class="p-3 bg-primary/10 rounded-2xl text-primary">
                    <svg class="w-8 h-8" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d=section_icon_path(&section)></path>
                    </svg>
                </div>
                <div>
                    <h1 class="text-4xl font-extrabold tracking-tight">{title}</h1>
                    <p class="text-base-content/70 mt-1">{subtitle}</p>
                </div>
            </header>

            <div class="grid grid-cols-1 gap-8">
                {match section.as_str() {
                    "tokens" => view! { <ServiceTokenManager set_created_token=set_created_token /> }.into_any(),
                    "pats" => view! { <AdminPatManager /> }.into_any(),
                    "documentation-feedback" => view! { <DocumentationFeedbackAdminPanel /> }.into_any(),
                    "navigation" => view! { <NavigationOrderEditor /> }.into_any(),
                    "css" => view! { <CustomCssEditor /> }.into_any(),
                    "rag" => {
                        let search_enabled = crate::app::use_feature(|f| f.search);
                        let rag_enabled = crate::app::use_feature(|f| f.rag);
                        let schema_enabled = crate::app::use_feature(|f| f.schema_registry);
                        view! {
                            <div class="space-y-6">
                                <Show when=move || search_enabled.get()>
                                    <SearchReindexSection />
                                </Show>
                                <Show when=move || rag_enabled.get()>
                                    <RagReindexSection />
                                </Show>
                                <Show when=move || schema_enabled.get()>
                                    <SchemaEndpointReindexSection />
                                </Show>
                            </div>
                        }.into_any()
                    }
                    "access-levels" => view! { <AccessLevelManager /> }.into_any(),
                    "maintenance" => view! { <DataMaintenancePanel /> }.into_any(),
                    "audit" => view! { <audit::AuditHistory /> }.into_any(),
                    "users" => view! { <UserManager /> }.into_any(),
                    "ai-usage" => {
                        let rag_enabled = crate::app::use_feature(|f| f.rag);
                        view! {
                            <Show
                                when=move || rag_enabled.get()
                                fallback=|| view! { <div class="alert alert-warning">"AI features are disabled."</div> }
                            >
                                <AiUsageReport />
                            </Show>
                        }.into_any()
                    }
                    "sources" => view! { <SourcesAdminPanel admin=admin /> }.into_any(),
                    "upload" => {
                        let upload_enabled = crate::app::use_feature(|f| f.document_upload);
                        view! {
                            <Show
                                when=move || upload_enabled.get()
                                fallback=|| view! { <div class="alert alert-warning">"Document upload is disabled."</div> }
                            >
                                <DocumentUploadManager />
                            </Show>
                        }.into_any()
                    }
                    _ => view! {
                        <div class="flex flex-col items-center justify-center py-16 text-center">
                            <div class="p-4 bg-base-200 rounded-2xl text-base-content/40 mb-4">
                                <svg class="w-8 h-8" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                                    <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9.172 16.172a4 4 0 015.656 0M9 10h.01M15 10h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"></path>
                                </svg>
                            </div>
                            <h2 class="text-lg font-semibold">"Section not found"</h2>
                            <p class="text-base-content/70 mt-1 max-w-sm">"This admin section does not exist. Pick a section from the sidebar to continue."</p>
                            <a href="/admin/tokens" class="btn btn-primary btn-sm mt-4">"Go to Service Tokens"</a>
                        </div>
                    }.into_any(),
                }}
            </div>
        </div>

        // Created token modal
        <CreatedTokenModal token=created_token set_token=set_created_token />
    }
}

/// Modal shown once after creating a token, displaying the raw token value.
#[component]
fn CreatedTokenModal(
    token: ReadSignal<Option<CreateTokenResult>>,
    set_token: WriteSignal<Option<CreateTokenResult>>,
) -> impl IntoView {
    let (copied, set_copied) = signal(false);

    view! {
        <crate::components::ModalDialog
            open=Signal::derive(move || token.get().is_some())
            on_close=Callback::new(move |_| {
                set_token.set(None);
                set_copied.set(false);
            })
            labelled_by="token-created-title"
            class="rounded-3xl w-full max-w-xl p-10 overflow-hidden"
        >
                    <div class="absolute top-0 inset-x-0 h-2 bg-warning"></div>

                    <div class="mb-8 flex items-center gap-4">
                        <div class="w-12 h-12 bg-warning/10 rounded-2xl flex items-center justify-center text-warning">
                          <svg xmlns="http://www.w3.org/2000/svg" class="h-8 w-8" fill="none" viewBox="0 0 24 24" stroke="currentColor">
                              <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 9v2m0 4h.01m-6.938 4h13.856c1.54 0 2.502-1.667 1.732-2.5L13.732 4c-.77-.833-1.964-.833-2.732 0L4.082 16.5c-.77.833.192 2.5 1.732 2.5z" />
                          </svg>
                        </div>
                        <div>
                          <h3 id="token-created-title" class="font-black text-3xl tracking-tight">"Token Created"</h3>
                          <p class="text-base-content/70 font-medium">"This is your only chance to copy it."</p>
                        </div>
                    </div>

                    <div class="bg-warning/10 border border-warning/20 rounded-2xl p-6 mb-8 flex items-start gap-4">
                        <div class="text-warning mt-1">
                          <svg class="w-6 h-6" fill="none" stroke="currentColor" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"></path></svg>
                        </div>
                        <p class="text-base-content text-sm font-semibold leading-relaxed">
                          "For security reasons, we do not store the raw token. If you lose it, you will need to deactivate it and create a new one."
                        </p>
                    </div>

                    {move || token.get().map(|t| {
                        let raw = t.raw_token.clone();
                        #[cfg(feature = "hydrate")]
                        let raw_for_copy = t.raw_token.clone();
                        let name = t.name.clone();
                        let scopes_str = t.allowed_scopes.join(", ");
                        view! {
                            <div class="space-y-6">
                                <div class="form-control">
                                    <label class="label pt-0"><span class="label-text font-bold text-xs uppercase tracking-widest text-base-content/65">"Generated Token"</span></label>
                                    <div class="relative group">
                                        <input
                                            type="text"
                                            readonly
                                            class="input input-bordered w-full font-mono text-lg py-8 pr-16 bg-base-200/50 border-base-300 focus:outline-none focus:border-warning/50 selection:bg-warning/20"
                                            value=raw
                                        />
                                        <button
                                            class="btn btn-warning shadow-lg shadow-warning/20 absolute right-2 top-1/2 -translate-y-1/2 normal-case font-bold"
                                            on:click=move |_| {
                                                #[cfg(feature = "hydrate")]
                                                {
                                                    let raw = raw_for_copy.clone();
                                                    let _ = js_sys::eval(&format!(
                                                        "navigator.clipboard.writeText('{}')",
                                                        raw.replace('\'', "\\'")
                                                    ));
                                                    set_copied.set(true);
                                                }
                                            }
                                        >
                                            {move || if copied.get() {
                                              view! { <span class="flex items-center gap-1"><svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M5 13l4 4L19 7"></path></svg>"Copied"</span> }.into_any()
                                            } else {
                                              view! { <span class="flex items-center gap-1"><svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M8 5H6a2 2 0 00-2 2v12a2 2 0 002 2h10a2 2 0 002-2v-1M8 5a2 2 0 002 2h2a2 2 0 002-2M8 5a2 2 0 002 2h2a2 2 0 002-2M8 5a2 2 0 012-2h2a2 2 0 012 2m0 0h2a2 2 0 012 2v3m2 4H10m0 0l3-3m-3 3l3 3"></path></svg>"Copy"</span> }.into_any()
                                            }}
                                        </button>
                                    </div>
                                </div>

                                <div class="grid grid-cols-2 gap-8 py-6 border-y border-base-200">
                                    <div>
                                      <p class="text-[11px] font-black uppercase text-base-content/70 tracking-widest mb-1">"Internal Name"</p>
                                      <p class="font-bold text-base">{name}</p>
                                    </div>
                                    <div>
                                      <p class="text-[11px] font-black uppercase text-base-content/70 tracking-widest mb-1">"Scopes"</p>
                                      <p class="font-mono text-xs truncate" title=scopes_str.clone()>{scopes_str.clone()}</p>
                                    </div>
                                </div>
                            </div>
                        }
                    })}

                    <div class="flex justify-end pt-8">
                        <button
                            class="btn btn-ghost hover:bg-base-200 w-full sm:w-64 font-bold"
                            on:click=move |_| {
                                set_token.set(None);
                                set_copied.set(false);
                            }
                        >
                            "I have saved the token"
                        </button>
                    </div>
        </crate::components::ModalDialog>
    }
}

#[cfg(test)]
mod delegated_navigation {
    use super::{section_access, SectionAccess};
    use crate::server::auth_fns::NavigationHints;

    fn can_open_section(admin: bool, hints: NavigationHints, section: &str) -> bool {
        section_access(admin, Some(hints), section, Some(true)) == SectionAccess::Allowed
    }

    #[test]
    fn content_managers_open_only_the_upload_form() {
        let hints = NavigationHints {
            can_edit_pages: true,
            can_upload_documents: true,
            can_archive_documents: true,
            ..Default::default()
        };
        assert!(can_open_section(false, hints, "upload"));
        assert!(!can_open_section(false, hints, "tokens"));
        assert!(!can_open_section(
            false,
            NavigationHints::default(),
            "upload"
        ));
    }

    #[test]
    fn sources_require_the_registry_and_a_source_grant() {
        let hints = NavigationHints {
            can_manage_sources: true,
            ..Default::default()
        };
        assert!(can_open_section(false, hints, "sources"));
        assert!(!can_open_section(false, hints, "users"));
        assert_eq!(
            section_access(false, None, "sources", Some(true)),
            SectionAccess::Checking
        );
        assert_eq!(
            section_access(true, None, "sources", Some(false)),
            SectionAccess::Disabled
        );
    }

    #[test]
    fn feedback_requires_the_feature_and_waits_for_delegated_permissions() {
        let section = "documentation-feedback";
        let hints = NavigationHints {
            can_manage_feedback: true,
            ..Default::default()
        };
        assert_eq!(
            section_access(false, None, section, Some(true)),
            SectionAccess::Checking
        );
        assert_eq!(
            section_access(false, Some(hints), section, None),
            SectionAccess::Checking
        );
        assert_eq!(
            section_access(true, None, section, Some(true)),
            SectionAccess::Allowed
        );
        for admin in [false, true] {
            assert_eq!(
                section_access(admin, Some(hints), section, Some(false)),
                SectionAccess::Disabled
            );
        }
        assert!(!can_open_section(
            false,
            NavigationHints::default(),
            section
        ));
        assert!(can_open_section(false, hints, section));
        for other in [
            "users",
            "access-levels",
            "audit",
            "rag",
            "sources",
            "tokens",
            "pats",
            "navigation",
            "css",
            "upload",
            "maintenance",
            "ai-usage",
            "unknown",
        ] {
            assert_eq!(
                section_access(false, Some(hints), other, Some(true)),
                SectionAccess::Denied,
                "{other}"
            );
        }
    }

    #[test]
    fn delegated_access_is_limited_to_users_and_levels() {
        let hints = NavigationHints {
            can_manage_access: true,
            ..Default::default()
        };
        for section in ["users", "access-levels"] {
            assert!(can_open_section(false, hints, section));
            assert!(!can_open_section(
                false,
                NavigationHints::default(),
                section
            ));
        }
        for section in ["rag", "audit", "pats", "tokens", "maintenance", "unknown"] {
            assert!(!can_open_section(false, hints, section));
        }
    }

    #[test]
    fn auditors_can_only_open_audit_log() {
        assert!(can_open_section(
            false,
            NavigationHints {
                can_read_audit: true,
                ..Default::default()
            },
            "audit"
        ));
        assert!(!can_open_section(
            false,
            NavigationHints::default(),
            "audit"
        ));
        for section in ["rag", "users", "tokens", "unknown"] {
            assert!(!can_open_section(
                false,
                NavigationHints {
                    can_read_audit: true,
                    ..Default::default()
                },
                section
            ));
        }
    }

    #[test]
    fn operators_can_only_open_index_management() {
        assert!(can_open_section(
            false,
            NavigationHints {
                can_reindex: true,
                ..Default::default()
            },
            "rag"
        ));
        assert!(!can_open_section(false, NavigationHints::default(), "rag"));
        for section in ["audit", "tokens", "users", "maintenance", "css", "unknown"] {
            assert!(!can_open_section(
                false,
                NavigationHints {
                    can_reindex: true,
                    ..Default::default()
                },
                section
            ));
            assert!(can_open_section(true, NavigationHints::default(), section));
        }
    }
}
