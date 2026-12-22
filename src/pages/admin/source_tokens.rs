use leptos::prelude::*;

use crate::app::{add_source_token, get_source_tokens, remove_source_token, SourceTokenChoices};
use crate::auth::refresh_client::with_auth_retry;

/// The service tokens allowed to publish one source. Changes apply at once,
/// independently of the metadata form around it.
#[component]
pub fn SourceTokensEditor(
    source_id: String,
    /// Active tokens, for the badge on the source's row.
    active_count: RwSignal<Option<usize>>,
) -> impl IntoView {
    let id = StoredValue::new(source_id);
    let choices = RwSignal::new(Option::<SourceTokenChoices>::None);
    let error = RwSignal::new(Option::<String>::None);
    let selected = RwSignal::new(String::new());

    let load = move || async move {
        match with_auth_retry(|| get_source_tokens(id.get_value())).await {
            Ok(loaded) => {
                active_count.set(Some(loaded.bound.iter().filter(|t| t.is_active).count()));
                choices.set(Some(loaded));
            }
            Err(e) => error.set(Some(e.to_string())),
        }
    };
    let load_action = crate::components::browser_action(move |_: &()| load());
    Effect::new(move |_| {
        load_action.dispatch(());
    });

    // (token ID, whether to add it)
    let change = crate::components::browser_action(move |(token, add): &(String, bool)| {
        let (token, add) = (token.clone(), *add);
        async move {
            let result = with_auth_retry(|| async {
                if add {
                    add_source_token(id.get_value(), token.clone()).await
                } else {
                    remove_source_token(id.get_value(), token.clone()).await
                }
            })
            .await;
            match result {
                Ok(()) => {
                    error.set(None);
                    selected.set(String::new());
                    load().await;
                }
                Err(e) => error.set(Some(e.to_string())),
            }
        }
    });
    let changing = change.pending();

    view! {
        <section class="mt-5" aria-label="Publishing tokens">
            <span class="text-xs font-semibold text-base-content/70">"Publishing tokens"</span>
            <p class="mt-0.5 text-[0.7rem] text-base-content/70">
                "Once a service token is listed here, only listed tokens can publish this source. Changes apply immediately."
            </p>
            {move || error.get().map(|e| view! {
                <div role="alert" class="alert alert-error mt-2 text-xs">{e}</div>
            })}
            {move || choices.get().map(|SourceTokenChoices { bound, available }| {
                let has_active = bound.iter().any(|t| t.is_active);
                view! {
                    <ul class="mt-2 space-y-2">
                        {bound.into_iter().map(|token| {
                            let label = format!("Remove {}", token.name);
                            view! {
                                <li class="flex items-center gap-2 rounded-xl border border-base-200 bg-base-100 p-2.5">
                                    <span class="min-w-0 flex-1 truncate font-mono text-xs">{token.name}</span>
                                    {(!token.is_active).then(|| view! {
                                        <span class="badge badge-sm badge-ghost">"deactivated"</span>
                                    })}
                                    <button type="button" class="btn btn-ghost btn-xs" aria-label=label
                                        prop:disabled=move || changing.get()
                                        on:click=move |_| { change.dispatch((token.id.clone(), false)); }>
                                        "Remove"
                                    </button>
                                </li>
                            }
                        }).collect::<Vec<_>>()}
                    </ul>
                    {(!has_active).then(|| view! {
                        <p class="mt-2 rounded-xl border border-dashed border-base-300 p-3 text-xs text-base-content/70">
                            "No active token. The next one that publishes this source and can write all its pages is added automatically."
                        </p>
                    })}
                    {if available.is_empty() {
                        view! {
                            <p class="mt-2 text-[0.7rem] text-base-content/70">"No other active token can write these pages."</p>
                        }.into_any()
                    } else {
                        view! {
                            <div class="mt-2 flex items-center gap-2">
                                <select class="select select-bordered select-sm min-w-0 flex-1 bg-base-100" aria-label="Service token to add"
                                    prop:value=move || selected.get()
                                    on:change=move |e| selected.set(event_target_value(&e))>
                                    <option value="">"Choose a service token"</option>
                                    {available.into_iter().map(|token| view! {
                                        <option value=token.id>{token.name}</option>
                                    }).collect::<Vec<_>>()}
                                </select>
                                <button type="button" class="btn btn-sm"
                                    prop:disabled=move || changing.get() || selected.get().is_empty()
                                    on:click=move |_| { change.dispatch((selected.get_untracked(), true)); }>
                                    "Add token"
                                </button>
                            </div>
                        }.into_any()
                    }}
                    {has_active.then(|| view! {
                        <p class="mt-1.5 text-[0.7rem] text-base-content/70">
                            "With several tokens, a sync that archives missing pages can also archive pages published by the others, wherever its scopes cover them."
                        </p>
                    })}
                }
            })}
        </section>
    }
}
