use leptos::prelude::*;

#[allow(unused_imports)]
use crate::app::{
    admin_list_pats, admin_toggle_pat, create_admin_access_level, create_service_token,
    deactivate_service_token, delete_admin_access_level, get_custom_css, get_navigation,
    get_navigation_order, get_rag_reindex_status, get_schema_endpoint_reindex_status,
    get_search_reindex_status, list_admin_access_levels, list_admin_users,
    list_documentation_feedback, list_service_tokens, mark_documentation_feedback_duplicate,
    resolve_documentation_feedback, save_custom_css, save_navigation_order,
    set_admin_user_access_levels, trigger_rag_reindex, trigger_schema_endpoint_reindex,
    trigger_search_reindex, update_admin_access_level, AccessLevelInfo, CreateTokenResult,
    DocumentationFeedbackAdminItem, DocumentationFeedbackAdminListResult, NavItem,
    NavigationOrderEntry, ServiceTokenInfo,
};
#[allow(unused_imports)]
use crate::auth::refresh_client::with_auth_retry;

/// One level in a pick list. A level the actor cannot hand out stays visible,
/// readable and explained instead of fading out.
#[component]
pub(super) fn LevelChoice(
    name: String,
    locked: bool,
    selected: RwSignal<Vec<String>>,
) -> impl IntoView {
    let checked_name = name.clone();
    let toggled_name = name.clone();
    view! {
        <label
            class="flex items-center gap-1"
            class=("cursor-pointer", !locked)
            class=("cursor-not-allowed", locked)
            title=locked.then_some("You can only pick levels you manage, along with every level they inherit from")
        >
            <input
                type="checkbox"
                class="checkbox checkbox-xs disabled:opacity-50"
                disabled=locked
                prop:checked=move || selected.with(|v| v.contains(&checked_name))
                on:change=move |e| {
                    let checked = event_target_checked(&e);
                    selected.update(|v| {
                        v.retain(|x| x != &toggled_name);
                        if checked {
                            v.push(toggled_name.clone());
                        }
                    });
                }
            />
            <span class="text-xs font-mono" class=("text-base-content/60", locked)>{name}</span>
            {locked.then(|| view! { <span class="sr-only">" (locked)"</span> })}
        </label>
    }
}

// ── Access Level Manager ──────────────────────────────────────────────────────

#[component]
pub fn AccessLevelManager() -> impl IntoView {
    let actor = expect_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();
    let is_admin = move || actor.with(|user| user.as_ref().is_some_and(|u| u.is_admin));
    let (refresh, set_refresh) = signal(0u32);

    let levels_resource = LocalResource::new(move || {
        let _ = refresh.get();
        with_auth_retry(list_admin_access_levels)
    });

    // Which level is currently being edited (by name)
    let editing = RwSignal::new(Option::<String>::None);
    let edit_label = RwSignal::new(String::new());
    let edit_description = RwSignal::new(String::new());
    let edit_inherits = RwSignal::new(Vec::<String>::new());

    let show_create = RwSignal::new(false);
    let new_name = RwSignal::new(String::new());
    let new_label = RwSignal::new(String::new());
    let new_description = RwSignal::new(String::new());
    let new_inherits_text = RwSignal::new(String::new());
    let new_inherits = RwSignal::new(Vec::<String>::new());

    let error_msg = RwSignal::new(Option::<String>::None);

    let save_edit_action = crate::components::browser_action(move |_: &()| async move {
        let Some(name) = editing.get_untracked() else {
            return;
        };
        let result = with_auth_retry(|| {
            update_admin_access_level(
                name.clone(),
                edit_label.get_untracked(),
                edit_description.get_untracked(),
                edit_inherits.get_untracked(),
            )
        })
        .await;
        match result {
            Ok(_) => {
                editing.set(None);
                error_msg.set(None);
                set_refresh.update(|c| *c += 1);
            }
            Err(e) => error_msg.set(Some(crate::components::readable_error(&e))),
        }
    });

    let create_action = crate::components::browser_action(move |_: &()| async move {
        let result = with_auth_retry(|| {
            create_admin_access_level(
                new_name.get_untracked(),
                new_label.get_untracked(),
                new_description.get_untracked(),
                new_inherits.get_untracked(),
            )
        })
        .await;
        match result {
            Ok(_) => {
                show_create.set(false);
                new_name.set(String::new());
                new_label.set(String::new());
                new_description.set(String::new());
                new_inherits_text.set(String::new());
                new_inherits.set(vec![]);
                error_msg.set(None);
                set_refresh.update(|c| *c += 1);
            }
            Err(e) => error_msg.set(Some(crate::components::readable_error(&e))),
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

                <div class="p-8 pb-4 space-y-3">
                    <Suspense fallback=move || view! {
                        <div class="flex justify-center py-8">
                            <span class="loading loading-spinner loading-md text-primary"></span>
                        </div>
                    }>
                        {move || levels_resource.get().map(|result| match result {
                            Err(e) => view! {
                                <div class="alert alert-error text-sm"><span>{crate::components::readable_error(&e)}</span></div>
                            }.into_any(),
                            Ok(levels) => {
                                let levels_for_inherit = levels.clone();
                                view! {
                                    <div class="space-y-2">
                                        <For
                                            each=move || levels.clone()
                                            key=|l| l.name.clone()
                                            children=move |level| {
                                                let name = level.name.clone();
                                                let name_for_edit = name.clone();
                                                let can_receive = level.can_receive;
                                                let name_for_del = name.clone();
                                                let confirm_open = RwSignal::new(false);
                                                let name_for_memo = name.clone();
                                                let is_editing = Memo::new(move |_| {
                                                    editing.get().as_deref() == Some(name_for_memo.as_str())
                                                });
                                                let all_levels = levels_for_inherit.clone();

                                                view! {
                                                    <div class="border border-base-200 rounded-xl overflow-hidden">
                                                        <div class="flex items-center gap-3 p-4 bg-base-100">
                                                            <div class="flex-1 min-w-0">
                                                                <div class="flex items-center gap-2 flex-wrap">
                                                                    <span class="font-mono text-sm font-semibold break-all">{level.name.clone()}</span>
                                                                    <span class="text-base-content/70 text-sm">{level.label.clone()}</span>
                                                                    {if level.is_system {
                                                                        view! { <span class="badge badge-warning badge-sm">"system"</span> }.into_any()
                                                                    } else {
                                                                        view! { <span /> }.into_any()
                                                                    }}
                                                                </div>
                                                                {if !level.inherits_from.is_empty() {
                                                                    let chips = level.inherits_from.clone();
                                                                    view! {
                                                                        <div class="flex gap-1 mt-1 flex-wrap">
                                                                            <span class="text-xs text-base-content/65">"inherits:"</span>
                                                                            {chips.into_iter().map(|p| view! {
                                                                                <span class="badge badge-ghost badge-xs">{p}</span>
                                                                            }).collect::<Vec<_>>()}
                                                                        </div>
                                                                    }.into_any()
                                                                } else {
                                                                    view! { <span /> }.into_any()
                                                                }}
                                                            </div>
                                                            <div class="flex gap-2 shrink-0">
                                                                <button
                                                                    class="btn btn-ghost btn-xs"
                                                                    disabled=!can_receive
                                                                    title=(!can_receive).then_some(if level.is_system {
                                                                        "System levels cannot be edited"
                                                                    } else {
                                                                        "You cannot change a level you hold yourself"
                                                                    })
                                                                    on:click=move |_| {
                                                                        if is_editing.get() {
                                                                            editing.set(None);
                                                                        } else {
                                                                            editing.set(Some(name_for_edit.clone()));
                                                                            edit_label.set(level.label.clone());
                                                                            edit_description.set(level.description.clone());
                                                                            edit_inherits.set(level.inherits_from.clone());
                                                                        }
                                                                    }
                                                                >
                                                                    {move || if is_editing.get() {
                                                                        "✕"
                                                                    } else if is_admin() {
                                                                        "Edit"
                                                                    } else {
                                                                        // Delegates can only change what a level inherits.
                                                                        "Inheritance"
                                                                    }}
                                                                </button>
                                                                {if level.can_delete {
                                                                    let del_name = name_for_del.clone();
                                                                    view! {
                                                                        <button
                                                                            class="btn btn-outline btn-error btn-xs"
                                                                            on:click=move |_| confirm_open.set(true)
                                                                        >"Delete"</button>
                                                                        <crate::components::ConfirmDialog
                                                                            open=confirm_open
                                                                            id=format!("delete-level-{del_name}")
                                                                            title=format!("Delete the \u{201c}{del_name}\u{201d} access level?")
                                                                            message="Only a level that no document, user or other level uses can be deleted. Grants on it are removed. This cannot be undone."
                                                                            confirm_label="Delete level"
                                                                            on_cancel=Callback::new(move |_| confirm_open.set(false))
                                                                            on_confirm=Callback::new(move |_| {
                                                                                confirm_open.set(false);
                                                                                let n = del_name.clone();
                                                                                leptos::task::spawn_local(async move {
                                                                                    match with_auth_retry(|| delete_admin_access_level(n.clone())).await {
                                                                                        Ok(_) => error_msg.set(None),
                                                                                        Err(e) => error_msg.set(Some(crate::components::readable_error(&e))),
                                                                                    }
                                                                                    set_refresh.update(|c| *c += 1);
                                                                                });
                                                                            })
                                                                        />
                                                                    }.into_any()
                                                                } else {
                                                                    view! { <span /> }.into_any()
                                                                }}
                                                            </div>
                                                        </div>

                                                        <Show when=move || is_editing.get()>
                                                            <div class="border-t border-base-200 p-4 bg-base-200/40 space-y-3">
                                                                <Show when=is_admin>
                                                                <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
                                                                    <label class="form-control">
                                                                        <span class="label-text text-xs font-medium">"Label"</span>
                                                                        <input
                                                                            type="text"
                                                                            class="input input-sm input-bordered mt-1 w-full"
                                                                            prop:value=move || edit_label.get()
                                                                            on:input=move |e| edit_label.set(event_target_value(&e))
                                                                        />
                                                                    </label>
                                                                    <label class="form-control">
                                                                        <span class="label-text text-xs font-medium">"Description"</span>
                                                                        <input
                                                                            type="text"
                                                                            class="input input-sm input-bordered mt-1 w-full"
                                                                            prop:value=move || edit_description.get()
                                                                            on:input=move |e| edit_description.set(event_target_value(&e))
                                                                        />
                                                                    </label>
                                                                </div>
                                                                </Show>
                                                                <div>
                                                                    <span class="label-text text-xs font-medium">"Inherits from"</span>
                                                                    <Show when=move || !is_admin()>
                                                                        <p class="text-xs text-base-content/75 mt-1">"Choose what this level inherits. You can add or remove only levels you manage."</p>
                                                                    </Show>
                                                                    <div class="flex gap-3 flex-wrap mt-1">
                                                                        {all_levels.iter().filter(|l| l.name != name).map(|l| view! {
                                                                            <LevelChoice name=l.name.clone() locked=!l.can_delegate selected=edit_inherits />
                                                                        }).collect::<Vec<_>>()}
                                                                    </div>
                                                                </div>
                                                                <button
                                                                    class="btn btn-primary btn-sm"
                                                                    on:click=move |_| { save_edit_action.dispatch(()); }
                                                                >"Save"</button>
                                                            </div>
                                                        </Show>
                                                    </div>
                                                }
                                            }
                                        />
                                    </div>
                                }.into_any()
                            }
                        })}
                    </Suspense>
                </div>

                <div class="border-t border-base-200 p-8">
                    <Show
                        when=move || !show_create.get()
                        fallback=|| view! { <span /> }
                    >
                        <button
                            class="btn btn-primary btn-sm"
                            on:click=move |_| show_create.set(true)
                        >"+ New Access Level"</button>
                    </Show>
                    <Show when=move || show_create.get()>
                        <div class="space-y-3">
                            <h3 class="font-semibold text-sm">"Create Access Level"</h3>
                            <Show when=move || !is_admin()>
                                <p class="text-sm text-base-content/75">"New levels start empty. You can manage the level until your longest current access delegation expires, and delete it while nothing uses it."</p>
                            </Show>
                            <div class="grid grid-cols-1 gap-3 sm:grid-cols-3">
                                <label class="form-control">
                                    <span class="label-text text-xs font-medium">"Name (slug)"</span>
                                    <input
                                        type="text"
                                        class="input input-sm input-bordered mt-1 w-full"
                                        placeholder="e.g. cloud-developer"
                                        prop:value=move || new_name.get()
                                        on:input=move |e| new_name.set(event_target_value(&e))
                                    />
                                </label>
                                <label class="form-control">
                                    <span class="label-text text-xs font-medium">"Label"</span>
                                    <input
                                        type="text"
                                        class="input input-sm input-bordered mt-1 w-full"
                                        prop:value=move || new_label.get()
                                        on:input=move |e| new_label.set(event_target_value(&e))
                                    />
                                </label>
                                <label class="form-control">
                                    <span class="label-text text-xs font-medium">"Description"</span>
                                    <input
                                        type="text"
                                        class="input input-sm input-bordered mt-1 w-full"
                                        prop:value=move || new_description.get()
                                        on:input=move |e| new_description.set(event_target_value(&e))
                                    />
                                </label>
                            </div>
                            <Show when=is_admin>
                                <div>
                                    <span class="label-text text-xs font-medium">"Inherits from (comma-separated names)"</span>
                                    <input
                                        type="text"
                                        class="input input-sm input-bordered mt-1 w-full"
                                        placeholder="e.g. internal,developer"
                                        prop:value=move || new_inherits_text.get()
                                        on:input=move |e| {
                                            let val = event_target_value(&e);
                                            new_inherits_text.set(val.clone());
                                            new_inherits.set(
                                                val.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
                                            );
                                        }
                                    />
                                </div>
                            </Show>
                            <div class="flex gap-2">
                                <button class="btn btn-primary btn-sm" disabled=create_action.pending() on:click=move |_| { create_action.dispatch(()); }>"Create"</button>
                                <button class="btn btn-ghost btn-sm" on:click=move |_| {
                                    show_create.set(false);
                                    new_name.set(String::new());
                                    new_label.set(String::new());
                                    new_description.set(String::new());
                                    new_inherits_text.set(String::new());
                                    new_inherits.set(vec![]);
                                }>"Cancel"</button>
                            </div>
                        </div>
                    </Show>
                </div>
            </div>
        </div>
    }
}
