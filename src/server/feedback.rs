use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::server::{require_admin_user, require_any_user};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeedbackInfo {
    pub message_id: String,
    pub session_id: String,
    pub rating: String,
    pub comment: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeedbackListResult {
    pub items: Vec<FeedbackInfo>,
    pub total: u64,
    pub page: u64,
    pub per_page: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentationFeedbackAdminItem {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub summary: String,
    pub related_resources: Vec<String>,
    pub search_queries: Vec<String>,
    pub created_by: String,
    pub created_at: String,
    pub duplicate_of: Option<String>,
    pub resolution_note: Option<String>,
    pub related_feedback_ids: Vec<String>,
    pub user_goal: Option<String>,
    pub missing_information: Option<String>,
    pub impact: Option<String>,
    pub suggested_target_resource: Option<String>,
    pub target_resource_uri: Option<String>,
    pub problem_summary: Option<String>,
    pub proposal: Option<String>,
    pub supporting_resources: Vec<String>,
    pub expected_benefit: Option<String>,
    pub claimed_by: Option<String>,
    pub claimed_at: Option<String>,
    pub deliveries: Vec<DocumentationDeliveryItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentationDeliveryItem {
    pub id: String,
    pub source_id: String,
    pub status: String,
    pub pull_request_url: Option<String>,
    /// Token name or user id, once completed.
    pub completed_by: Option<String>,
    pub completed_at: Option<String>,
    pub completion_note: Option<String>,
}

/// A feedback item as offered in the "Duplicate of" picker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DocumentationFeedbackChoice {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentationFeedbackAdminListResult {
    pub items: Vec<DocumentationFeedbackAdminItem>,
    pub total: u64,
    pub page: u64,
    pub per_page: u64,
}

#[cfg(feature = "ssr")]
fn map_documentation_feedback_item(
    item: crate::db::documentation_feedback_models::DocumentationFeedback,
) -> DocumentationFeedbackAdminItem {
    DocumentationFeedbackAdminItem {
        id: item.id,
        kind: item.kind.as_str().to_string(),
        status: item.status.as_str().to_string(),
        title: item.title,
        summary: item.summary,
        related_resources: item.related_resources,
        search_queries: item.search_queries,
        created_by: item.created_by,
        created_at: item.created_at.format("%Y-%m-%d %H:%M").to_string(),
        duplicate_of: item.duplicate_of,
        resolution_note: item.resolution_note,
        related_feedback_ids: item.related_feedback_ids,
        user_goal: item.user_goal,
        missing_information: item.missing_information,
        impact: item.impact,
        suggested_target_resource: item.suggested_target_resource,
        target_resource_uri: item.target_resource_uri,
        problem_summary: item.problem_summary,
        proposal: item.proposal,
        supporting_resources: item.supporting_resources,
        expected_benefit: item.expected_benefit,
        claimed_by: item.claimed_by,
        claimed_at: item
            .claimed_at
            .map(|d| d.format("%Y-%m-%d %H:%M").to_string()),
        deliveries: item
            .deliveries
            .into_iter()
            .map(|d| {
                let completion = d.completion;
                DocumentationDeliveryItem {
                    id: d.id,
                    source_id: d.source_id,
                    status: d.status.as_str().to_string(),
                    pull_request_url: d.pull_request_url,
                    completed_by: completion.as_ref().map(|c| c.completed_by.clone()),
                    completed_at: completion
                        .as_ref()
                        .map(|c| c.completed_at.format("%Y-%m-%d %H:%M").to_string()),
                    completion_note: completion.and_then(|c| c.note),
                }
            })
            .collect(),
    }
}

#[server(ListUserFeedback, "/api")]
pub async fn list_user_feedback(
    page: u64,
    per_page: u64,
) -> Result<FeedbackListResult, ServerFnError> {
    use crate::db::chat_models::FeedbackRating;
    use crate::db::feedback_repository::FeedbackListParams;

    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;

    let fb_repo = state
        .feedback_repo
        .as_ref()
        .ok_or_else(|| ServerFnError::new("Feedback not available"))?;

    let per_page = per_page.clamp(1, 50);
    let params = FeedbackListParams {
        page,
        per_page,
        ..Default::default()
    };

    let result = fb_repo
        .list_user_feedback(&user.user_id, params)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    let items = result
        .items
        .into_iter()
        .map(|fb| {
            let rating = match fb.rating {
                FeedbackRating::Positive => "positive".to_string(),
                FeedbackRating::Negative => "negative".to_string(),
            };
            FeedbackInfo {
                message_id: fb.message_id,
                session_id: fb.session_id,
                rating,
                comment: fb.comment,
                created_at: fb.created_at.format("%Y-%m-%d %H:%M").to_string(),
            }
        })
        .collect();

    Ok(FeedbackListResult {
        items,
        total: result.total,
        page: result.page,
        per_page: result.per_page,
    })
}

#[server(DeleteUserFeedback, "/api")]
pub async fn delete_user_feedback(message_id: String) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;

    let fb_repo = state
        .feedback_repo
        .as_ref()
        .ok_or_else(|| ServerFnError::new("Feedback not available"))?;

    fb_repo
        .delete_feedback(&message_id, &user.user_id)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    Ok(())
}

#[server(ListDocumentationFeedback, "/api")]
pub async fn list_documentation_feedback(
    page: u64,
    per_page: u64,
    query: Option<String>,
    kind: Option<String>,
    status: Option<String>,
) -> Result<DocumentationFeedbackAdminListResult, ServerFnError> {
    use crate::db::documentation_feedback_models::{
        DocumentationFeedbackKind, DocumentationFeedbackStatus,
    };
    use crate::db::documentation_feedback_repository::DocumentationFeedbackListParams;

    let state = expect_context::<AppState>();
    require_admin_user(&state).await?;

    let kind = kind
        .map(|value| value.parse::<DocumentationFeedbackKind>())
        .transpose()
        .map_err(ServerFnError::new)?;
    let status = status
        .map(|value| value.parse::<DocumentationFeedbackStatus>())
        .transpose()
        .map_err(ServerFnError::new)?;

    let result = state
        .documentation_feedback_repo
        .list(DocumentationFeedbackListParams {
            query,
            kind,
            status,
            delivery_source_id: None,
            page,
            per_page: per_page.clamp(1, 50),
        })
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(DocumentationFeedbackAdminListResult {
        items: result
            .items
            .into_iter()
            .map(map_documentation_feedback_item)
            .collect(),
        total: result.total,
        page: result.page,
        per_page: result.per_page,
    })
}

/// Upper bound on the items offered as duplicate targets.
#[cfg(feature = "ssr")]
const MAX_FEEDBACK_CHOICES: usize = 500;

/// Every feedback item (most recent first, up to [`MAX_FEEDBACK_CHOICES`]),
/// so an admin can pick a duplicate target by title instead of pasting an id.
#[server(ListDocumentationFeedbackChoices, "/api")]
pub async fn list_documentation_feedback_choices(
) -> Result<Vec<DocumentationFeedbackChoice>, ServerFnError> {
    use crate::db::documentation_feedback_repository::DocumentationFeedbackListParams;

    let state = expect_context::<AppState>();
    require_admin_user(&state).await?;

    let mut choices = Vec::new();
    for page in 0.. {
        let result = state
            .documentation_feedback_repo
            .list(DocumentationFeedbackListParams {
                query: None,
                kind: None,
                status: None,
                delivery_source_id: None,
                page,
                per_page: 100,
            })
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?;
        let fetched = result.items.len();
        choices.extend(
            result
                .items
                .into_iter()
                .map(|item| DocumentationFeedbackChoice {
                    id: item.id,
                    title: item.title,
                    kind: item.kind.as_str().to_string(),
                    status: item.status.as_str().to_string(),
                    created_at: item.created_at.format("%Y-%m-%d").to_string(),
                }),
        );
        if fetched == 0
            || choices.len() as u64 >= result.total
            || choices.len() >= MAX_FEEDBACK_CHOICES
        {
            break;
        }
    }
    choices.truncate(MAX_FEEDBACK_CHOICES);
    Ok(choices)
}

#[server(ResolveDocumentationFeedback, "/api")]
pub async fn resolve_documentation_feedback(
    id: String,
    resolution_note: Option<String>,
) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    require_admin_user(&state).await?;

    state
        .documentation_feedback_repo
        .resolve(
            &id,
            resolution_note.filter(|value| !value.trim().is_empty()),
        )
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))
}

/// Complete a pending delivery by hand, e.g. when a squash merge dropped its
/// trailer (ADR-0001). The note says why and is required.
#[server(CompleteDocumentationDelivery, "/api")]
pub async fn complete_documentation_delivery(
    feedback_id: String,
    delivery_id: String,
    note: String,
) -> Result<(), ServerFnError> {
    use crate::db::documentation_feedback_models::DeliveryCompletion;

    let state = expect_context::<AppState>();
    let user = require_admin_user(&state).await?;
    let note = note.trim();
    if note.is_empty() {
        return Err(ServerFnError::new(
            "A note is required to complete a delivery by hand",
        ));
    }

    let repo = &state.documentation_feedback_repo;
    let mut item = repo
        .find_by_id(&feedback_id)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .ok_or_else(|| ServerFnError::new("Feedback item not found"))?;
    item.complete_delivery(
        &delivery_id,
        DeliveryCompletion {
            completed_by: user.user_id,
            source_id: None,
            reference: None,
            completed_at: chrono::Utc::now(),
            note: Some(note.to_string()),
        },
    )
    .map_err(|e| ServerFnError::new(e.to_string()))?;
    if repo
        .save_if_unchanged(item)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
    {
        Ok(())
    } else {
        Err(ServerFnError::new(
            "The item changed in the meantime; reload and retry",
        ))
    }
}

#[server(MarkDocumentationFeedbackDuplicate, "/api")]
pub async fn mark_documentation_feedback_duplicate(
    id: String,
    duplicate_of: String,
    resolution_note: Option<String>,
) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    require_admin_user(&state).await?;

    let duplicate_of = duplicate_of.trim().to_string();
    if duplicate_of.is_empty() {
        return Err(ServerFnError::new("Duplicate target id is required"));
    }
    if duplicate_of == id {
        return Err(ServerFnError::new(
            "A feedback item cannot duplicate itself",
        ));
    }

    state
        .documentation_feedback_repo
        .find_by_id(&duplicate_of)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .ok_or_else(|| ServerFnError::new("Duplicate target not found"))?;

    state
        .documentation_feedback_repo
        .mark_duplicate(
            &id,
            &duplicate_of,
            resolution_note.filter(|value| !value.trim().is_empty()),
        )
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))
}
