use crate::auth::refresh_client::with_auth_retry;
use crate::db::audit_repository::{
    AuditDetails, AuditFilter, AuditKind, AuditRecord, CatalogChange, CatalogOperation,
    ContentOperation, CredentialKind, CredentialOperation, FeedbackAction, Outcome, Publication,
    PublicationOperation, SourceOperation,
};
use crate::db::auth_models::UserAccess;
use crate::db::role_repository::Assignments;
use crate::server::audit::{list_audit, AuditLog};
use leptos::prelude::*;
use std::collections::HashMap;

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

fn access(title: &'static str, data: UserAccess) -> impl IntoView {
    let levels = if data.assigned_access_levels.is_empty() {
        "No assigned levels".into()
    } else {
        data.assigned_access_levels.join(", ")
    };
    view! {
        <div class="min-w-0">
            <h4 class="font-medium">{title}</h4>
            <p class="break-all">{levels}</p>
            <dl class="mt-2">
                {[
                    ("Write published documents", data.can_write),
                    ("Read drafts", data.can_read_draft),
                    ("Write drafts", data.can_write_draft),
                ].into_iter().map(|(label, enabled)| view! {
                    <div class="flex flex-wrap gap-x-2">
                        <dt>{label}</dt>
                        <dd class="font-medium">{if enabled { "Yes" } else { "No" }}</dd>
                    </div>
                }).collect_view()}
            </dl>
        </div>
    }
}

fn parents(title: &'static str, levels: Option<Vec<String>>) -> impl IntoView {
    let value = match levels {
        None => "Level absent".into(),
        Some(names) if names.is_empty() => "No inherited levels".into(),
        Some(names) => format!("Inherits from {}", names.join(", ")),
    };
    view! {
        <div class="min-w-0">
            <h4 class="font-medium">{title}</h4>
            <p class="break-all">{value}</p>
        </div>
    }
}

fn catalog(change: CatalogChange) -> impl IntoView {
    let metadata = match (change.label_changed, change.description_changed) {
        (true, true) => Some("Changes to label and description"),
        (true, false) => Some("Change to label"),
        (false, true) => Some("Change to description"),
        (false, false) => None,
    };
    view! {
        {parents("Before", change.before)}
        {parents("Proposed", change.after)}
        {metadata.map(|label| view! {
            <p class="sm:col-span-2">{label}". Text values are omitted from the log."</p>
        })}
    }
}

fn publication_entry(publication: Publication) -> (&'static str, String) {
    use PublicationOperation::*;
    let source = || {
        let mut target = publication.source_id.map_or_else(
            || "No source ID recorded".into(),
            |id| format!("Source {id}"),
        );
        if let Some(release) = publication.release {
            target.push_str(&format!(" · Release {release}"));
        }
        if let (Some(job), Some(attempt)) = (publication.job_id, publication.attempt) {
            target.push_str(&format!(" · Job {job} · Attempt {attempt}"));
        }
        target
    };
    let (label, mut target) = match &publication.operation {
        Ingest => ("Ingest document", source()),
        Sync => ("Sync documents", source()),
        FinalizeRelease => ("Finalize release", source()),
        PromoteRelease => ("Promote release", source()),
        IngestSchema { name, version } => {
            let mut target = name.as_ref().map_or_else(
                || "No schema name recorded".into(),
                |name| format!("Schema {name}"),
            );
            if let Some(version) = version {
                target.push_str(&format!(" · Version {version}"));
            }
            ("Ingest schema", target)
        }
        IngestPrompt { slug } => (
            "Ingest prompt",
            slug.as_ref().map_or_else(
                || "No prompt slug recorded".into(),
                |slug| format!("Prompt {slug}"),
            ),
        ),
        SyncSchemas => ("Sync schemas", "All schemas in the token's scopes".into()),
        SyncPrompts => ("Sync prompts", "All prompts in the token's scopes".into()),
    };
    if let Some(counts) = publication.counts {
        match publication.operation {
            Ingest | IngestSchema { .. } | IngestPrompt { .. } => {
                target.push_str(&format!(
                    " · {} saved · {} unchanged",
                    counts.saved, counts.unchanged
                ));
                if counts.indexed == Some(false) {
                    target.push_str(" · Indexing incomplete");
                }
            }
            Sync | SyncSchemas | SyncPrompts => target.push_str(&format!(
                " · {} pending upload · {} unchanged · {} of {} candidates archived",
                counts.pending_upload, counts.unchanged, counts.archived, counts.archive_candidates
            )),
            FinalizeRelease | PromoteRelease => {}
        }
    }
    (label, target)
}

/// Names of the archived items, and how many more the event does not list.
fn archived_names(details: &AuditDetails) -> Option<(Vec<String>, usize)> {
    let AuditDetails::Publication { publication } = details else {
        return None;
    };
    let counts = publication.counts.as_ref()?;
    let names = counts.archived_names.clone();
    let others = counts.archived.saturating_sub(names.len());
    (!names.is_empty()).then_some((names, others))
}

fn entry(
    event: AuditRecord,
    people: &HashMap<String, String>,
    inspect: impl Fn(String) + 'static,
) -> impl IntoView {
    let person = |id: String| people.get(&id).cloned().unwrap_or(id);
    let (outcome, badge) = match event.outcome {
        Outcome::Denied => ("Denied", "badge-error"),
        Outcome::Rejected => ("Rejected", "badge-error"),
        Outcome::Requested => ("Requested", "badge-outline"),
        Outcome::Applied => ("Applied", "badge-success"),
        Outcome::Conflict => ("Conflict", "badge-warning"),
        Outcome::Unknown => ("Unknown outcome", "badge-warning"),
    };
    let archived = archived_names(&event.details);
    let (action, target, proposal) = match event.details {
        AuditDetails::Roles {
            target_user_id,
            change,
        } => (
            "Role assignment",
            format!("User {}", person(target_user_id)),
            change.map(|c| {
                view! {
                    {grants("Before", c.before)}
                    {grants("Proposed", c.after)}
                }
                .into_any()
            }),
        ),
        AuditDetails::UserAccess {
            target_user_id,
            change,
        } => (
            "User access",
            format!("User {}", person(target_user_id)),
            change.map(|c| {
                view! {
                    {access("Before", c.before)}
                    {access("Proposed", c.after)}
                }
                .into_any()
            }),
        ),
        AuditDetails::Catalog {
            target_level,
            operation,
            change,
        } => (
            match operation {
                CatalogOperation::Create => "Create access level",
                CatalogOperation::Update => "Update access level",
                CatalogOperation::Delete => "Delete access level",
            },
            format!("Level {target_level}"),
            change.map(|c| catalog(c).into_any()),
        ),
        AuditDetails::Source {
            operation,
            source_id,
            token_id,
        } => (
            match operation {
                SourceOperation::Save => "Save source metadata",
                SourceOperation::Delete => "Delete source metadata",
                SourceOperation::AddToken => "Let token publish source",
                SourceOperation::RemoveToken => "Stop token publishing source",
            },
            source_id.map_or_else(
                || "No source ID recorded".into(),
                |id| match token_id {
                    Some(token) => format!("Source {id} · token {token}"),
                    None => format!("Source {id}"),
                },
            ),
            None,
        ),
        AuditDetails::Credential {
            operation,
            credential_id,
            credential_kind,
            target_user_id,
        } => {
            let kind = match credential_kind {
                Some(CredentialKind::Pat) => "Personal token",
                Some(CredentialKind::Machine) => "Machine token",
                Some(CredentialKind::Service) => "Service token",
                None => "Token",
            };
            let target = match credential_id {
                Some(id) => format!("{kind} {id}"),
                None => format!("{kind} · no ID recorded"),
            };
            let target = match target_user_id {
                Some(owner) => format!("{target} · Owner {}", person(owner)),
                None => target,
            };
            (
                match operation {
                    CredentialOperation::Create => "Create token",
                    CredentialOperation::Activate => "Activate token",
                    CredentialOperation::Deactivate => "Deactivate token",
                    CredentialOperation::Delete => "Delete token",
                    CredentialOperation::Limit => "Limit token",
                },
                target,
                None,
            )
        }
        AuditDetails::Content {
            operation,
            slug,
            access_level,
        } => (
            match operation {
                Some(ContentOperation::Create) => "Create page",
                Some(ContentOperation::Update) => "Edit page",
                None => "Save page",
            },
            page_target(slug, access_level),
            None,
        ),
        AuditDetails::Archive { slug, access_level } => {
            ("Archive page", page_target(slug, access_level), None)
        }
        AuditDetails::Publication { publication } => {
            let (label, target) = publication_entry(publication);
            (label, target, None)
        }
        AuditDetails::Feedback {
            action,
            feedback_id,
            delivery_id,
            affected,
        } => {
            let label = match action {
                FeedbackAction::Resolve => "Resolve feedback",
                FeedbackAction::Duplicate => "Mark feedback as duplicate",
                FeedbackAction::CompleteDelivery => "Complete feedback delivery",
                FeedbackAction::Claim => "Claim feedback",
                FeedbackAction::AddDelivery => "Add feedback delivery",
                FeedbackAction::LinkDelivery => "Link feedback delivery",
                FeedbackAction::CancelDelivery => "Cancel feedback delivery",
                FeedbackAction::Submit => "Submit feedback",
                FeedbackAction::ReopenStale => "Reopen stale feedback",
                FeedbackAction::SyncDelivery => "Sync feedback delivery",
            };
            let count = affected.filter(|_| event.outcome == Outcome::Applied);
            let target = match (feedback_id, count) {
                (Some(id), Some(n)) => format!("Feedback {id} · {n} affected"),
                (Some(id), None) => format!("Feedback {id}"),
                (None, Some(n)) => format!("{n} affected"),
                (None, None) => "No feedback ID recorded".into(),
            };
            let target = match delivery_id {
                Some(id) => format!("{target} · Delivery {id}"),
                None => target,
            };
            (label, target, None)
        }
    };
    let id = event.request_id.clone();
    let actor_id = event.actor_id.clone();
    let actor = person(event.actor_id);
    view! {
        <li class="py-4 space-y-2 text-sm min-w-0">
            <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
                <strong>{action}</strong>
                <span class=format!("badge badge-sm {badge}")>{outcome}</span>
                <time class="tabular-nums text-xs sm:ml-auto" datetime=event.timestamp.to_rfc3339()>
                    {event.timestamp.format("%Y-%m-%d %H:%M:%S%.3f UTC").to_string()}
                </time>
                <span class="uppercase text-xs">{event.channel}</span>
            </div>
            <div class="grid sm:grid-cols-2 gap-2">
                <p class="wrap-anywhere" title=actor_id>"Actor "{actor}</p>
                <p class="wrap-anywhere">{target}</p>
            </div>
            <button type="button" class="link link-primary break-all text-left text-xs"
                on:click=move |_| inspect(id.clone())>"Request "{event.request_id}</button>
            {proposal.map(|body| view! {
                <details prop:open=false>
                    <summary class="cursor-pointer font-medium">"Review proposed changes"</summary>
                    <div class="grid sm:grid-cols-2 gap-3 p-3 mt-2 rounded-lg bg-base-200/60">
                        {body}
                    </div>
                </details>
            })}
            {archived.map(|(names, others)| view! {
                <details prop:open=false>
                    <summary class="cursor-pointer font-medium">"Show archived items"</summary>
                    <ul class="p-3 mt-2 rounded-lg bg-base-200/60">
                        {names.into_iter().map(|name| view! { <li class="break-all">{name}</li> }).collect_view()}
                        {(others > 0).then(|| view! { <li>{format!("and {others} more")}</li> })}
                    </ul>
                </details>
            })}
        </li>
    }
}

#[component]
pub fn AuditHistory() -> impl IntoView {
    let actor = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let request = RwSignal::new(String::new());
    let filters = RwSignal::new(AuditFilter::default());
    let cursors = RwSignal::new(Vec::<String>::new());
    let kind = move || filters.with(|f| f.kind);
    let page = LocalResource::new(move || {
        let f = filters.get();
        let before = cursors.with(|v| v.last().cloned());
        async move {
            with_auth_retry(|| {
                list_audit(
                    f.kind,
                    f.actor_id.clone(),
                    f.target_user_id.clone(),
                    f.target_level.clone(),
                    f.request_id.clone(),
                    before.clone(),
                )
            })
            .await
        }
    });
    let apply = move |selected| {
        let value = |s: RwSignal<String>| Some(s.get_untracked()).filter(|v| !v.is_empty());
        let catalog = selected == Some(AuditKind::Catalog);
        let hide_target = matches!(
            selected,
            Some(AuditKind::Feedback | AuditKind::Source | AuditKind::Publication)
        );
        if hide_target
            || catalog != (filters.with_untracked(|f| f.kind) == Some(AuditKind::Catalog))
        {
            target.set(String::new());
        }
        cursors.set(Vec::new());
        filters.set(AuditFilter {
            kind: selected,
            actor_id: value(actor),
            target_user_id: if catalog || hide_target {
                None
            } else {
                value(target)
            },
            target_level: if catalog { value(target) } else { None },
            request_id: value(request),
        });
    };
    // A single request can create a level and grant a role, or revoke several
    // roles on deletion. Clear all other restrictions to show the full request.
    let inspect = move |id| {
        actor.set(String::new());
        target.set(String::new());
        request.set(id);
        apply(None);
    };
    view! {
        <div class="min-w-0 space-y-4">
            <div role="group" aria-label="Activity type" class="flex flex-wrap gap-2">
                {[
                    (None, "All activity"),
                    (Some(AuditKind::Roles), "Roles"),
                    (Some(AuditKind::UserAccess), "User access"),
                    (Some(AuditKind::Catalog), "Access levels"),
                    (Some(AuditKind::Feedback), "Feedback"),
                    (Some(AuditKind::Source), "Sources"),
                    (Some(AuditKind::Credential), "Credentials"),
                    (Some(AuditKind::Content), "Pages"),
                    (Some(AuditKind::Publication), "CI publications"),
                ].into_iter().map(|(value, label)| view! {
                    <button type="button" class="btn btn-sm"
                        class:btn-primary=move || kind() == value
                        class:btn-ghost=move || kind() != value
                        aria-pressed=move || (kind() == value).to_string()
                        on:click=move |_| apply(value)>{label}</button>
                }).collect_view()}
            </div>
            <form class="grid sm:grid-cols-2 lg:grid-cols-[1fr_1fr_1fr_auto] items-end gap-3"
                on:submit=move |ev| {
                    ev.prevent_default();
                    apply(filters.with_untracked(|f| f.kind));
                }>
                <label class="grid gap-1 min-w-0 text-sm">"Actor (email or ID)"
                    <input class="input input-sm w-full" bind:value=actor />
                </label>
                <label class="grid gap-1 min-w-0 text-sm">
                    {move || if kind() == Some(AuditKind::Catalog) { "Level name" } else { "Target user (email or ID)" }}
                    <input class="input input-sm w-full" bind:value=target
                        disabled=move || matches!(kind(), Some(AuditKind::Feedback | AuditKind::Source | AuditKind::Publication)) />
                </label>
                <label class="grid gap-1 min-w-0 text-sm">"Request ID"
                    <input class="input input-sm w-full" bind:value=request />
                </label>
                <div class="flex gap-2">
                    <button type="submit" class="btn btn-primary btn-sm">"Search"</button>
                    <button type="button" class="btn btn-ghost btn-sm" on:click=move |_| inspect(String::new())>"Reset"</button>
                </div>
            </form>
        </div>
        <Suspense fallback=|| view! { <p role="status">"Loading audit log…"</p> }>
            {move || page.get().map(|result| match result {
                Err(_) => view! {
                    <p role="alert">"Could not load the audit log. Check your access and search again."</p>
                }.into_any(),
                Ok(data) => {
                    let AuditLog { page: data, people } = data;
                    let next = data.next;
                    let last = next.is_none();
                    view! {
                        <div class="min-w-0">
                            {data.events.is_empty().then(|| view! { <p role="status">"No matching audit events."</p> })}
                            <ol aria-label="Audit events" class="divide-y divide-base-300">
                                {data.events.into_iter().map(|event| entry(event, &people, inspect)).collect_view()}
                            </ol>
                            <nav aria-label="Audit pages" class="flex items-center justify-between gap-2 pt-3">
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

fn page_target(slug: Option<String>, level: Option<String>) -> String {
    match (slug, level) {
        (Some(slug), Some(level)) => format!("Page {slug} · Level {level}"),
        (Some(slug), None) => format!("Page {slug}"),
        _ => "No page recorded".into(),
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;
    use crate::auth::authorization::{Grant, Role, Scope};
    use crate::db::audit_repository::{RoleChange, UserAccessChange};

    fn render(details: AuditDetails, outcome: Outcome) -> String {
        entry(
            AuditRecord {
                timestamp: chrono::Utc::now(),
                request_id: "request-42".into(),
                actor_id: "admin".into(),
                channel: "rest".into(),
                outcome,
                details,
            },
            &HashMap::from([("alice".into(), "Alice Doe (alice@example.com)".into())]),
            |_| {},
        )
        .to_html()
    }

    #[test]
    fn ci_publications_show_only_the_relevant_target_and_result() {
        use PublicationOperation::*;
        for (operation, label, target) in [
            (
                FinalizeRelease,
                "Finalize release",
                "Source billing · Release v1",
            ),
            (
                PromoteRelease,
                "Promote release",
                "Source billing · Release v1",
            ),
            (
                IngestSchema {
                    name: Some("ops/api".into()),
                    version: Some("2".into()),
                },
                "Ingest schema",
                "Schema ops/api · Version 2",
            ),
            (
                IngestPrompt {
                    slug: Some("ops/help".into()),
                },
                "Ingest prompt",
                "Prompt ops/help",
            ),
        ] {
            let release = matches!(operation, FinalizeRelease | PromoteRelease);
            let details = AuditDetails::Publication {
                publication: Publication {
                    operation,
                    source_id: release.then(|| "billing".into()),
                    release: release.then(|| "v1".into()),
                    job_id: None,
                    attempt: None,
                    counts: (!release)
                        .then(|| crate::db::audit_repository::PublicationCounts::ingested(false)),
                },
            };
            let html = render(details, Outcome::Applied);
            for text in [label, target, "Applied"] {
                assert!(html.contains(text), "{html}");
            }
            assert_eq!(html.contains("0 saved · 1 unchanged"), !release);
            assert!(!html.contains("No source ID"));
        }
    }

    #[test]
    fn syncs_list_what_they_archived() {
        use crate::db::audit_repository::PublicationCounts;
        for (operation, label) in [
            (PublicationOperation::SyncSchemas, "Sync schemas"),
            (PublicationOperation::SyncPrompts, "Sync prompts"),
            (PublicationOperation::Sync, "Sync documents"),
        ] {
            let sync = |archived, archived_names| {
                let details = AuditDetails::Publication {
                    publication: Publication {
                        operation: operation.clone(),
                        source_id: None,
                        release: None,
                        job_id: None,
                        attempt: None,
                        counts: Some(PublicationCounts {
                            archived,
                            archive_candidates: 3,
                            archived_names,
                            ..Default::default()
                        }),
                    },
                };
                render(details, Outcome::Applied)
            };
            let html = sync(3, vec!["ops/old".into(), "ops/older".into()]);
            for text in [
                label,
                "3 of 3 candidates archived",
                "Show archived items",
                "ops/old",
                "ops/older",
                "and 1 more",
            ] {
                assert!(html.contains(text), "{html}");
            }
            assert!(!sync(1, vec!["ops/old".into()]).contains(" more"));
            assert!(!sync(0, vec![]).contains("<details"));
        }
    }

    #[test]
    fn feedback_requests_and_refusals_do_not_claim_an_applied_change() {
        let details = AuditDetails::Feedback {
            action: FeedbackAction::CompleteDelivery,
            feedback_id: Some("fb-42".into()),
            delivery_id: Some("lkd_42".into()),
            affected: Some(1),
        };
        for (outcome, badge) in [
            (Outcome::Requested, "Requested"),
            (Outcome::Denied, "Denied"),
        ] {
            let html = render(details.clone(), outcome);
            for label in [
                "Complete feedback delivery",
                "Feedback fb-42",
                "Delivery lkd_42",
                badge,
                "request-42",
            ] {
                assert!(html.contains(label), "{html}");
            }
            assert!(!html.contains("Applied"));
            assert!(!html.contains("affected"));
            assert!(!html.contains("<details"));
        }
        let html = render(details, Outcome::Applied);
        assert!(html.contains("Applied"));
        assert!(html.contains("Feedback fb-42 · 1 affected"));
    }

    #[test]
    fn bulk_feedback_shows_applied_counts_including_zero_without_an_id() {
        for count in [0, 3] {
            let html = render(
                AuditDetails::Feedback {
                    action: FeedbackAction::ReopenStale,
                    feedback_id: None,
                    delivery_id: None,
                    affected: Some(count),
                },
                Outcome::Applied,
            );
            assert!(html.contains("Reopen stale feedback"));
            assert!(html.contains(&format!("{count} affected")));
        }
    }

    #[test]
    fn credential_events_show_kind_id_and_owner_only() {
        let html = render(
            AuditDetails::Credential {
                operation: CredentialOperation::Deactivate,
                credential_id: Some("tok-7".into()),
                credential_kind: Some(CredentialKind::Pat),
                target_user_id: Some("alice".into()),
            },
            Outcome::Applied,
        );
        for text in [
            "Deactivate token",
            "Personal token tok-7 · Owner Alice Doe (alice@example.com)",
            "Actor <!>admin",
            "Applied",
        ] {
            assert!(html.contains(text), "{html}");
        }
        assert!(!html.contains("<details"));
        let html = render(
            AuditDetails::Credential {
                operation: CredentialOperation::Create,
                credential_id: None,
                credential_kind: None,
                target_user_id: None,
            },
            Outcome::Denied,
        );
        assert!(html.contains("Create token"));
        assert!(html.contains("Token · no ID recorded"));
        assert!(html.contains("Denied"));
    }

    #[test]
    fn source_events_show_operation_and_id_only() {
        let html = render(
            AuditDetails::Source {
                operation: SourceOperation::Save,
                source_id: Some("alpha".into()),
                token_id: None,
            },
            Outcome::Applied,
        );
        for text in [
            "Save source metadata",
            "Source alpha",
            "Applied",
            "request-42",
        ] {
            assert!(html.contains(text), "{html}");
        }
        assert!(!html.contains("<details"));
        let html = render(
            AuditDetails::Source {
                operation: SourceOperation::Delete,
                source_id: None,
                token_id: None,
            },
            Outcome::Denied,
        );
        assert!(html.contains("Delete source metadata"));
        assert!(html.contains("No source ID recorded"));
        let html = render(
            AuditDetails::Source {
                operation: SourceOperation::AddToken,
                source_id: Some("alpha".into()),
                token_id: Some("ci-1".into()),
            },
            Outcome::Applied,
        );
        assert!(html.contains("Let token publish source"));
        assert!(html.contains("Source alpha · token ci-1"));
    }

    #[test]
    fn intent_is_rendered_as_a_proposal_with_both_revisions() {
        let html = render(
            AuditDetails::Roles {
                target_user_id: "staff".into(),
                change: Some(RoleChange {
                    before: Assignments::default(),
                    after: Assignments {
                        revision: 1,
                        grants: vec![Grant {
                            role: Role::FeedbackManager,
                            scope: Scope::Source("alpha".into()),
                            expires_at: None,
                        }],
                    },
                }),
            },
            Outcome::Requested,
        );
        for label in [
            "Requested",
            "request-42",
            "Before · revision 0",
            "Proposed · revision 1",
            "Feedback Manager · Source alpha",
        ] {
            assert!(html.contains(label), "{html}");
        }
        assert!(!html.contains("Applied"));
    }

    #[test]
    fn user_changes_show_levels_and_flags_but_denials_have_no_proposal() {
        let before = UserAccess {
            assigned_access_levels: vec![],
            can_write: false,
            can_read_draft: false,
            can_write_draft: false,
        };
        let after = UserAccess {
            assigned_access_levels: vec!["infra-docs".into()],
            can_read_draft: true,
            ..before.clone()
        };
        let user = |change| AuditDetails::UserAccess {
            target_user_id: "staff".into(),
            change,
        };
        let html = render(
            user(Some(UserAccessChange { before, after })),
            Outcome::Requested,
        );
        for text in [
            "User access",
            "User staff",
            "No assigned levels",
            "infra-docs",
            "Read drafts",
            "Write drafts",
            "Write published documents",
            "Yes",
            "No",
        ] {
            assert!(html.contains(text), "{html}");
        }
        let denied = render(user(None), Outcome::Denied);
        assert!(denied.contains("Denied"));
        assert!(!denied.contains("<details"));
    }

    #[test]
    fn catalog_distinguishes_absent_levels_from_empty_parent_lists() {
        let html = render(
            AuditDetails::Catalog {
                target_level: "cloud".into(),
                operation: CatalogOperation::Update,
                change: Some(CatalogChange {
                    before: Some(vec![]),
                    after: Some(vec!["infra".into()]),
                    label_changed: true,
                    description_changed: false,
                }),
            },
            Outcome::Requested,
        );
        for text in [
            "Update access level",
            "Level cloud",
            "No inherited levels",
            "Inherits from infra",
            "Change to label",
        ] {
            assert!(html.contains(text), "{html}");
        }
        assert!(!html.contains("Level absent"));
        assert!(parents("Proposed", None).to_html().contains("Level absent"));
    }
}
