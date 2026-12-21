use leptos::prelude::*;

#[cfg(feature = "ssr")]
use crate::app::AppState;

#[cfg(feature = "ssr")]
fn logout_cookies(demo_mode: bool) -> Vec<axum_extra::extract::cookie::Cookie<'static>> {
    use crate::auth::extractor::{
        clear_access_token_cookie, clear_legacy_refresh_token_cookie, clear_logged_in_cookie,
        clear_refresh_token_cookie, DEMO_USER_COOKIE,
    };

    if demo_mode {
        vec![
            axum_extra::extract::cookie::Cookie::build((DEMO_USER_COOKIE, ""))
                .path("/")
                .removal()
                .build(),
            clear_logged_in_cookie(),
        ]
    } else {
        vec![
            clear_access_token_cookie(),
            clear_refresh_token_cookie(),
            clear_legacy_refresh_token_cookie(),
            clear_logged_in_cookie(),
        ]
    }
}

#[server(GetCurrentUser, "/api")]
pub async fn get_current_user(
) -> Result<Option<crate::auth::models::AuthenticatedUser>, ServerFnError> {
    use crate::auth::demo_auth::resolve_demo_session_user;
    use crate::auth::extractor::{ACCESS_TOKEN_COOKIE, LOGGED_IN_COOKIE};
    use crate::auth::token_service::TokenService;
    use axum_extra::extract::CookieJar;

    let state = expect_context::<AppState>();
    let jar: CookieJar = leptos_axum::extract().await?;

    if let Some(cookie) = jar.get(ACCESS_TOKEN_COOKIE) {
        return match state.token_service.validate_access_token(cookie.value()) {
            Ok(claims) => Ok(Some(TokenService::claims_to_user(&claims))),
            Err(_) => Err(ServerFnError::new(
                crate::auth::models::UNAUTHORIZED_SENTINEL,
            )),
        };
    }

    if state.demo_mode {
        if let Some(cookie) = jar.get("lekton_demo_user") {
            if let Some(user) = resolve_demo_session_user(cookie.value()) {
                return Ok(Some(user));
            }
        }
    }

    if jar.get(LOGGED_IN_COOKIE).is_some() {
        return Err(ServerFnError::new(
            crate::auth::models::UNAUTHORIZED_SENTINEL,
        ));
    }

    Ok(None)
}

/// Navigation hints, never used as credentials by an endpoint.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct NavigationHints {
    pub can_reindex: bool,
    pub can_read_audit: bool,
    #[serde(default)]
    pub can_manage_access: bool,
    #[serde(default)]
    pub can_manage_feedback: bool,
    #[serde(default)]
    pub can_manage_sources: bool,
    /// May write hand-authored pages in the editor.
    #[serde(default)]
    pub can_edit_pages: bool,
    /// May create and edit documents through the PDF upload form.
    #[serde(default)]
    pub can_upload_documents: bool,
    /// May archive documents created through the upload form.
    #[serde(default)]
    pub can_archive_documents: bool,
}

#[cfg(feature = "ssr")]
fn has_source_permission(
    permission: crate::auth::authorization::Permission,
    enabled: bool,
    grants: &[crate::auth::authorization::Grant],
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    use crate::auth::authorization::allows;

    enabled
        && grants.iter().any(|grant| {
            allows(
                false,
                std::slice::from_ref(grant),
                permission,
                &grant.scope,
                now,
            )
        })
}

#[server(GetNavigationHints, "/api")]
pub async fn get_navigation_hints(user_id: String) -> Result<NavigationHints, ServerFnError> {
    use crate::auth::authorization::{allows, Permission, Scope};
    let state = expect_context::<AppState>();
    let user = super::require_any_user(&state).await?;
    if user.user_id != user_id {
        return Err(ServerFnError::new("Session changed"));
    }
    let roles = state
        .role_repo
        .for_user(&user.user_id)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "Cannot load navigation grants");
            ServerFnError::new("Unable to load navigation grants")
        })?;
    let now = chrono::Utc::now();
    let global = |permission| allows(false, &roles.grants, permission, &Scope::Global, now);
    let can_reindex = [
        Permission::SearchReindex,
        Permission::RagReindex,
        Permission::SchemasReindex,
    ]
    .into_iter()
    .all(|p| allows(false, &roles.grants, p, &Scope::Global, now));
    let can_read_audit = allows(
        false,
        &roles.grants,
        Permission::AuditRead,
        &Scope::Global,
        now,
    );
    let can_manage_access = roles.grants.iter().any(|g| {
        matches!(g.scope, Scope::AccessLevel(_))
            && allows(
                false,
                std::slice::from_ref(g),
                Permission::UsersManageAccess,
                &g.scope,
                now,
            )
    });
    Ok(NavigationHints {
        can_manage_access,
        can_manage_sources: has_source_permission(
            Permission::SourcesRead,
            state.features.sources,
            &roles.grants,
            now,
        ),
        can_manage_feedback: has_source_permission(
            Permission::FeedbackRead,
            state.features.documentation_feedback,
            &roles.grants,
            now,
        ),
        can_reindex,
        can_read_audit,
        can_edit_pages: state.features.editor && global(Permission::DocumentsEdit),
        can_upload_documents: state.features.document_upload && global(Permission::DocumentsEdit),
        can_archive_documents: state.features.document_upload
            && global(Permission::DocumentsArchive),
    })
}

#[server(GetIsDemoMode, "/api")]
pub async fn get_is_demo_mode() -> Result<bool, ServerFnError> {
    let state = expect_context::<AppState>();
    Ok(state.demo_mode)
}

#[server(GetFeatureFlags, "/api")]
pub async fn get_feature_flags() -> Result<crate::app::FeatureFlags, ServerFnError> {
    let state = expect_context::<AppState>();
    Ok(state.features)
}

/// Lightweight SSR-side cookie presence check — no token validation, no DB call.
/// Used to decide whether to show the entrance splash screen: if the session
/// cookie is absent the user is anonymous and the layout can render immediately.
#[server(HasSessionCookie, "/api")]
pub async fn has_session_cookie() -> Result<bool, ServerFnError> {
    use crate::auth::extractor::LOGGED_IN_COOKIE;
    use axum_extra::extract::CookieJar;
    let jar: CookieJar = leptos_axum::extract().await?;
    Ok(jar.get(LOGGED_IN_COOKIE).is_some())
}

#[server(LogoutUser, "/api")]
pub async fn logout_user() -> Result<(), ServerFnError> {
    use crate::auth::extractor::REFRESH_TOKEN_COOKIE;
    use crate::auth::token_service::TokenService;
    use axum::http::header::SET_COOKIE;
    use axum_extra::extract::CookieJar;
    use leptos_axum::ResponseOptions;

    let state = expect_context::<AppState>();
    let response = expect_context::<ResponseOptions>();
    let jar: CookieJar = leptos_axum::extract().await?;

    if !state.demo_mode {
        if let Some(raw) = jar
            .get(REFRESH_TOKEN_COOKIE)
            .map(|cookie| cookie.value().to_string())
        {
            let hash = TokenService::hash_token(&raw);
            if let Ok(Some(stored)) = state.user_repo.find_refresh_token_by_hash(&hash).await {
                let _ = state.user_repo.revoke_refresh_token(&stored.id).await;
            }
        }
    }

    for cookie in logout_cookies(state.demo_mode) {
        let value = axum::http::HeaderValue::from_str(&cookie.to_string())
            .map_err(|e| ServerFnError::new(format!("Invalid cookie header: {e}")))?;
        response.append_header(SET_COOKIE, value);
    }

    Ok(())
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::{has_source_permission, logout_cookies};
    use crate::auth::authorization::Permission;
    use crate::auth::authorization::{Grant, Role, Scope};
    use crate::auth::extractor::{
        ACCESS_TOKEN_COOKIE, DEMO_USER_COOKIE, LOGGED_IN_COOKIE, REFRESH_TOKEN_COOKIE,
    };

    #[test]
    fn feedback_navigation_requires_an_enabled_feature_and_live_read_permission() {
        let now = chrono::Utc::now();
        let source = Scope::Source("docs".into());
        let grant = |role, scope| Grant {
            role,
            scope,
            expires_at: None,
        };
        let grants = [
            grant(Role::ContentManager, source.clone()),
            grant(Role::FeedbackManager, Scope::Source("*".into())),
            grant(Role::FeedbackManager, Scope::AccessLevel("docs".into())),
            Grant {
                expires_at: Some(now),
                ..grant(Role::FeedbackManager, source.clone())
            },
        ];
        assert!(!has_source_permission(
            Permission::FeedbackRead,
            true,
            &grants,
            now
        ));
        for role in [Role::FeedbackManager, Role::SourceMaintainer] {
            let mixed = [grants[0].clone(), grant(role, source.clone())];
            assert_eq!(
                has_source_permission(Permission::SourcesRead, true, &mixed, now),
                role == Role::SourceMaintainer
            );
            assert!(has_source_permission(
                Permission::FeedbackRead,
                true,
                &mixed,
                now
            ));
            assert!(!has_source_permission(
                Permission::FeedbackRead,
                false,
                &mixed,
                now
            ));
        }
        assert!(has_source_permission(
            Permission::FeedbackRead,
            true,
            &[grant(Role::FeedbackManager, Scope::Global)],
            now
        ));
    }

    #[test]
    fn oidc_logout_clears_access_refresh_and_logged_in_cookies() {
        let names: Vec<_> = logout_cookies(false)
            .into_iter()
            .map(|cookie| cookie.name().to_string())
            .collect();

        assert!(names.contains(&ACCESS_TOKEN_COOKIE.to_string()));
        assert!(names.contains(&REFRESH_TOKEN_COOKIE.to_string()));
        assert!(names.contains(&LOGGED_IN_COOKIE.to_string()));
    }

    #[test]
    fn demo_logout_clears_demo_and_logged_in_cookies() {
        let names: Vec<_> = logout_cookies(true)
            .into_iter()
            .map(|cookie| cookie.name().to_string())
            .collect();

        assert!(names.contains(&DEMO_USER_COOKIE.to_string()));
        assert!(names.contains(&LOGGED_IN_COOKIE.to_string()));
    }
}
