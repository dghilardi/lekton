use leptos::prelude::*;

#[allow(unused_imports)]
use crate::app::{
    admin_list_pats, admin_toggle_pat, create_admin_access_level, create_service_token,
    deactivate_service_token, delete_admin_access_level, get_custom_css, get_navigation,
    get_navigation_order, get_rag_reindex_status, get_schema_endpoint_reindex_status,
    get_search_reindex_status, list_admin_access_levels, list_admin_users, list_budget_plans,
    list_documentation_feedback, list_service_tokens, mark_documentation_feedback_duplicate,
    resolve_documentation_feedback, save_custom_css, save_navigation_order,
    set_admin_user_access_levels, set_admin_user_budget_plan, trigger_rag_reindex,
    trigger_schema_endpoint_reindex, trigger_search_reindex, update_admin_access_level,
    AccessLevelInfo, AdminUserFilter, CreateTokenResult, DocumentationFeedbackAdminItem,
    DocumentationFeedbackAdminListResult, NavItem, NavigationOrderEntry, ServiceTokenInfo,
};
#[allow(unused_imports)]
use crate::auth::refresh_client::with_auth_retry;

// ── User Manager ──────────────────────────────────────────────────────────────

#[component]
pub fn UserManager() -> impl IntoView {
    let (refresh, set_refresh) = signal(0u32);

    let users_resource = LocalResource::new(move || {
        let _ = refresh.get();
        with_auth_retry(list_admin_users)
    });

    let levels_resource = LocalResource::new(move || with_auth_retry(list_admin_access_levels));
    // Empty when budgets are disabled, which is how the control knows to stay
    // hidden rather than offer a choice that would do nothing.
    let actor = expect_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();
    let is_admin = move || actor.with(|user| user.as_ref().is_some_and(|u| u.is_admin));
    let plans_resource = LocalResource::new(move || {
        let admin = is_admin();
        async move {
            if admin {
                with_auth_retry(list_budget_plans).await
            } else {
                Ok(vec![])
            }
        }
    });

    let editing = RwSignal::new(Option::<String>::None);
    let edit_assigned = RwSignal::new(Vec::<String>::new());
    let edit_can_write = RwSignal::new(false);
    let edit_can_read_draft = RwSignal::new(false);
    let edit_can_write_draft = RwSignal::new(false);
    let edit_budget_plan = RwSignal::new(String::new());
    let error_msg = RwSignal::new(Option::<String>::None);

    let query = RwSignal::new(String::new());
    let level_filter = RwSignal::new(String::new());
    let admins_only = RwSignal::new(false);
    let filter = Memo::new(move |_| AdminUserFilter {
        query: query.get(),
        level: Some(level_filter.get()).filter(|l| !l.is_empty()),
        admins_only: admins_only.get(),
    });

    let save_action = crate::components::browser_action(move |_: &()| async move {
        let Some(user_id) = editing.get_untracked() else {
            return;
        };
        let result = with_auth_retry(|| {
            set_admin_user_access_levels(
                user_id.clone(),
                edit_assigned.get_untracked(),
                edit_can_write.get_untracked(),
                edit_can_read_draft.get_untracked(),
                edit_can_write_draft.get_untracked(),
            )
        })
        .await;
        if let Err(e) = result {
            error_msg.set(Some(e.to_string()));
            return;
        }

        // A separate call on purpose: what a user may read and how much they
        // may spend are different decisions with different stores.
        let result = if actor.get_untracked().is_some_and(|user| user.is_admin) {
            let plan = edit_budget_plan.get_untracked();
            let plan = (!plan.is_empty()).then_some(plan);
            with_auth_retry(|| set_admin_user_budget_plan(user_id.clone(), plan.clone())).await
        } else {
            Ok(())
        };

        match result {
            Ok(_) => {
                editing.set(None);
                error_msg.set(None);
                set_refresh.update(|c| *c += 1);
            }
            Err(e) => error_msg.set(Some(e.to_string())),
        }
    });

    view! {
        <div class="card bg-base-100 shadow-xl border border-base-200 overflow-hidden">
            <div class="card-body p-0">
                {move || error_msg.get().map(|e| view! {
                    <div class="mx-8 mt-8 alert alert-error text-sm">
                        <span>{e}</span>
                        <button class="btn btn-ghost btn-xs" on:click=move |_| error_msg.set(None)>"✕"</button>
                    </div>
                })}

                <div class="px-8 pt-8 flex flex-wrap items-center gap-2" role="search">
                    <input
                        type="search"
                        class="input input-bordered input-sm w-full md:w-72"
                        placeholder="Search email or name"
                        aria-label="Search users"
                        prop:value=move || query.get()
                        on:input=move |ev| query.set(event_target_value(&ev))
                    />
                    <select
                        class="select select-bordered select-sm w-full sm:w-auto"
                        aria-label="Filter by access level"
                        prop:value=move || level_filter.get()
                        on:change=move |ev| level_filter.set(event_target_value(&ev))
                    >
                        <option value="">"Any access level"</option>
                        {move || {
                            let mut names: Vec<String> = levels_resource
                                .get()
                                .and_then(Result::ok)
                                .unwrap_or_default()
                                .into_iter()
                                .map(|l| l.name)
                                .collect();
                            names.sort();
                            names.into_iter().map(|n| view! { <option value=n.clone()>{n.clone()}</option> }).collect::<Vec<_>>()
                        }}
                    </select>
                    <Show when=is_admin>
                        <label class="label cursor-pointer gap-2 px-1">
                            <input
                                type="checkbox"
                                class="toggle toggle-sm toggle-primary"
                                prop:checked=move || admins_only.get()
                                on:change=move |ev| admins_only.set(event_target_checked(&ev))
                            />
                            <span class="label-text">"Admins only"</span>
                        </label>
                    </Show>
                    <Show when=move || !is_admin()>
                        <p class="text-sm text-base-content/75 w-full">"You can change levels you manage for other users. Locked levels require additional grants."</p>
                    </Show>
                </div>

                <div class="p-8 pt-4 space-y-3">
                    <Suspense fallback=move || view! {
                        <div class="flex justify-center py-8">
                            <span class="loading loading-spinner loading-md text-primary"></span>
                        </div>
                    }>
                        {move || {
                            let users = users_resource.get()?;
                            let levels = levels_resource.get()?.unwrap_or_default();
                            let plans = plans_resource.get()?.unwrap_or_default();
                            let users = match users {
                                Ok(users) => users,
                                Err(error) => return Some(view! {
                                    <crate::components::ReaderErrorNotice error=error context="Users could not be loaded" />
                                }.into_any()),
                            };
                            if users.is_empty() {
                                return Some(view! {
                                    <div class="flex flex-col items-center justify-center py-12 px-4 text-center border-2 border-dashed border-base-300 rounded-xl bg-base-200/20">
                                        <div class="w-16 h-16 bg-base-300/30 rounded-full flex items-center justify-center mb-4">
                                            <svg class="w-8 h-8 text-base-content/30" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                                                <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M17 20h5v-2a4 4 0 00-3-3.87M9 20H4v-2a4 4 0 013-3.87m9-4a4 4 0 11-8 0 4 4 0 018 0z"></path>
                                            </svg>
                                        </div>
                                        <h3 class="font-bold text-lg text-base-content/70">"No registered users yet"</h3>
                                        <p class="text-sm text-base-content/65 max-w-xs mt-1">"Users appear here after they sign in for the first time. You can then assign access levels and permissions."</p>
                                    </div>
                                }.into_any());
                            }
                            let total = users.len();
                            let users = StoredValue::new(users);
                            let visible = move || {
                                users.with_value(|users| {
                                    filter.with(|f| users.iter().filter(|u| f.matches(u)).cloned().collect::<Vec<_>>())
                                })
                            };
                            Some(view! {
                                <p class="text-sm text-base-content/70" aria-live="polite">
                                    {move || format!("{} of {} users", visible().len(), total)}
                                </p>
                                <div class="space-y-2">
                                    <For
                                        each=visible
                                        key=|u| u.id.clone()
                                        children=move |user| {
                                            let uid = user.id.clone();
                                            let uid_for_memo = uid.clone();
                                            let role_target = StoredValue::new(uid.clone());
                                            let roles_open = RwSignal::new(false);
                                            let can_edit_access = move || actor.with(|user| user.as_ref().is_some_and(|u| u.is_admin || u.user_id != role_target.get_value()));
                                            let can_edit_roles = move || actor.with(|user| {
                                                user.as_ref().is_some_and(|u| u.is_admin && u.user_id != role_target.get_value())
                                            });
                                            let is_editing = Memo::new(move |_| {
                                                editing.get().as_deref() == Some(uid_for_memo.as_str())
                                            });
                                            let role_levels = StoredValue::new(levels.iter().filter(|l| !l.is_system).map(|l| l.name.clone()).collect::<Vec<_>>());
                                            let all_levels = levels.clone();
                                            let all_plans = plans.clone();

                                            view! {
                                                <div class="border border-base-200 rounded-xl overflow-hidden">
                                                    <div class="flex items-start gap-3 p-4">
                                                        <div class="flex-1 min-w-0">
                                                            <div class="flex items-center gap-2 flex-wrap">
                                                                {user.name.clone().map(|name| view! { <span class="font-medium text-sm">{name}</span> })}
                                                                <span class=if user.name.is_some() { "text-sm text-base-content/65 break-all" } else { "font-medium text-sm break-all" }>
                                                                    {user.email.clone()}
                                                                </span>
                                                                {if user.is_admin {
                                                                    view! { <span class="badge badge-primary badge-sm">"admin"</span> }.into_any()
                                                                } else { view! { <span /> }.into_any() }}
                                                                {match user.budget_plan.clone() {
                                                                    Some(plan) => view! {
                                                                        <span class="badge badge-accent badge-sm" title="AI spending plan">
                                                                            {plan}
                                                                        </span>
                                                                    }.into_any(),
                                                                    None => view! { <span /> }.into_any(),
                                                                }}
                                                            </div>
                                                            <div class="flex gap-1 mt-1 flex-wrap">
                                                                {if user.assigned_access_levels.is_empty() {
                                                                    view! { <span class="text-xs text-base-content/65 italic">"no levels assigned"</span> }.into_any()
                                                                } else {
                                                                    view! {
                                                                        <>{user.assigned_access_levels.iter().map(|l| view! {
                                                                            <span class="badge badge-outline badge-sm">{l.clone()}</span>
                                                                        }).collect::<Vec<_>>()}</>
                                                                    }.into_any()
                                                                }}
                                                            </div>
                                                            // Both lists come sorted and de-duplicated from the server.
                                                            {(!user.effective_access_levels.is_empty() && user.effective_access_levels != user.assigned_access_levels).then(|| view! {
                                                                <div class="text-xs text-base-content/65 mt-1">
                                                                    "effective: "
                                                                    {user.effective_access_levels.join(", ")}
                                                                </div>
                                                            })}
                                                        </div>
                                                        <div class="flex flex-col sm:flex-row gap-2 shrink-0">
                                                            <Show when=can_edit_roles>
                                                                <button class="btn btn-ghost btn-xs"
                                                                    aria-expanded=move || roles_open.get().to_string()
                                                                    on:click=move |_| roles_open.update(|open| *open = !*open)
                                                                >"Roles"</button>
                                                            </Show>
                                                            <button
                                                                class="btn btn-ghost btn-xs"
                                                                disabled=move || !can_edit_access()
                                                                on:click=move |_| {
                                                                    if is_editing.get() {
                                                                        editing.set(None);
                                                                    } else {
                                                                        editing.set(Some(uid.clone()));
                                                                        edit_assigned.set(user.assigned_access_levels.clone());
                                                                        edit_can_write.set(user.can_write);
                                                                        edit_can_read_draft.set(user.can_read_draft);
                                                                        edit_can_write_draft.set(user.can_write_draft);
                                                                        edit_budget_plan.set(user.budget_plan.clone().unwrap_or_default());
                                                                    }
                                                                }
                                                            >
                                                                {move || if is_editing.get() { "✕" } else { "Edit" }}
                                                            </button>
                                                        </div>
                                                    </div>

                                                    <Show when=move || roles_open.get() && can_edit_roles()>
                                                        <super::roles::RoleEditor user_id=role_target.get_value() levels=role_levels.get_value() />
                                                    </Show>

                                                    <Show when=move || is_editing.get()>
                                                        <div class="border-t border-base-200 p-4 bg-base-200/40 space-y-3">
                                                            <div>
                                                                <span class="label-text text-xs font-medium">"Assigned access levels"</span>
                                                                <div class="flex gap-3 flex-wrap mt-2">
                                                                    {all_levels.iter().filter(|l| !l.is_system).map(|l| {
                                                                        let lname = l.name.clone();
                                                                        let lname2 = lname.clone();
                                                                        view! {
                                                                            <label class="flex items-center gap-1 cursor-pointer">
                                                                                <input
                                                                                    type="checkbox"
                                                                                    class="checkbox checkbox-xs"
                                                                                    disabled=!l.can_delegate
                                                                                    prop:checked=move || edit_assigned.get().contains(&lname)
                                                                                    on:change=move |e| {
                                                                                        let checked = event_target_checked(&e);
                                                                                        edit_assigned.update(|v| {
                                                                                            if checked {
                                                                                                if !v.contains(&lname2) { v.push(lname2.clone()); }
                                                                                            } else {
                                                                                                v.retain(|x| x != &lname2);
                                                                                            }
                                                                                        });
                                                                                    }
                                                                                />
                                                                                <span class="text-xs font-mono">{l.name.clone()}</span>
                                                                            </label>
                                                                        }
                                                                    }).collect::<Vec<_>>()}
                                                                </div>
                                                            </div>
                                                            <Show when=is_admin>
                                                                <div class="flex gap-4">
                                                                    <label class="flex items-center gap-2 cursor-pointer">
                                                                        <input type="checkbox" class="checkbox checkbox-xs"
                                                                            prop:checked=move || edit_can_write.get()
                                                                            on:change=move |e| edit_can_write.set(event_target_checked(&e))
                                                                        />
                                                                        <span class="text-xs">"Can write"</span>
                                                                    </label>
                                                                    <label class="flex items-center gap-2 cursor-pointer">
                                                                        <input type="checkbox" class="checkbox checkbox-xs"
                                                                            prop:checked=move || edit_can_read_draft.get()
                                                                            on:change=move |e| edit_can_read_draft.set(event_target_checked(&e))
                                                                        />
                                                                        <span class="text-xs">"Read drafts"</span>
                                                                    </label>
                                                                    <label class="flex items-center gap-2 cursor-pointer">
                                                                        <input type="checkbox" class="checkbox checkbox-xs"
                                                                            prop:checked=move || edit_can_write_draft.get()
                                                                            on:change=move |e| edit_can_write_draft.set(event_target_checked(&e))
                                                                        />
                                                                        <span class="text-xs">"Write drafts"</span>
                                                                    </label>
                                                                </div>
                                                            </Show>
                                                            {if all_plans.is_empty() {
                                                                view! { <span /> }.into_any()
                                                            } else {
                                                                view! {
                                                                    <div class="pt-1 border-t border-base-200">
                                                                        <span class="label-text text-xs font-medium">"AI spending plan"</span>
                                                                        <p class="text-xs text-base-content/65 mt-0.5 mb-2">
                                                                            "How much this user may spend on AI features. Independent of the access levels above, which control what they can read."
                                                                        </p>
                                                                        <select
                                                                            class="select select-bordered select-sm w-full max-w-xs"
                                                                            prop:value=move || edit_budget_plan.get()
                                                                            on:change=move |e| edit_budget_plan.set(event_target_value(&e))
                                                                        >
                                                                            <option value="">"Default budget"</option>
                                                                            {all_plans.iter().map(|p| view! {
                                                                                <option value=p.clone()>{p.clone()}</option>
                                                                            }).collect::<Vec<_>>()}
                                                                        </select>
                                                                    </div>
                                                                }.into_any()
                                                            }}
                                                            <button
                                                                class="btn btn-primary btn-sm"
                                                                on:click=move |_| { save_action.dispatch(()); }
                                                            >"Save"</button>
                                                        </div>
                                                    </Show>
                                                </div>
                                            }
                                        }
                                    />
                                </div>
                            }.into_any())
                        }}
                    </Suspense>
                </div>
            </div>
        </div>
    }
}
