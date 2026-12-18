use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::{
    api::{
        access::{change_level, AccessPolicy, LevelEdit},
        admin::UpdateAccessLevelRequest,
    },
    auth::authorization::Permission,
    db::audit_repository::Channel,
    server::require_any_user,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessLevelInfo {
    pub name: String,
    pub label: String,
    pub description: String,
    pub inherits_from: Vec<String>,
    pub is_system: bool,
    #[serde(default)]
    pub can_delegate: bool,
    #[serde(default)]
    pub can_receive: bool,
    /// Deletion still fails while anything refers to the level.
    #[serde(default)]
    pub can_delete: bool,
}

#[server(ListAdminAccessLevels, "/api")]
pub async fn list_admin_access_levels() -> Result<Vec<AccessLevelInfo>, ServerFnError> {
    let state = expect_context::<AppState>();
    let actor = require_any_user(&state).await?;
    let policy = AccessPolicy::load(&state, &actor, Permission::UsersRead)
        .await
        .map_err(ServerFnError::new)?;
    Ok(policy
        .levels
        .iter()
        .map(|l| AccessLevelInfo {
            can_delegate: policy.can_delegate(&l.name),
            can_receive: policy.can_receive(l),
            can_delete: !l.is_system && policy.controls(&l.name),
            name: l.name.clone(),
            label: l.label.clone(),
            description: l.description.clone(),
            inherits_from: l.inherits_from.clone(),
            is_system: l.is_system,
        })
        .collect())
}

#[server(CreateAdminAccessLevel, "/api")]
pub async fn create_admin_access_level(
    name: String,
    label: String,
    description: String,
    #[server(default)] inherits_from: Vec<String>,
) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let actor = require_any_user(&state).await?;
    change_level(
        &state,
        &actor,
        Channel::Web,
        name.trim().to_lowercase(),
        LevelEdit::Create(UpdateAccessLevelRequest {
            label,
            description,
            inherits_from,
        }),
    )
    .await
    .map(|_| ())
    .map_err(ServerFnError::new)
}

#[server(UpdateAdminAccessLevel, "/api")]
pub async fn update_admin_access_level(
    name: String,
    label: String,
    description: String,
    #[server(default)] inherits_from: Vec<String>,
) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let actor = require_any_user(&state).await?;
    change_level(
        &state,
        &actor,
        Channel::Web,
        name,
        LevelEdit::Update(UpdateAccessLevelRequest {
            label,
            description,
            inherits_from,
        }),
    )
    .await
    .map(|_| ())
    .map_err(ServerFnError::new)
}

#[server(DeleteAdminAccessLevel, "/api")]
pub async fn delete_admin_access_level(name: String) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let actor = require_any_user(&state).await?;
    change_level(&state, &actor, Channel::Web, name, LevelEdit::Delete)
        .await
        .map(|_| ())
        .map_err(ServerFnError::new)
}
