use std::sync::Arc;

use axum::routing::{get, post};
use axum::Router;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::meilisearch::Meilisearch;
use testcontainers_modules::minio::MinIO;
use testcontainers_modules::mongo::Mongo;

use lekton::app::AppState;
use lekton::auth::models::AuthenticatedUser;
use lekton::auth::token_service::TokenService;
use lekton::db::access_level_repository::{AccessLevelRepository, MongoAccessLevelRepository};
use lekton::db::asset_repository::{AssetRepository, MongoAssetRepository};
use lekton::db::auth_models::User;
use lekton::db::document_revision_repository::{
    DocumentRevisionRepository, MongoDocumentRevisionRepository,
};
use lekton::db::documentation_feedback_repository::{
    DocumentationFeedbackRepository, MongoDocumentationFeedbackRepository,
};
use lekton::db::learn_repository::{LearnRepository, MongoLearnRepository};
use lekton::db::navigation_order_repository::{
    MongoNavigationOrderRepository, NavigationOrderRepository,
};
use lekton::db::prompt_repository::{MongoPromptRepository, PromptRepository};
use lekton::db::prompt_version_repository::{
    MongoPromptVersionRepository, PromptVersionRepository,
};
use lekton::db::release_repository::{MongoReleaseRepository, ReleaseRepository};
use lekton::db::repository::{DocumentRepository, MongoDocumentRepository};
use lekton::db::schema_repository::{MongoSchemaRepository, SchemaRepository};
use lekton::db::service_token_repository::{MongoServiceTokenRepository, ServiceTokenRepository};
use lekton::db::settings_repository::{MongoSettingsRepository, SettingsRepository};
use lekton::db::source_repository::{DocumentSourceRepository, MongoDocumentSourceRepository};
use lekton::db::user_prompt_preference_repository::{
    MongoUserPromptPreferenceRepository, UserPromptPreferenceRepository,
};
use lekton::db::user_repository::{MongoUserRepository, UserRepository};
use lekton::search::client::{MeilisearchService, SearchService};
use lekton::storage::client::{S3StorageClient, StorageClient};

/// Holds running containers and provides the Axum router for integration tests.
///
/// Containers are kept alive for as long as this struct lives. When dropped,
/// containers are stopped and cleaned up automatically.
pub struct TestEnv {
    _mongo: ContainerAsync<Mongo>,
    _minio: ContainerAsync<MinIO>,
    _meili: ContainerAsync<Meilisearch>,
    /// Base URL of the Meilisearch container, for tests that set up index
    /// state the services cannot.
    pub meili_url: String,
    pub router: Router,
    pub app_state: AppState,
    /// Raw handle to the test database. Migrations are **not** applied by
    /// `start()`, so a test that needs them runs `build_plan()` itself.
    pub db: mongodb::Database,
    pub repo: Arc<dyn DocumentRepository>,
    pub release_repo: Arc<dyn ReleaseRepository>,
    pub schema_repo: Arc<dyn SchemaRepository>,
    pub settings_repo: Arc<dyn SettingsRepository>,
    pub asset_repo: Arc<dyn AssetRepository>,
    pub user_repo: Arc<dyn UserRepository>,
    pub access_level_repo: Arc<dyn AccessLevelRepository>,
    pub service_token_repo: Arc<dyn ServiceTokenRepository>,
    pub document_revision_repo: Arc<dyn DocumentRevisionRepository>,
    pub prompt_repo: Arc<dyn PromptRepository>,
    pub prompt_version_repo: Arc<dyn PromptVersionRepository>,
    pub user_prompt_preference_repo: Arc<dyn UserPromptPreferenceRepository>,
    pub navigation_order_repo: Arc<dyn NavigationOrderRepository>,
    pub documentation_feedback_repo: Arc<dyn DocumentationFeedbackRepository>,
    pub document_source_repo: Arc<dyn DocumentSourceRepository>,
    pub learn_repo: Arc<dyn LearnRepository>,
    pub storage: Arc<dyn StorageClient>,
    pub search: Arc<dyn SearchService>,
    pub token_service: Arc<TokenService>,
}

impl TestEnv {
    /// Spin up all containers and build an Axum router wired to real services.
    pub async fn start() -> Self {
        // Start containers concurrently
        let mongo_fut = Mongo::default().start();
        // MinIO no longer publishes container images; use the community build.
        let minio_fut = MinIO::default()
            .with_name("pgsty/minio")
            .with_tag("RELEASE.2026-08-04T00-00-00Z")
            .start();
        // Same Meilisearch version as docker-compose.yml and the e2e workflow.
        let meili_fut = Meilisearch::default().with_tag("v1.54.3").start();
        let (mongo_container, minio_container, meili_container) =
            tokio::join!(mongo_fut, minio_fut, meili_fut);
        let mongo_container = mongo_container.expect("Failed to start MongoDB container");
        let minio_container = minio_container.expect("Failed to start MinIO container");
        let meili_container = meili_container.expect("Failed to start Meilisearch container");

        // --- MongoDB ---
        let mongo_port = mongo_container
            .get_host_port_ipv4(27017)
            .await
            .expect("Failed to get MongoDB port");
        let mongo_uri = format!("mongodb://127.0.0.1:{}", mongo_port);
        let mongo_client = mongodb::Client::with_uri_str(&mongo_uri)
            .await
            .expect("Failed to connect to MongoDB");
        let mongo_db = mongo_client.database("lekton_test");
        let repo: Arc<dyn DocumentRepository> = Arc::new(MongoDocumentRepository::new(&mongo_db));
        let release_repo: Arc<dyn ReleaseRepository> =
            Arc::new(MongoReleaseRepository::new(&mongo_db));
        let schema_repo: Arc<dyn SchemaRepository> =
            Arc::new(MongoSchemaRepository::new(&mongo_db));
        let settings_repo: Arc<dyn SettingsRepository> =
            Arc::new(MongoSettingsRepository::new(&mongo_db));
        let asset_repo: Arc<dyn AssetRepository> = Arc::new(MongoAssetRepository::new(&mongo_db));
        let user_repo: Arc<dyn UserRepository> = Arc::new(MongoUserRepository::new(&mongo_db));
        let access_level_repo: Arc<dyn AccessLevelRepository> =
            Arc::new(MongoAccessLevelRepository::new(&mongo_db));
        let service_token_repo: Arc<dyn ServiceTokenRepository> =
            Arc::new(MongoServiceTokenRepository::new(&mongo_db));
        let document_revision_repo: Arc<dyn DocumentRevisionRepository> =
            Arc::new(MongoDocumentRevisionRepository::new(&mongo_db));
        let prompt_repo: Arc<dyn PromptRepository> =
            Arc::new(MongoPromptRepository::new(&mongo_db));
        let prompt_version_repo: Arc<dyn PromptVersionRepository> =
            Arc::new(MongoPromptVersionRepository::new(&mongo_db));
        let user_prompt_preference_repo: Arc<dyn UserPromptPreferenceRepository> =
            Arc::new(MongoUserPromptPreferenceRepository::new(&mongo_db));
        let navigation_order_repo: Arc<dyn NavigationOrderRepository> =
            Arc::new(MongoNavigationOrderRepository::new(&mongo_db));
        let documentation_feedback_repo: Arc<dyn DocumentationFeedbackRepository> =
            Arc::new(MongoDocumentationFeedbackRepository::new(&mongo_db));
        let document_source_repo: Arc<dyn DocumentSourceRepository> =
            Arc::new(MongoDocumentSourceRepository::new(&mongo_db));
        let learn_repo: Arc<dyn LearnRepository> = Arc::new(MongoLearnRepository::new(&mongo_db));
        access_level_repo
            .seed_defaults()
            .await
            .expect("Failed to seed access level defaults");

        // --- MinIO (S3) ---
        let minio_port = minio_container
            .get_host_port_ipv4(9000)
            .await
            .expect("Failed to get MinIO port");
        let minio_endpoint = format!("http://127.0.0.1:{}", minio_port);

        // Set env vars for AWS SDK to pick up MinIO credentials
        unsafe {
            std::env::set_var("AWS_ACCESS_KEY_ID", "minioadmin");
            std::env::set_var("AWS_SECRET_ACCESS_KEY", "minioadmin");
            std::env::set_var("AWS_REGION", "us-east-1");
        }

        let s3_config = aws_config::defaults(aws_config::BehaviorVersion::latest())
            .endpoint_url(&minio_endpoint)
            .region(aws_config::Region::new("us-east-1"))
            .load()
            .await;

        let s3_client = aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::config::Builder::from(&s3_config)
                .force_path_style(true)
                .build(),
        );

        // Create test bucket
        let bucket_name = "lekton-test";
        let _ = s3_client.create_bucket().bucket(bucket_name).send().await;

        let storage: Arc<dyn StorageClient> =
            Arc::new(S3StorageClient::new(s3_client, bucket_name.to_string()));

        // --- Meilisearch ---
        let meili_port = meili_container
            .get_host_port_ipv4(7700)
            .await
            .expect("Failed to get Meilisearch port");
        let meili_url = format!("http://127.0.0.1:{}", meili_port);

        let meili_service = MeilisearchService::new(&meili_url, None::<String>)
            .expect("Failed to create MeilisearchService");
        meili_service
            .configure_index()
            .await
            .expect("Failed to configure Meilisearch index");
        let search: Arc<dyn SearchService> = Arc::new(meili_service);

        // --- Build AppState ---
        let leptos_options = leptos::prelude::LeptosOptions::builder()
            .output_name("lekton")
            .build();

        let token_service = Arc::new(TokenService::new(
            "test-secret-key-at-least-32-bytes!!",
            3600,
            30,
        ));

        let app_state = AppState {
            ingest_queue: None,
            document_repo: repo.clone(),
            release_repo: release_repo.clone(),
            schema_repo: schema_repo.clone(),
            settings_repo: settings_repo.clone(),
            asset_repo: asset_repo.clone(),
            revision_keep_last: 10,
            storage_client: storage.clone(),
            search_service: Some(search.clone()),
            features: lekton::app::FeatureFlags {
                mcp: true,
                rag: false,
                editor: true,
                schema_registry: true,
                search: true,
                prompt_library: true,
                documentation_feedback: true,
                attachment_indexing: false,
                document_upload: false,
                sources: false,
                learn: false,
                doc_versioning: false,
            },
            service_token: Some("test-token".to_string()),
            service_token_repo: service_token_repo.clone(),
            document_revision_repo: document_revision_repo.clone(),
            prompt_repo: prompt_repo.clone(),
            prompt_version_repo: prompt_version_repo.clone(),
            user_prompt_preference_repo: user_prompt_preference_repo.clone(),
            demo_mode: true,
            allow_unlimited_pats: true,
            leptos_options,
            audit_repo: Arc::new(lekton::db::audit_repository::MongoAuditRepository::new(
                &mongo_db,
            )),
            role_repo: Arc::new(lekton::db::role_repository::MongoRoleRepository::new(
                &mongo_db,
            )),
            user_repo: user_repo.clone(),
            access_level_repo: access_level_repo.clone(),
            navigation_order_repo: navigation_order_repo.clone(),
            token_service: token_service.clone(),
            auth_provider: None,
            insecure_cookies: true,
            max_attachment_size_bytes: 5242880,
            rag_service: None,
            attachment_queue: None,
            attachment_service: None,
            attachment_search_service: None,
            reindex_state: None,
            search_reindex_state: None,
            chat_repo: None,
            chat_service: None,
            learn_repo: None,
            learn_service: None,
            feedback_repo: None,
            documentation_feedback_repo: documentation_feedback_repo.clone(),
            document_source_repo: document_source_repo.clone(),
            source_token_repo: Arc::new(
                lekton::db::source_token_repository::MongoSourceTokenRepository::new(&mongo_db),
            ),
            usage_event_repo: None,
            embedding_cache_repo: None,
            embedding_cache_namespaces: Vec::new(),
            storage_reference_repo: Arc::new(
                lekton::db::storage_reference_repository::MongoStorageReferenceRepository::new(
                    &mongo_db,
                ),
            ),
            schema_endpoint_reindex_state: Arc::new(
                lekton::schema::reindex::SchemaEndpointReindexState::default(),
            ),
        };

        // --- Build Router (API routes only, no Leptos SSR) ---
        let router = Router::new()
            .route("/api/v1/ingest", post(lekton::api::ingest::ingest_handler))
            .route("/api/v1/search", get(lekton::api::search::search_handler))
            .route(
                "/api/v1/deliveries/last-sync",
                post(lekton::api::deliveries::last_sync_handler),
            )
            .route(
                "/api/v1/deliveries/complete",
                post(lekton::api::deliveries::complete_deliveries_handler),
            )
            .route(
                "/api/v1/upload-image",
                post(lekton::api::upload::upload_image_handler),
            )
            .route(
                "/api/v1/image/{filename}",
                get(lekton::api::upload::serve_image_handler),
            )
            .route(
                "/api/v1/schemas",
                get(lekton::api::schemas::list_schemas_handler)
                    .post(lekton::api::schemas::ingest_schema_handler),
            )
            .route(
                "/api/v1/schemas/sync",
                post(lekton::api::schemas::schema_sync_handler),
            )
            .route(
                "/api/v1/schemas/{*rest}",
                get(lekton::api::schemas::get_schema_route_handler),
            )
            .route(
                "/api/v1/editor/upload-asset",
                post(lekton::api::assets::editor_upload_asset_handler),
            )
            .route("/api/v1/sync", post(lekton::api::sync::sync_handler))
            .route(
                "/api/v1/prompts/ingest",
                post(lekton::api::prompts::prompt_ingest_handler),
            )
            .route(
                "/api/v1/prompts/sync",
                post(lekton::api::prompts::prompt_sync_handler),
            )
            .route(
                "/api/v1/assets",
                get(lekton::api::assets::list_assets_handler),
            )
            .route(
                "/api/v1/assets/check-hashes",
                post(lekton::api::assets::check_hashes_handler),
            )
            .route(
                "/api/v1/assets/{*key}",
                axum::routing::put(lekton::api::assets::upload_asset_handler)
                    .get(lekton::api::assets::serve_asset_handler)
                    .delete(lekton::api::assets::delete_asset_handler),
            )
            // Admin API
            .route(
                "/api/v1/admin/access-levels",
                get(lekton::api::admin::list_access_levels_handler)
                    .post(lekton::api::admin::create_access_level_handler),
            )
            .route(
                "/api/v1/admin/access-levels/{name}",
                axum::routing::put(lekton::api::admin::update_access_level_handler)
                    .delete(lekton::api::admin::delete_access_level_handler),
            )
            .route(
                "/api/v1/admin/users",
                get(lekton::api::admin::list_users_handler),
            )
            .route(
                "/api/v1/admin/users/{user_id}",
                get(lekton::api::admin::get_user_handler),
            )
            .route(
                "/api/v1/admin/users/{user_id}/roles",
                axum::routing::get(lekton::api::roles::get_roles)
                    .put(lekton::api::roles::put_roles),
            )
            .route(
                "/api/v1/admin/users/{user_id}/access-levels",
                axum::routing::put(lekton::api::admin::set_user_access_levels_handler),
            )
            .route(
                "/api/v1/admin/service-tokens",
                get(lekton::api::admin::list_service_tokens_handler)
                    .post(lekton::api::admin::create_service_token_handler),
            )
            .route(
                "/api/v1/admin/service-tokens/{id}",
                axum::routing::delete(lekton::api::admin::deactivate_service_token_handler),
            )
            .route(
                "/api/v1/user/pats",
                get(lekton::api::pat::list_user_pats_handler)
                    .post(lekton::api::pat::create_user_pat_handler),
            )
            .route(
                "/api/v1/user/pats/{id}",
                axum::routing::patch(lekton::api::pat::toggle_user_pat_handler)
                    .delete(lekton::api::pat::delete_user_pat_handler),
            )
            .route(
                "/api/v1/admin/pats/{id}",
                axum::routing::patch(lekton::api::pat::admin_toggle_pat_handler),
            )
            // Auth OIDC routes (refresh, me, logout — work without auth_provider)
            .route("/auth/refresh", post(lekton::api::auth::refresh_handler))
            .route("/auth/logout", post(lekton::api::auth::logout_handler))
            .route(
                "/auth/refresh/logout",
                post(lekton::api::auth::logout_handler),
            )
            .route("/auth/me", get(lekton::api::auth::me_handler))
            // Demo auth routes
            .route(
                "/api/auth/login",
                post(lekton::auth::demo_auth::login_handler),
            )
            .route("/api/auth/me", get(lekton::auth::demo_auth::me_handler))
            .route(
                "/api/auth/logout",
                post(lekton::auth::demo_auth::logout_handler),
            )
            .with_state(app_state.clone());

        Self {
            _mongo: mongo_container,
            _minio: minio_container,
            _meili: meili_container,
            meili_url,
            router,
            app_state,
            db: mongo_db.clone(),
            repo,
            release_repo,
            schema_repo,
            settings_repo,
            asset_repo,
            user_repo,
            access_level_repo,
            service_token_repo,
            document_revision_repo,
            prompt_repo,
            prompt_version_repo,
            user_prompt_preference_repo,
            navigation_order_repo,
            documentation_feedback_repo,
            document_source_repo,
            learn_repo,
            storage,
            search,
            token_service,
        }
    }

    /// Build an `axum_test::TestServer` from this environment's router.
    pub fn server(&self) -> axum_test::TestServer {
        axum_test::TestServer::builder()
            .save_cookies()
            .expect_success_by_default()
            .build(self.router.clone())
    }

    /// Build a `TestServer` that does NOT expect success by default (for error tests).
    pub fn server_permissive(&self) -> axum_test::TestServer {
        axum_test::TestServer::builder()
            .save_cookies()
            .build(self.router.clone())
    }

    /// Create a test user in the database and return the AuthenticatedUser identity.
    pub async fn create_test_user(
        &self,
        user_id: &str,
        email: &str,
        is_admin: bool,
    ) -> AuthenticatedUser {
        let user = User {
            id: user_id.to_string(),
            email: email.to_string(),
            name: Some(format!("Test User {}", user_id)),
            provider_sub: format!("sub-{}", user_id),
            provider_type: "oidc".to_string(),
            is_admin,
            assigned_access_levels: vec![],
            effective_access_levels: vec![],
            budget_plan: None,
            can_write: false,
            can_read_draft: false,
            can_write_draft: false,
            created_at: chrono::Utc::now(),
            last_login_at: None,
        };
        self.user_repo
            .create_user(user)
            .await
            .expect("Failed to create test user");

        AuthenticatedUser {
            user_id: user_id.to_string(),
            email: email.to_string(),
            name: Some(format!("Test User {}", user_id)),
            is_admin,
        }
    }

    /// Generate a JWT access token cookie value for an authenticated user.
    ///
    /// Use with `server.add_cookie(...)` or by adding the cookie header directly.
    pub fn access_token_for(&self, user: &AuthenticatedUser) -> String {
        self.token_service
            .generate_access_token(user)
            .expect("Failed to generate access token")
    }

    /// Store an inactive `Auditor` grant on `source` at revision 1, as
    /// releases before it was refused did.
    pub async fn seed_source_auditor(&self, user_id: &str, source: &str, expires_at: &str) {
        use mongodb::bson::{doc, Document};
        self.db
            .collection::<Document>("role_assignments")
            .insert_one(doc! {
                "_id": format!("user:{user_id}"),
                "revision": 1_i64,
                "grants": [{
                    "role": "auditor",
                    "scope": {"type": "source", "id": source},
                    "expires_at": expires_at,
                }],
            })
            .await
            .unwrap();
    }

    /// Build a `cookie::Cookie` with the access token for an authenticated user.
    ///
    /// Give a user a global Content Manager grant, which page editing and
    /// editor uploads require.
    #[allow(dead_code)]
    pub async fn grant_content_manager(&self, user_id: &str) {
        use lekton::auth::authorization::{Grant, Role, Scope};
        let roles = &self.app_state.role_repo;
        let revision = roles.for_user(user_id).await.unwrap().revision;
        let grant = Grant {
            role: Role::ContentManager,
            scope: Scope::Global,
            expires_at: None,
        };
        assert!(roles
            .replace_for_user(user_id, revision, vec![grant])
            .await
            .unwrap());
    }

    /// Add it to a request with `.add_cookie(env.auth_cookie(&user))`.
    pub fn auth_cookie(&self, user: &AuthenticatedUser) -> cookie::Cookie<'static> {
        let token = self.access_token_for(user);
        cookie::Cookie::build(("lekton_access_token", token))
            .path("/")
            .build()
    }

    /// Create a scoped service token and return the raw token string.
    pub async fn create_service_token(
        &self,
        name: &str,
        scopes: Vec<String>,
        can_write: bool,
    ) -> String {
        let raw_token = TokenService::generate_opaque_token();
        let token = lekton::db::service_token_models::ServiceToken {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_string(),
            token_hash: TokenService::hash_token(&raw_token),
            allowed_scopes: scopes,
            token_type: "service".to_string(),
            user_id: None,
            can_write,
            access_levels: None,
            grants: None,
            created_by: "test-admin".to_string(),
            created_at: chrono::Utc::now(),
            last_used_at: None,
            is_active: true,
        };
        self.service_token_repo
            .create(token)
            .await
            .expect("Failed to create service token");
        raw_token
    }

    /// Helper: ingest a document via the API.
    pub async fn ingest(
        &self,
        server: &axum_test::TestServer,
        slug: &str,
        title: &str,
        content: &str,
        access_level: &str,
    ) -> axum_test::TestResponse {
        server
            .post("/api/v1/ingest")
            .json(&serde_json::json!({
                "service_token": "test-token",
                "slug": slug,
                "source_path": format!("docs/{}.md", slug),
                "source_id": "test-source",
                "title": title,
                "summary": format!("Test summary for {title} used by automated ingestion checks."),
                "content": content,
                "access_level": access_level,
                "service_owner": "test-team",
                "tags": ["test"],
                "order": 0,
                "is_hidden": false
            }))
            .await
    }

    /// Wait until Meilisearch has no enqueued or processing task, so writes
    /// queued before this call are searchable. A fixed delay was slower and
    /// flaky once tests run in parallel.
    pub async fn wait_for_search_indexing(&self) {
        use meilisearch_sdk::tasks::TasksSearchQuery;

        let client = meilisearch_sdk::client::Client::new(&self.meili_url, None::<String>)
            .expect("Meilisearch client");
        let mut query = TasksSearchQuery::new(&client);
        query
            .with_statuses(["enqueued", "processing"])
            .with_limit(1);
        for _ in 0..400 {
            let pending = client
                .get_tasks_with(&query)
                .await
                .expect("Meilisearch tasks");
            if pending.results.is_empty() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("Meilisearch still had pending tasks after 10s");
    }
}

/// Build a `TestServer` with search disabled (for testing graceful degradation).
pub fn server_without_search(env: &TestEnv) -> axum_test::TestServer {
    let leptos_options = leptos::prelude::LeptosOptions::builder()
        .output_name("lekton")
        .build();

    let token_service = Arc::new(TokenService::new(
        "test-secret-key-at-least-32-bytes!!",
        3600,
        30,
    ));

    let app_state = AppState {
        ingest_queue: None,
        document_repo: env.repo.clone(),
        release_repo: env.release_repo.clone(),
        schema_repo: env.schema_repo.clone(),
        settings_repo: env.settings_repo.clone(),
        asset_repo: env.asset_repo.clone(),
        revision_keep_last: 10,
        storage_client: env.storage.clone(),
        search_service: None,
        features: lekton::app::FeatureFlags {
            mcp: true,
            rag: false,
            editor: true,
            schema_registry: true,
            search: false,
            prompt_library: true,
            documentation_feedback: true,
            attachment_indexing: false,
            document_upload: false,
            sources: false,
            learn: false,
            doc_versioning: false,
        },
        service_token: Some("test-token".to_string()),
        service_token_repo: env.service_token_repo.clone(),
        document_revision_repo: env.document_revision_repo.clone(),
        prompt_repo: env.prompt_repo.clone(),
        prompt_version_repo: env.prompt_version_repo.clone(),
        user_prompt_preference_repo: env.user_prompt_preference_repo.clone(),
        demo_mode: true,
        allow_unlimited_pats: true,
        leptos_options,
        audit_repo: env.app_state.audit_repo.clone(),
        role_repo: env.app_state.role_repo.clone(),
        user_repo: env.user_repo.clone(),
        access_level_repo: env.access_level_repo.clone(),
        navigation_order_repo: env.navigation_order_repo.clone(),
        token_service,
        auth_provider: None,
        insecure_cookies: true,
        max_attachment_size_bytes: 5242880,
        rag_service: None,
        attachment_queue: None,
        attachment_service: None,
        attachment_search_service: None,
        reindex_state: None,
        search_reindex_state: None,
        chat_repo: None,
        chat_service: None,
        learn_repo: None,
        learn_service: None,
        feedback_repo: None,
        documentation_feedback_repo: env.documentation_feedback_repo.clone(),
        document_source_repo: env.document_source_repo.clone(),
        source_token_repo: env.app_state.source_token_repo.clone(),
        usage_event_repo: None,
        embedding_cache_repo: None,
        embedding_cache_namespaces: Vec::new(),
        storage_reference_repo: Arc::new(
            lekton::db::storage_reference_repository::MongoStorageReferenceRepository::new(&env.db),
        ),
        schema_endpoint_reindex_state: Arc::new(
            lekton::schema::reindex::SchemaEndpointReindexState::default(),
        ),
    };

    let router = Router::new()
        .route("/api/v1/search", get(lekton::api::search::search_handler))
        .with_state(app_state);

    axum_test::TestServer::builder().build(router)
}
