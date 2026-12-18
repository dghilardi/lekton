use crate::auth::refresh_client::with_auth_retry;
use crate::db::audit_repository::{AuditEvent, Outcome};
use crate::db::role_repository::Assignments;
use crate::server::audit::list_role_audit;
use leptos::prelude::*;

#[derive(Clone, Default)]
struct Filters {
    actor: Option<String>,
    target: Option<String>,
    request: Option<String>,
}

fn grants(title: &'static str, data: Assignments) -> impl IntoView {
    view! {
        <div class="min-w-0">
            <h4 class="font-medium">{format!("{title} · revision {}", data.revision)}</h4>
            {data.grants.is_empty().then_some("No roles")}
            <ul>{data.grants.iter().map(|g| view! {
                <li class="break-all">{super::roles::describe(g)}</li>
            }).collect_view()}</ul>
        </div>
    }
}

fn entry(event: AuditEvent, inspect: impl Fn(String) + 'static) -> impl IntoView {
    let outcome = match event.outcome {
        Outcome::Denied => "Denied",
        Outcome::Rejected => "Rejected",
        Outcome::Requested => "Requested",
        Outcome::Applied => "Applied",
        Outcome::Conflict => "Conflict",
        Outcome::Unknown => "Unknown outcome",
    };
    let id = event.request_id.clone();
    view! {
        <li class="py-4 space-y-2 text-sm">
            <div class="flex flex-wrap gap-x-4 gap-y-1">
                <strong>{outcome}</strong>
                <time class="tabular-nums" datetime=event.timestamp.to_rfc3339()>
                    {event.timestamp.format("%Y-%m-%d %H:%M:%S%.3f UTC").to_string()}
                </time>
                <span class="uppercase">{event.channel}</span>
            </div>
            <div class="grid sm:grid-cols-2 gap-2">
                <p class="break-all">"Actor "{event.actor_id}</p>
                <p class="break-all">"Target "{event.target_user_id}</p>
            </div>
            <button type="button" class="link link-primary break-all text-left text-xs"
                on:click=move |_| inspect(id.clone())>"Request "{event.request_id}</button>
            {event.change.map(|change| view! {
                <details>
                    <summary class="cursor-pointer font-medium">"Review proposed changes"</summary>
                    <div class="grid sm:grid-cols-2 gap-3 pt-2">
                        {grants("Before", change.before)}
                        {grants("Proposed", change.after)}
                    </div>
                </details>
            })}
        </li>
    }
}

#[component]
pub fn RoleHistory() -> impl IntoView {
    let actor = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let request = RwSignal::new(String::new());
    let filters = RwSignal::new(Filters::default());
    let cursors = RwSignal::new(Vec::<String>::new());
    let page = LocalResource::new(move || {
        let f = filters.get();
        let before = cursors.with(|v| v.last().cloned());
        async move {
            with_auth_retry(|| {
                list_role_audit(
                    f.actor.clone(),
                    f.target.clone(),
                    f.request.clone(),
                    before.clone(),
                )
            })
            .await
        }
    });
    let apply = move || {
        let value = |s: RwSignal<String>| {
            Some(s.get_untracked().trim().to_string()).filter(|v| !v.is_empty())
        };
        cursors.set(Vec::new());
        filters.set(Filters {
            actor: value(actor),
            target: value(target),
            request: value(request),
        });
    };
    let inspect = move |id| {
        actor.set(String::new());
        target.set(String::new());
        request.set(id);
        apply();
    };
    view! {
        <form class="flex flex-wrap items-end gap-3" on:submit=move |ev| {
            ev.prevent_default();
            apply();
        }>
            <label class="grid gap-1 min-w-0 flex-auto">"Actor ID"
                <input class="input input-sm w-full" bind:value=actor />
            </label>
            <label class="grid gap-1 min-w-0 flex-auto">"Target user ID"
                <input class="input input-sm w-full" bind:value=target />
            </label>
            <label class="grid gap-1 min-w-0 flex-auto">"Request ID"
                <input class="input input-sm w-full" bind:value=request />
            </label>
            <button type="submit" class="btn btn-primary btn-sm">"Search"</button>
            <button type="button" class="btn btn-ghost btn-sm" on:click=move |_| inspect(String::new())>"Reset"</button>
        </form>
        <Suspense fallback=|| view! { <p role="status">"Loading role history…"</p> }>
            {move || page.get().map(|result| match result {
                Err(_) => view! {
                    <p role="alert">"Could not load role history. Check your access and search again."</p>
                }.into_any(),
                Ok(data) => {
                    let next = data.next;
                    let last = next.is_none();
                    view! {
                        <div>
                            {data.events.is_empty().then(|| view! { <p role="status">"No matching role events."</p> })}
                            <ol class="divide-y divide-base-300">
                                {data.events.into_iter().map(|event| entry(event, inspect)).collect_view()}
                            </ol>
                            <nav aria-label="Role history pages" class="flex items-center justify-between gap-2 pt-3">
                                <button class="btn btn-sm" disabled=move || cursors.with(Vec::is_empty)
                                    on:click=move |_| cursors.update(|v| { v.pop(); })>"Newer"</button>
                                <span class="text-sm">{move || format!("Page {}", cursors.with(Vec::len) + 1)}</span>
                                <button class="btn btn-sm" disabled=last on:click=move |_| {
                                    if let Some(cursor) = &next { cursors.update(|v| v.push(cursor.clone())); }
                                }>"Older"</button>
                            </nav>
                        </div>
                    }.into_any()
                }
            })}
        </Suspense>
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;
    use crate::auth::authorization::{Grant, Permission, Role, Scope};
    use crate::db::audit_repository::RoleChange;

    #[test]
    fn intent_is_rendered_as_a_proposal_with_both_revisions() {
        let event = AuditEvent {
            timestamp: chrono::Utc::now(),
            request_id: "request-42".into(),
            actor_id: "admin".into(),
            target_user_id: "staff".into(),
            channel: "rest".into(),
            action: Permission::UsersAssignRoles,
            outcome: Outcome::Requested,
            change: Some(RoleChange {
                before: Assignments::default(),
                after: Assignments {
                    revision: 1,
                    grants: vec![Grant {
                        role: Role::Auditor,
                        scope: Scope::Source("alpha".into()),
                        expires_at: None,
                    }],
                },
            }),
        };
        let html = entry(event, |_| {}).to_html();
        for label in [
            "Requested",
            "request-42",
            "Before · revision 0",
            "Proposed · revision 1",
            "Auditor · Source alpha",
        ] {
            assert!(html.contains(label), "{html}");
        }
        assert!(!html.contains("Applied"));
    }
}
