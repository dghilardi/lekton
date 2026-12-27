use crate::auth::authorization::{Grant, Role, Scope, ScopeKind};
use crate::db::role_repository::Assignments;
use chrono::{Days, NaiveDate, NaiveTime, Utc};
use leptos::prelude::*;

const ROLES: [(Role, &str); 6] = [
    (Role::AccessAdministrator, "Access Administrator"),
    (Role::ContentManager, "Content Manager"),
    (Role::SourceMaintainer, "Source Maintainer"),
    (Role::FeedbackManager, "Feedback Manager"),
    (Role::PlatformOperator, "Platform Operator"),
    (Role::Auditor, "Auditor"),
];

pub(crate) fn describe(grant: &Grant) -> String {
    let name = ROLES
        .iter()
        .find(|r| r.0 == grant.role)
        .map_or("Unknown role", |r| r.1);
    let scope = match &grant.scope {
        Scope::Global if grant.role == Role::AccessAdministrator => {
            "Inactive global grant (replace with a level)".to_owned()
        }
        Scope::Source(id) if !grant.role.supports(&grant.scope) => {
            format!("Inactive grant on source {id} (this role is only global)")
        }
        Scope::Global => "Global".to_owned(),
        Scope::AccessLevel(name) => format!("Access level {name}"),
        Scope::Source(id) => format!("Source {id}"),
    };
    let expiry = grant
        .expires_at
        .map(|t| {
            // Expiries picked by date end at the following UTC midnight.
            if t.time() == NaiveTime::MIN {
                format!(" · through {} UTC", (t - Days::new(1)).format("%Y-%m-%d"))
            } else {
                format!(" · until {}", t.format("%Y-%m-%d %H:%M UTC"))
            }
        })
        .unwrap_or_default();
    format!("{name} · {scope}{expiry}")
}

fn new_grant(
    role: Role,
    scope: Scope,
    end: &str,
    existing: &[Grant],
) -> Result<Grant, &'static str> {
    if !role.supports(&scope) {
        return Err("Choose a valid scope for this role.");
    }
    if existing.iter().any(|g| g.role == role && g.scope == scope) {
        return Err("Remove the existing grant before replacing it.");
    }
    let expires_at = if end.is_empty() {
        None
    } else {
        // The grant stays valid for the whole chosen day.
        let expiry = NaiveDate::parse_from_str(end, "%Y-%m-%d")
            .ok()
            .and_then(|day| day.checked_add_days(Days::new(1)))
            .ok_or("Enter a valid date.")?
            .and_time(NaiveTime::MIN)
            .and_utc();
        if expiry <= Utc::now() {
            return Err("Choose a future expiry.");
        }
        Some(expiry)
    };
    Ok(Grant {
        role,
        scope,
        expires_at,
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Change {
    Kept,
    Added,
    Removed,
}

/// Apply a Remove or Undo toggle to `draft`. Undoing a removal replaces any
/// newer draft grant on the same `(role, scope)` so duplicates cannot be sent.
fn toggle_grant(draft: &mut Vec<Grant>, grant: &Grant, removed: bool) {
    if removed {
        draft.retain(|x| !(x.role == grant.role && x.scope == grant.scope));
        draft.push(grant.clone());
    } else {
        draft.retain(|x| x != grant);
    }
}

/// Saved grants in their order, then new ones, each with what saving would do.
fn changes(saved: &[Grant], draft: &[Grant]) -> Vec<(Grant, Change)> {
    let kept_or_removed = saved.iter().map(|g| {
        let change = if draft.contains(g) {
            Change::Kept
        } else {
            Change::Removed
        };
        (g.clone(), change)
    });
    let added = draft
        .iter()
        .filter(|g| !saved.contains(g))
        .map(|g| (g.clone(), Change::Added));
    kept_or_removed.chain(added).collect()
}

#[derive(Clone)]
#[cfg_attr(not(feature = "hydrate"), allow(dead_code))] // Constructed only by the browser.
enum Reply {
    Loaded(Assignments),
    Saved(Assignments),
    Conflict,
    Failed(&'static str),
}

// Use the same versioned, audited REST endpoint as external administrators.
#[cfg(feature = "hydrate")]
async fn request(id: &str, next: Option<&Assignments>) -> Result<Reply, ServerFnError> {
    use gloo_net::http::Request;
    if matches!(id, "" | "." | "..") {
        return Ok(Reply::Failed("Invalid user ID."));
    }
    let id = String::from(js_sys::encode_uri_component(id));
    let url = format!("/api/v1/admin/users/{id}/roles");
    let err = |e: gloo_net::Error| -> ServerFnError { ServerFnError::Request(e.to_string()) };
    let req = match next {
        None => Request::get(&url).build(),
        Some(data) => Request::put(&url).json(data),
    }
    .map_err(err)?;
    let response = req.send().await.map_err(err)?;
    Ok(match (response.status(), next) {
        (200, None) => Reply::Loaded(response.json().await.map_err(err)?),
        (204, Some(data)) => Reply::Saved(Assignments {
            revision: data.revision + 1,
            grants: data.grants.clone(),
        }),
        (401, _) => {
            return Err(ServerFnError::ServerError(
                crate::auth::models::UNAUTHORIZED_SENTINEL.into(),
            ))
        }
        (403, _) => Reply::Failed("You cannot manage roles for this account."),
        (409, _) => Reply::Conflict,
        (400, _) => Reply::Failed("Check scopes and remove duplicate or expired grants."),
        _ => Reply::Failed("Could not confirm roles. Reload before trying again."),
    })
}

#[component]
pub fn RoleEditor(user_id: String, levels: Vec<String>) -> impl IntoView {
    let levels = StoredValue::new(levels);
    let level = RwSignal::new(String::new());
    let saved = RwSignal::new(None::<Assignments>);
    let draft = RwSignal::new(Vec::<Grant>::new());
    let error = RwSignal::new(None::<&'static str>);
    let form_error = RwSignal::new(None::<&'static str>);
    let conflict = RwSignal::new(false);
    let success = RwSignal::new(false);
    let action = crate::components::browser_action(move |next: &Option<Assignments>| {
        let (id, next) = (user_id.clone(), next.clone());
        async move {
            #[cfg(feature = "hydrate")]
            return crate::auth::refresh_client::with_auth_retry(|| request(&id, next.as_ref()))
                .await
                .unwrap_or(Reply::Failed(
                    "Could not confirm roles. Reload before trying again.",
                ));
            #[cfg(not(feature = "hydrate"))]
            {
                let _ = (id, next);
                std::future::pending::<Reply>().await
            }
        }
    });
    Effect::new(move |_| {
        action.dispatch(None);
    });
    Effect::new(move |_| {
        let Some(reply) = action.value().get() else {
            return;
        };
        success.set(matches!(reply, Reply::Saved(_)));
        match reply {
            Reply::Saved(data) | Reply::Loaded(data) => {
                error.set(None);
                form_error.set(None);
                conflict.set(false);
                draft.set(data.grants.clone());
                saved.set(Some(data));
            }
            Reply::Conflict => {
                error.set(None);
                form_error.set(None);
                conflict.set(true);
            }
            Reply::Failed(message) => {
                conflict.set(false);
                error.set(Some(message));
            }
        }
    });

    let role = RwSignal::new(None::<Role>);
    let scoped = RwSignal::new(false);
    let source = RwSignal::new(String::new());
    let expiry = RwSignal::new(String::new());
    let add = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(role) = role.get() else { return };
        let scope = if role == Role::AccessAdministrator {
            Scope::AccessLevel(level.get())
        } else if scoped.get() {
            Scope::Source(source.get())
        } else {
            Scope::Global
        };
        success.set(false);
        match draft.with(|current| new_grant(role, scope, &expiry.get(), current)) {
            Ok(grant) => {
                draft.update(|v| v.push(grant));
                form_error.set(None);
                source.set(String::new());
                expiry.set(String::new());
            }
            Err(msg) => form_error.set(Some(msg)),
        }
    };
    let pending = action.pending();
    let rows = move || {
        saved.with(|s| {
            let saved = s.as_ref().map_or(&[][..], |a| &a.grants[..]);
            draft.with(|d| changes(saved, d))
        })
    };
    let pending_changes = move || {
        rows()
            .iter()
            .filter(|(_, change)| *change != Change::Kept)
            .count()
    };
    let unchanged = move || pending_changes() == 0;
    view! {
        <section class="border-t border-base-200 p-4 space-y-3 text-sm" aria-label="Administrative roles">
            <h4 class="font-medium">"Administrative roles"</h4>
            <p class="text-xs text-base-content/75">"Roles do not change document visibility. Permissions take effect as features adopt them."</p>
            <Show when=move || saved.with(Option::is_some)>
                <fieldset disabled=move || pending.get() || conflict.get() class="space-y-3 min-w-0">
                    <ul class="divide-y divide-base-200">
                        {move || rows().into_iter().map(|(g, change)| {
                            let removed = change == Change::Removed;
                            // An inactive grant can stay after it expires.
                            let expired = !removed && g.role.supports(&g.scope)
                                && g.expires_at.is_some_and(|end| end <= Utc::now());
                            let text = describe(&g);
                            view! {
                                <li class="flex items-center justify-between gap-2 py-2 px-2 -mx-2 rounded"
                                    class=("bg-success/10", change == Change::Added)
                                    class=("bg-error/10", removed)>
                                    <span class="min-w-0 break-words" class=("line-through", removed) class=("text-base-content/60", removed)>
                                        {text}
                                        {expired.then_some(" (expired, remove before saving)")}
                                    </span>
                                    <span class="flex items-center gap-2 shrink-0">
                                        {match change {
                                            Change::Added => Some(view! { <span class="badge badge-success badge-sm">"New"</span> }),
                                            Change::Removed => Some(view! { <span class="badge badge-error badge-sm">"Removed"</span> }),
                                            Change::Kept => None,
                                        }}
                                        <button class="btn btn-ghost btn-xs" on:click=move |_| {
                                            draft.update(|v| toggle_grant(v, &g, removed));
                                            success.set(false);
                                            form_error.set(None);
                                            error.set(None);
                                        }>{if removed { "Undo" } else { "Remove" }}</button>
                                    </span>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                    {move || rows().is_empty().then_some("No roles assigned.")}
                    <form class="flex flex-wrap gap-2 items-end" on:submit=add>
                        <label class="grid gap-1 text-xs min-w-0">"Role"
                            <select class="select select-sm" required on:change=move |ev| {
                                let index = event_target_value(&ev).parse::<usize>().ok();
                                role.set(index.and_then(|i| ROLES.get(i)).map(|r| r.0));
                                scoped.set(false);
                                level.set(String::new());
                            }>
                                <option value="">"Choose role"</option>
                                {ROLES.into_iter().enumerate().map(|(i,(_,name))| view! {
                                    <option value=i.to_string()>{name}</option>
                                }).collect_view()}
                            </select>
                        </label>
                        <Show when=move || role.get() == Some(Role::AccessAdministrator)
                            fallback=move || view! {
                        <label class="grid gap-1 text-xs">"Scope"
                            <select class="select select-sm w-auto"
                                disabled=move || !role.get().is_some_and(|r| r.scope_kinds().contains(&ScopeKind::Source))
                                prop:value=move || if scoped.get() { "source" } else { "global" }
                                on:change=move |ev| scoped.set(event_target_value(&ev) == "source")>
                                <option value="global">"Global"</option>
                                <option value="source">"Source"</option>
                            </select>
                        </label>
                            }>
                            <label class="grid gap-1 text-xs">"Access level"
                                <select class="select select-sm" required prop:value=move || level.get()
                                    on:change=move |ev| level.set(event_target_value(&ev))>
                                    <option value="">"Choose level"</option>
                                    {levels.get_value().into_iter().map(|name| view! {
                                        <option value=name.clone()>{name.clone()}</option>
                                    }).collect_view()}
                                </select>
                            </label>
                        </Show>
                        <Show when=move || scoped.get()>
                            <label class="grid gap-1 text-xs min-w-0">"Source ID"
                                <input class="input input-sm" required bind:value=source />
                            </label>
                        </Show>
                        <label class="grid gap-1 text-xs min-w-0">"Valid through (UTC date, optional)"
                            <input class="input input-sm" type="date"
                                min=Utc::now().date_naive().to_string() bind:value=expiry />
                        </label>
                        <button class="btn btn-sm" type="submit">"Add role"</button>
                    </form>
                    <div class="flex items-center gap-3">
                        <button class="btn btn-primary btn-sm" disabled=unchanged on:click=move |_| {
                            if let Some(mut data) = saved.get() {
                                data.grants = draft.get();
                                action.dispatch(Some(data));
                            }
                        }>"Save roles"</button>
                        {move || match pending_changes() {
                            0 => None,
                            1 => Some("1 unsaved change".to_owned()),
                            n => Some(format!("{n} unsaved changes")),
                        }.map(|text| view! { <span class="badge badge-warning">{text}</span> })}
                    </div>
                </fieldset>
            </Show>
            <div role="status">
                {move || if pending.get() { "Updating roles…" } else if success.get() { "Roles saved." } else { "" }}
            </div>
            {move || form_error.get().or_else(|| error.get()).map(|msg| view! { <p role="alert">{msg}</p> })}
            <Show when=move || conflict.get()>
                <p role="alert">"Roles changed elsewhere. Reload to discard this draft and review the current roles."</p>
            </Show>
            <Show when=move || conflict.get() || error.with(Option::is_some)>
                <button class="btn btn-sm" disabled=pending on:click=move |_| { action.dispatch(None); }>"Reload roles"</button>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_preserves_exact_scopes_and_checks_expiry() {
        assert!(new_grant(Role::AccessAdministrator, Scope::Global, "", &[]).is_err());
        let access = new_grant(
            Role::AccessAdministrator,
            Scope::AccessLevel("infra".into()),
            "",
            &[],
        )
        .unwrap();
        assert!(describe(&access).contains("Access level infra"));
        let source = Scope::Source("alpha".into());
        let grant = new_grant(Role::FeedbackManager, source.clone(), "2099-12-01", &[]).unwrap();
        assert_eq!(
            grant.expires_at.unwrap().to_rfc3339(),
            "2099-12-02T00:00:00+00:00"
        );
        assert!(describe(&grant).ends_with(" · through 2099-12-01 UTC"));
        let mut exact = grant.clone();
        exact.expires_at = Some("2099-12-01T16:36:34Z".parse().unwrap());
        assert!(describe(&exact).ends_with(" · until 2099-12-01 16:36 UTC"));
        let today = Utc::now().date_naive().to_string();
        assert!(new_grant(Role::Auditor, Scope::Global, &today, &[]).is_ok());
        assert!(new_grant(Role::FeedbackManager, source.clone(), "", &[grant]).is_err());
        assert!(new_grant(Role::PlatformOperator, source.clone(), "", &[]).is_err());
        assert!(new_grant(Role::Auditor, source, "", &[]).is_err());
        assert!(new_grant(Role::FeedbackManager, Scope::Source("".into()), "", &[]).is_err());
        assert!(new_grant(Role::Auditor, Scope::Global, "2000-01-01", &[]).is_err());
        assert!(new_grant(Role::Auditor, Scope::Global, "2099-12-01T22:30", &[]).is_err());
    }

    #[test]
    fn unsupported_grants_are_described_as_inactive() {
        let on_alpha = |role| {
            describe(&Grant {
                role,
                scope: Scope::Source("alpha".into()),
                expires_at: None,
            })
        };
        assert_eq!(
            on_alpha(Role::Auditor),
            "Auditor · Inactive grant on source alpha (this role is only global)"
        );
        assert_eq!(
            on_alpha(Role::FeedbackManager),
            "Feedback Manager · Source alpha"
        );
    }

    #[test]
    fn changes_mark_added_and_removed_grants() {
        let grant = |id: &str| Grant {
            role: Role::Auditor,
            scope: Scope::Source(id.into()),
            expires_at: None,
        };
        let saved = [grant("a"), grant("b")];
        let draft = [grant("b"), grant("c")];
        let kinds: Vec<_> = changes(&saved, &draft)
            .into_iter()
            .map(|(_, c)| c)
            .collect();
        assert_eq!(kinds, [Change::Removed, Change::Kept, Change::Added]);
        assert!(changes(&saved, &saved)
            .iter()
            .all(|(_, c)| *c == Change::Kept));
    }

    #[test]
    fn undo_replaces_newer_draft_grant_with_same_role_and_scope() {
        let original = Grant {
            role: Role::Auditor,
            scope: Scope::Global,
            expires_at: None,
        };
        let replacement = Grant {
            role: Role::Auditor,
            scope: Scope::Global,
            expires_at: Some("2099-12-02T00:00:00Z".parse().unwrap()),
        };
        let mut draft = vec![replacement];
        toggle_grant(&mut draft, &original, true);
        assert_eq!(draft, vec![original]);
    }
}
