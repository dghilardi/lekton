//! Choosing and showing the limits of a personal or machine access token.
use crate::app::{pat_limit_options, PatLimits};
use crate::auth::authorization::Grant;
use crate::auth::refresh_client::with_auth_retry;
use leptos::prelude::*;

/// One line for token lists. `None` is a legacy token without limits.
pub(super) fn summary(limits: Option<&PatLimits>, machine: bool) -> String {
    let Some(limits) = limits else {
        return if machine {
            "Full admin, no limits".into()
        } else {
            "All of the owner's current rights, no limits".into()
        };
    };
    let roles = match limits.grants.as_slice() {
        [] => "No roles".to_owned(),
        grants => grants
            .iter()
            .map(super::admin::roles::describe)
            .collect::<Vec<_>>()
            .join(", "),
    };
    let levels = match limits.access_levels.as_deref() {
        None => "the owner's levels".to_owned(),
        Some([]) => "public documents".to_owned(),
        Some(levels) => levels.join(", "),
    };
    let write = if limits.can_write {
        "can write"
    } else {
        "read-only"
    };
    format!("{roles} · reads {levels} · {write}")
}

fn toggle<T: PartialEq + Send + Sync + 'static>(list: RwSignal<Vec<T>>, item: T, on: bool) {
    list.update(|items| {
        items.retain(|x| x != &item);
        if on {
            items.push(item);
        }
    });
}

/// Keeps `limits` in step with the choices; `None` means no limits.
/// Offers only what the caller holds now, which is all a token can use.
#[component]
pub(super) fn PatLimitsPicker(machine: bool, limits: RwSignal<Option<PatLimits>>) -> impl IntoView {
    let options = LocalResource::new(move || with_auth_retry(move || pat_limit_options(machine)));
    let limited = RwSignal::new(true);
    let grants = RwSignal::new(Vec::<Grant>::new());
    let levels = RwSignal::new(Vec::<String>::new());
    let write = RwSignal::new(false);
    // Start with every readable level, as a token without limits would.
    Effect::new(move |_| {
        if let Some(Ok(options)) = options.get() {
            levels.set(options.access_levels);
        }
    });
    Effect::new(move |_| {
        limits.set(limited.get().then(|| PatLimits {
            grants: grants.get(),
            access_levels: Some(levels.get()),
            can_write: write.get(),
        }));
    });
    let group = format!("pat-access-{}", if machine { "machine" } else { "own" });
    let unlimited = if machine {
        "Full admin, no limits"
    } else {
        "Everything I can do, now and later"
    };

    view! {
        <fieldset class="mt-3 space-y-2 min-w-0">
            <legend class="text-sm font-semibold">"Access"</legend>
            <label class="flex items-start gap-2 text-sm">
                <input type="radio" class="radio radio-sm mt-0.5" name=group.clone()
                    prop:checked=move || limited.get()
                    on:change=move |_| limited.set(true) />
                <span>"Only what I choose (recommended)"</span>
            </label>
            // Offered only while the server still accepts tokens without limits.
            {move || matches!(options.get(), Some(Ok(o)) if o.unlimited).then(|| view! {
                <label class="flex items-start gap-2 text-sm">
                    <input type="radio" class="radio radio-sm mt-0.5" name=group.clone()
                        prop:checked=move || !limited.get()
                        on:change=move |_| limited.set(false) />
                    <span>{unlimited}</span>
                </label>
            })}
            <Show when=move || limited.get()>
                {move || match options.get() {
                    None => view! { <div class="skeleton h-16 w-full"></div> }.into_any(),
                    Some(Err(e)) => view! {
                        <div role="alert" class="alert alert-error text-sm"><span>{e.to_string()}</span></div>
                    }.into_any(),
                    Some(Ok(options)) => view! {
                        <div class="grid gap-3 sm:grid-cols-2 rounded-lg border border-base-300 p-3">
                            <fieldset class="min-w-0 space-y-1">
                                <legend class="text-xs font-semibold uppercase tracking-wide text-base-content/70">"Roles"</legend>
                                {options.grants.is_empty().then(|| view! {
                                    <p class="text-xs text-base-content/70">"You have no roles to delegate. The token can only read documents."</p>
                                })}
                                {options.grants.into_iter().map(|grant| {
                                    let label = super::admin::roles::describe(&grant);
                                    let checked = grant.clone();
                                    view! {
                                        <label class="flex items-start gap-2 text-sm break-words">
                                            <input type="checkbox" class="checkbox checkbox-sm mt-0.5"
                                                prop:checked=move || grants.with(|g| g.contains(&checked))
                                                on:change=move |ev| toggle(grants, grant.clone(), event_target_checked(&ev)) />
                                            <span class="min-w-0">{label}</span>
                                        </label>
                                    }
                                }).collect_view()}
                            </fieldset>
                            <fieldset class="min-w-0 space-y-1">
                                <legend class="text-xs font-semibold uppercase tracking-wide text-base-content/70">"Access levels it can read"</legend>
                                <p class="text-xs text-base-content/70">"Public and logged-in documents are always readable."</p>
                                {options.access_levels.into_iter().map(|level| {
                                    let checked = level.clone();
                                    let text = level.clone();
                                    view! {
                                        <label class="flex items-start gap-2 text-sm break-all">
                                            <input type="checkbox" class="checkbox checkbox-sm mt-0.5"
                                                prop:checked=move || levels.with(|l| l.contains(&checked))
                                                on:change=move |ev| toggle(levels, level.clone(), event_target_checked(&ev)) />
                                            <span class="min-w-0">{text}</span>
                                        </label>
                                    }
                                }).collect_view()}
                            </fieldset>
                            <label class="flex items-start gap-2 text-sm sm:col-span-2">
                                <input type="checkbox" class="checkbox checkbox-sm mt-0.5"
                                    prop:disabled=!options.can_write
                                    prop:checked=move || write.get()
                                    on:change=move |ev| write.set(event_target_checked(&ev)) />
                                <span>
                                    "Can create and update documents"
                                    {(!options.can_write).then_some(" (you cannot write documents)")}
                                </span>
                            </label>
                        </div>
                    }.into_any(),
                }}
            </Show>
            <p class="text-xs text-base-content/70">
                {if machine {
                    "A limited machine token holds only these rights and is never an administrator."
                } else {
                    "A limited token never exceeds what you can do when it is used, and is never an administrator."
                }}
            </p>
        </fieldset>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::authorization::{Role, Scope};

    #[test]
    fn summaries_name_roles_levels_and_writing() {
        assert_eq!(summary(None, true), "Full admin, no limits");
        let limits = PatLimits {
            grants: vec![Grant {
                role: Role::FeedbackManager,
                scope: Scope::Source("api".into()),
                expires_at: None,
            }],
            access_levels: Some(vec!["internal".into()]),
            can_write: false,
        };
        assert_eq!(
            summary(Some(&limits), false),
            "Feedback Manager · Source api · reads internal · read-only"
        );
        let none = PatLimits {
            access_levels: Some(vec![]),
            can_write: true,
            ..PatLimits::default()
        };
        assert_eq!(
            summary(Some(&none), true),
            "No roles · reads public documents · can write"
        );
    }
}
