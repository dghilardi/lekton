use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::{
    api::{
        access::{change_level, LevelEdit},
        admin::UpdateAccessLevelRequest,
    },
    db::audit_repository::Channel,
    server::{require_admin_user, require_any_user},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessLevelInfo {
    pub name: String,
    pub label: String,
    pub description: String,
    pub inherits_from: Vec<String>,
    pub is_system: bool,
}

#[server(ListAdminAccessLevels, "/api")]
pub async fn list_admin_access_levels() -> Result<Vec<AccessLevelInfo>, ServerFnError> {
    let state = expect_context::<AppState>();
    require_admin_user(&state).await?;

    let levels = state
        .access_level_repo
        .list_all()
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(levels
        .into_iter()
        .map(|l| AccessLevelInfo {
            name: l.name,
            label: l.label,
            description: l.description,
            inherits_from: l.inherits_from,
            is_system: l.is_system,
        })
        .collect())
}

#[server(CreateAdminAccessLevel, "/api")]
pub async fn create_admin_access_level(
    name: String,
    label: String,
    description: String,
    inherits_from: Vec<String>,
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
    inherits_from: Vec<String>,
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
