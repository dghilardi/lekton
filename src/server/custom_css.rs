use leptos::prelude::*;

#[cfg(feature = "ssr")]
use crate::app::AppState;

#[server(GetCustomCss, "/api")]
pub async fn get_custom_css() -> Result<String, ServerFnError> {
    let state = expect_context::<AppState>();
    let settings = state.settings_repo.get_settings().await.map_err(|e| {
        tracing::error!(%e, "Failed to load custom CSS");
        ServerFnError::new("Unable to load custom CSS")
    })?;
    Ok(settings.custom_css)
}

#[server(SaveCustomCss, "/api")]
pub async fn save_custom_css(css: String) -> Result<String, ServerFnError> {
    use crate::auth::authorization::{Permission, Scope};
    use crate::auth::guard::require_permission;

    let state = expect_context::<AppState>();
    let actor = crate::server::require_any_user(&state).await?;
    require_permission(
        &state,
        &actor,
        Permission::SettingsAppearance,
        &Scope::Global,
    )
    .await
    .map_err(|err| match err {
        crate::error::AppError::Forbidden(_) => {
            ServerFnError::new(crate::auth::models::ADMIN_REQUIRED_MESSAGE)
        }
        other => {
            tracing::error!(%other, "Custom CSS authorization failed");
            ServerFnError::new("Unable to check portal settings permissions")
        }
    })?;
    state
        .settings_repo
        .set_custom_css(&css)
        .await
        .map_err(|e| {
            tracing::error!(%e, "Failed to save custom CSS");
            ServerFnError::new("Unable to save custom CSS")
        })?;
    Ok("Custom CSS saved successfully".to_string())
}
