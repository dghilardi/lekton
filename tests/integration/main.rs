//! All integration tests in one crate, so a library change relinks one test
//! binary instead of one per file. Each module is a former `tests/*.rs` file.

mod common;

mod test_access_level_repository;
mod test_admin;
mod test_ai_usage_report;
mod test_asset_panel_auth;
mod test_assets;
mod test_auth;
mod test_auth_oidc;
mod test_chat_repository;
mod test_consistency_report;
mod test_content_manager_editor;
mod test_credential_audit;
mod test_cross_feature;
mod test_data_maintenance;
mod test_deliveries;
mod test_document_lifecycle;
mod test_document_metadata;
mod test_document_revisions;
mod test_feedback_mcp;
mod test_feedback_scope;
mod test_feedback_web;
mod test_hybrid_passages;
mod test_ingest;
mod test_ingest_jobs;
mod test_ingest_long_poll_e2e;
mod test_learn_repository;
mod test_manual_page;
mod test_migrations;
mod test_pdf_extraction;
mod test_rag;
mod test_release_promotion;
mod test_release_repository;
mod test_role_api;
mod test_role_assignments;
mod test_schemas;
mod test_search;
mod test_search_index;
mod test_service_tokens;
mod test_settings;
mod test_source_tokens;
mod test_sources;
mod test_sync;
mod test_upload;
mod test_usage_budget;
