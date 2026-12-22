use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::auth::{
    authorization::Permission,
    guard::{Authority, PermissionGuard, SourceAccess},
};
#[cfg(feature = "ssr")]
use crate::error::AppError;
#[cfg(feature = "ssr")]
use crate::server::require_any_user;

/// A maintainer as exchanged with the admin UI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintainerDto {
    pub name: Option<String>,
    pub email: Option<String>,
    /// Internal UUID of a linked Lekton user, if any.
    pub lekton_user_id: Option<String>,
}

/// A documentation source with its discovered document count and curated
/// metadata (empty when no metadata has been saved yet).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceInfo {
    pub id: String,
    pub document_count: u64,
    /// `true` once metadata has been saved for this source.
    pub has_metadata: bool,
    pub display_name: Option<String>,
    pub repo_url: Option<String>,
    pub mainline_branch: Option<String>,
    pub description: Option<String>,
    pub maintainers: Vec<MaintainerDto>,
    /// Whether this source is opted into the automated documentation reviewer.
    pub review_enabled: bool,
    /// Active service tokens bound to the source. Only the admin panel asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publishing_tokens: Option<usize>,
}

/// List authorized documentation sources: the union of source ids discovered on
/// documents and any saved metadata records (metadata may outlive its
/// documents). Ordered by id.
#[server(ListSources, "/api")]
pub async fn list_sources() -> Result<Vec<SourceInfo>, ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    if !state.features.sources {
        return Err(ServerFnError::new("Source registry is disabled"));
    }
    let (authority, access) = PermissionGuard::from_state(&state)
        .source_access(&user, Permission::SourcesRead)
        .await
        .map_err(source_error)?;
    async {
        let mut sources = load_sources(
            state.document_repo.as_ref(),
            state.document_source_repo.as_ref(),
            authority,
            &access,
        )
        .await?;
        let active: std::collections::HashSet<String> = state
            .service_token_repo
            .list_all()
            .await?
            .into_iter()
            .filter(|token| token.is_active)
            .map(|token| token.id)
            .collect();
        let bound = state.source_token_repo.list().await?;
        for source in &mut sources {
            source.publishing_tokens = Some(
                bound
                    .iter()
                    .filter(|row| row.source_id == source.id)
                    .flat_map(|row| &row.token_ids)
                    .filter(|id| active.contains(*id))
                    .count(),
            );
        }
        Ok(sources)
    }
    .await
    .map_err(source_error)
}

#[cfg(feature = "ssr")]
pub(super) fn source_error(error: AppError) -> ServerFnError {
    match error {
        AppError::Forbidden(_) | AppError::NotFound(_) => {
            ServerFnError::new("Source unavailable or outside your permissions")
        }
        AppError::BadRequest(message) => crate::server::bad_request(message),
        other => {
            tracing::error!(%other, "Source operation failed");
            ServerFnError::new("Unable to process documentation sources")
        }
    }
}

#[cfg(feature = "ssr")]
pub(super) fn audit_outcome(result: &Result<(), AppError>) -> crate::db::audit_repository::Outcome {
    use crate::db::audit_repository::Outcome;
    match result {
        Ok(()) => Outcome::Applied,
        Err(AppError::Forbidden(_) | AppError::NotFound(_)) => Outcome::Denied,
        Err(AppError::BadRequest(_)) => Outcome::Rejected,
        Err(_) => Outcome::Unknown,
    }
}

/// Web and MCP share discovery, scoped counts and the same contact policy.
#[cfg(feature = "ssr")]
pub(crate) async fn load_sources(
    documents: &dyn crate::db::repository::DocumentRepository,
    metadata: &dyn crate::db::source_repository::DocumentSourceRepository,
    authority: Authority,
    access: &SourceAccess,
) -> Result<Vec<SourceInfo>, AppError> {
    use std::collections::BTreeMap;
    let discovered = documents.list_source_ids(access.ids()).await?;
    let stored = metadata.list(access.ids()).await?;

    // Merge counts and metadata by id (BTreeMap keeps the output id-sorted).
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for entry in discovered {
        counts.insert(entry.source_id, entry.document_count);
    }

    let mut meta: BTreeMap<String, crate::db::source_models::DocumentSource> = BTreeMap::new();
    for source in stored {
        meta.insert(source.id.clone(), source);
    }

    let ids: std::collections::BTreeSet<String> =
        counts.keys().chain(meta.keys()).cloned().collect();

    let sources = ids
        .into_iter()
        .map(|id| {
            let document_count = counts.get(&id).copied().unwrap_or(0);
            match meta.remove(&id) {
                Some(m) => SourceInfo {
                    id,
                    document_count,
                    has_metadata: true,
                    display_name: m.display_name,
                    repo_url: m.repo_url,
                    mainline_branch: m.mainline_branch,
                    description: m.description,
                    maintainers: m
                        .maintainers
                        .into_iter()
                        .filter(|mt| {
                            authority == Authority::Administrator || mt.lekton_user_id.is_none()
                        })
                        .map(|mt| MaintainerDto {
                            name: mt.name,
                            email: mt.email,
                            lekton_user_id: mt.lekton_user_id,
                        })
                        .collect(),
                    review_enabled: m.review_enabled,
                    publishing_tokens: None,
                },
                None => SourceInfo {
                    id,
                    document_count,
                    has_metadata: false,
                    display_name: None,
                    repo_url: None,
                    mainline_branch: None,
                    description: None,
                    maintainers: vec![],
                    review_enabled: false,
                    publishing_tokens: None,
                },
            }
        })
        .collect();

    Ok(sources)
}

/// Create or update the metadata for a source id.
#[server(SaveSource, "/api")]
pub async fn save_source(
    id: String,
    display_name: Option<String>,
    repo_url: Option<String>,
    mainline_branch: Option<String>,
    description: Option<String>,
    #[server(default)] maintainers: Vec<MaintainerDto>,
    review_enabled: bool,
) -> Result<(), ServerFnError> {
    write_source(
        id,
        SourceEdit::Save {
            display_name,
            description,
            maintainers,
            settings: Some(AdminSettings {
                repo_url,
                mainline_branch,
                review_enabled,
            }),
        },
    )
    .await
}

/// Delegated edits cannot supply repository settings or remove account links.
#[server(SaveSourceDetails, "/api")]
pub async fn save_source_details(
    id: String,
    display_name: Option<String>,
    description: Option<String>,
    #[server(default)] maintainers: Vec<MaintainerDto>,
) -> Result<(), ServerFnError> {
    write_source(
        id,
        SourceEdit::Save {
            display_name,
            description,
            maintainers,
            settings: None,
        },
    )
    .await
}

/// Remove metadata only. Documents and release aliases are unaffected.
#[server(DeleteSource, "/api")]
pub async fn delete_source(id: String) -> Result<(), ServerFnError> {
    write_source(id, SourceEdit::Delete).await
}

#[cfg(feature = "ssr")]
struct AdminSettings {
    repo_url: Option<String>,
    mainline_branch: Option<String>,
    review_enabled: bool,
}

#[cfg(feature = "ssr")]
enum SourceEdit {
    Save {
        display_name: Option<String>,
        description: Option<String>,
        maintainers: Vec<MaintainerDto>,
        settings: Option<AdminSettings>,
    },
    Delete,
}

#[cfg(feature = "ssr")]
fn clean_contacts(
    rows: Vec<MaintainerDto>,
    allow_links: bool,
) -> Result<Vec<crate::db::source_models::Maintainer>, AppError> {
    use crate::db::source_models::Maintainer;
    let mut cleaned = Vec::new();
    for row in rows {
        let contact = Maintainer {
            name: blank_to_none(row.name),
            email: blank_to_none(row.email),
            lekton_user_id: blank_to_none(row.lekton_user_id),
        };
        if !allow_links && contact.lekton_user_id.is_some() {
            return Err(AppError::Forbidden(
                "Linked users require administrator access".into(),
            ));
        }
        if contact == Maintainer::default() {
            continue;
        }
        if !contact.is_valid() {
            return Err(AppError::BadRequest(
                "Each maintainer needs an email or a linked Lekton user".into(),
            ));
        }
        cleaned.push(contact);
    }
    Ok(cleaned)
}

#[cfg(feature = "ssr")]
async fn write_source(id: String, edit: SourceEdit) -> Result<(), ServerFnError> {
    use crate::api::source_audit::SourceAudit;
    use crate::auth::authorization::Scope;
    use crate::db::audit_repository::SourceOperation;
    use crate::db::source_models::DocumentSource;

    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    let operation = match edit {
        SourceEdit::Save { .. } => SourceOperation::Save,
        SourceEdit::Delete => SourceOperation::Delete,
    };
    let mut audit = SourceAudit::new(state.audit_repo.as_ref(), &user.user_id, operation);
    let result = async {
        let unavailable = || AppError::Forbidden("Source unavailable".into());
        if !state.features.sources || !Scope::Source(id.clone()).is_well_formed() {
            return Err(unavailable());
        }
        let (authority, access) = PermissionGuard::from_state(&state)
            .source_access(&user, Permission::SourcesManage)
            .await?;
        let delegated_edit = matches!(edit, SourceEdit::Save { settings: None, .. });
        if !delegated_edit && authority != Authority::Administrator {
            return Err(unavailable());
        }
        let repo = state.document_source_repo.as_ref();
        // A grant does not create a registry entry. Resolve its target from
        // saved metadata or an exact source discovered during ingestion.
        if !access.allows(&Scope::Source(id.clone())) {
            return Err(unavailable());
        }
        let stored = repo.find_by_id(&id).await?;
        let discovered_without_metadata = stored.is_none() && delegated_edit;
        let target = match stored {
            Some(row) => row.id,
            None if matches!(edit, SourceEdit::Delete) => return Err(unavailable()),
            // Full saves are admin-only and can register a source before ingestion.
            None if !delegated_edit => id.clone(),
            None => {
                state
                    .document_repo
                    .list_source_ids(Some(std::slice::from_ref(&id)))
                    .await?
                    .into_iter()
                    .find(|row| row.source_id == id)
                    .ok_or_else(unavailable)?
                    .source_id
            }
        };
        if target != id {
            return Err(unavailable());
        }
        audit.target(&target);
        match edit {
            SourceEdit::Delete => {
                audit.request().await?;
                repo.delete(&target).await
            }
            SourceEdit::Save {
                display_name,
                description,
                maintainers,
                settings,
            } => {
                let maintainers = clean_contacts(maintainers, settings.is_some())?;
                let display_name = blank_to_none(display_name);
                let description = blank_to_none(description);
                audit.request().await?;
                if let Some(settings) = settings {
                    let now = chrono::Utc::now();
                    repo.upsert(DocumentSource {
                        id: target,
                        display_name,
                        description,
                        maintainers,
                        repo_url: blank_to_none(settings.repo_url),
                        mainline_branch: blank_to_none(settings.mainline_branch),
                        review_enabled: settings.review_enabled,
                        created_at: now,
                        updated_at: now,
                    })
                    .await
                } else {
                    repo.save_details(
                        &target,
                        display_name,
                        description,
                        maintainers,
                        discovered_without_metadata,
                    )
                    .await
                }
            }
        }
    }
    .await;
    audit.finish(audit_outcome(&result)).await;
    result.map_err(source_error)
}

/// Trim a string and collapse the empty result to `None`.
#[cfg(feature = "ssr")]
fn blank_to_none(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;
    #[test]
    fn delegated_contacts_cannot_link_users() {
        let linked = MaintainerDto {
            lekton_user_id: Some("user".into()),
            ..Default::default()
        };
        assert!(matches!(
            clean_contacts(vec![linked.clone()], false),
            Err(AppError::Forbidden(_))
        ));
        assert_eq!(clean_contacts(vec![linked], true).unwrap().len(), 1);
        assert!(clean_contacts(vec![MaintainerDto::default()], false)
            .unwrap()
            .is_empty());
        assert!(clean_contacts(
            vec![MaintainerDto {
                name: Some("team".into()),
                ..Default::default()
            }],
            false
        )
        .is_err());
    }
}
