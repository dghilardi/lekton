use crate::common;

use lekton::db::models::Document;

fn doc(slug: &str, release: &str, is_latest: bool) -> Document {
    Document {
        slug: slug.to_string(),
        title: slug.to_string(),
        summary: None,
        s3_key: format!("docs/{}.md", slug.replace('/', "_")),
        access_level: "public".to_string(),
        is_draft: false,
        service_owner: "team".to_string(),
        last_updated: chrono::Utc::now(),
        tags: vec![],
        links_out: vec![],
        backlinks: vec![],
        parent_slug: None,
        order: 0,
        is_hidden: false,
        content_hash: None,
        metadata_hash: None,
        is_archived: false,
        source_path: Some(format!("{slug}.md")),
        source_id: Some("assets-manager".to_string()),
        release: Some(release.to_string()),
        is_latest,
        needs_reindex: false,
        skip_rag: false,
    }
}

/// The flag mirrors the alias, so promoting has to move it off the old release
/// and onto the new one in a single sweep.
#[tokio::test]
async fn promotion_moves_the_is_latest_flag_across_releases() {
    let env = common::TestEnv::start().await;

    env.repo
        .create_or_update(doc("api/auth", "1.0.0", true))
        .await
        .unwrap();
    env.repo
        .create_or_update(doc("api/auth", "1.2.0", false))
        .await
        .unwrap();

    let affected = env
        .repo
        .promote_release("assets-manager", "1.2.0")
        .await
        .expect("promote");

    assert_eq!(
        affected.len(),
        2,
        "both the release gaining the flag and the one losing it are affected"
    );

    let copies = env.repo.find_all_by_slug("api/auth").await.unwrap();
    let latest: Vec<&str> = copies
        .iter()
        .filter(|d| d.is_latest)
        .map(|d| d.release.as_deref().unwrap())
        .collect();
    assert_eq!(
        latest,
        vec!["1.2.0"],
        "exactly one release may carry the flag"
    );

    // Only the copy that *gained* the alias is stale: it is the one that must
    // now appear in the index. The demoted copy is out of scope for indexing, so
    // flagging it would leave a false positive nothing can ever clear.
    let gained = copies.iter().find(|d| d.is_latest).expect("one is latest");
    assert!(gained.needs_reindex, "the new latest must be flagged stale");
    assert!(
        copies
            .iter()
            .filter(|d| !d.is_latest)
            .all(|d| !d.needs_reindex),
        "a demoted release must not be left permanently flagged"
    );
}

/// Re-running a promotion must not mark the whole release stale again, otherwise
/// every idempotent sync would trigger a pointless re-index.
#[tokio::test]
async fn re_promoting_the_current_release_is_a_no_op() {
    let env = common::TestEnv::start().await;

    env.repo
        .create_or_update(doc("api/auth", "1.2.0", true))
        .await
        .unwrap();

    let affected = env
        .repo
        .promote_release("assets-manager", "1.2.0")
        .await
        .expect("promote");

    assert!(
        affected.is_empty(),
        "nothing changed, so nothing needs re-indexing: {affected:?}"
    );
    let stored = env
        .repo
        .find_all_by_slug("api/auth")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(stored.is_latest);
    assert!(
        !stored.needs_reindex,
        "an unchanged document must not be flagged stale"
    );
}

#[tokio::test]
async fn promotion_only_touches_its_own_source() {
    let env = common::TestEnv::start().await;

    env.repo
        .create_or_update(doc("api/auth", "1.0.0", true))
        .await
        .unwrap();
    let other = Document {
        source_id: Some("cloud-common".to_string()),
        ..doc("common/amqp", "5.0.0", true)
    };
    env.repo.create_or_update(other).await.unwrap();

    env.repo
        .create_or_update(doc("api/auth", "1.2.0", false))
        .await
        .unwrap();
    env.repo
        .promote_release("assets-manager", "1.2.0")
        .await
        .unwrap();

    let untouched = env
        .repo
        .find_all_by_slug("common/amqp")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        untouched.is_latest && !untouched.needs_reindex,
        "another source's alias must be unaffected"
    );
}

#[tokio::test]
async fn promoting_an_unpublished_release_is_rejected() {
    let env = common::TestEnv::start().await;

    env.release_repo
        .register("assets-manager", "1.0.0")
        .await
        .unwrap();

    let err = lekton::api::releases::process_promote_release(
        env.repo.as_ref(),
        env.release_repo.as_ref(),
        env.service_token_repo.as_ref(),
        Some("test-token"),
        lekton::api::releases::PromoteReleaseRequest {
            service_token: "test-token".to_string(),
            source_id: "assets-manager".to_string(),
            release: "9.9.9".to_string(),
        },
    )
    .await
    .expect_err("a typo must not point latest at nothing");

    assert!(
        err.to_string().contains("not published"),
        "the error must say the release does not exist, got: {err}"
    );
    assert_eq!(
        env.release_repo.latest("assets-manager").await.unwrap(),
        None,
        "the alias must be left alone"
    );
}

#[tokio::test]
async fn promotion_sets_the_alias_and_reports_the_reindex_backlog() {
    let env = common::TestEnv::start().await;

    env.release_repo
        .register("assets-manager", "1.2.0")
        .await
        .unwrap();
    env.repo
        .create_or_update(doc("api/auth", "1.0.0", true))
        .await
        .unwrap();
    env.repo
        .create_or_update(doc("api/auth", "1.2.0", false))
        .await
        .unwrap();

    let (response, _affected) = lekton::api::releases::process_promote_release(
        env.repo.as_ref(),
        env.release_repo.as_ref(),
        env.service_token_repo.as_ref(),
        Some("test-token"),
        lekton::api::releases::PromoteReleaseRequest {
            service_token: "test-token".to_string(),
            source_id: "assets-manager".to_string(),
            release: "1.2.0".to_string(),
        },
    )
    .await
    .expect("promote");

    // One slug, not one document: the backlog is what `reindex_promoted` iterates,
    // and it resolves a slug to a single copy.
    assert_eq!(response.reindex_pending, 1);
    assert_eq!(
        env.release_repo.latest("assets-manager").await.unwrap(),
        Some("1.2.0".to_string()),
        "the alias must follow the promotion"
    );
}

/// The backlog is the re-indexing bill, so it must list only the slugs whose
/// `latest` membership actually moved — not every document the source ever
/// published, which would re-embed the whole source on every tag.
#[tokio::test]
async fn the_promotion_backlog_covers_only_the_slugs_whose_latest_changed() {
    let env = common::TestEnv::start().await;

    env.release_repo
        .register("assets-manager", "1.2.0")
        .await
        .unwrap();
    for (slug, release, latest) in [
        // Moves: loses the flag, then gains it.
        ("api/auth", "1.0.0", true),
        ("api/auth", "1.2.0", false),
        // Untouched: an older release that was not latest and is not the target.
        ("api/legacy", "0.9.0", false),
    ] {
        env.repo
            .create_or_update(doc(slug, release, latest))
            .await
            .unwrap();
    }

    let (response, backlog) = lekton::api::releases::process_promote_release(
        env.repo.as_ref(),
        env.release_repo.as_ref(),
        env.service_token_repo.as_ref(),
        Some("test-token"),
        lekton::api::releases::PromoteReleaseRequest {
            service_token: "test-token".to_string(),
            source_id: "assets-manager".to_string(),
            release: "1.2.0".to_string(),
        },
    )
    .await
    .expect("promote");

    assert_eq!(backlog, vec!["api/auth".to_string()]);
    assert_eq!(response.reindex_pending, 1);
    assert_eq!(
        env.release_repo
            .pending_reindex("assets-manager")
            .await
            .unwrap(),
        vec!["api/auth".to_string()],
        "the durable backlog must be as narrow as the reported one"
    );
}

/// The promotion reindex must repoint the index at the new release and drop the
/// slugs the new release no longer ships.
#[tokio::test]
async fn promotion_reindex_follows_the_new_latest_and_drops_removed_slugs() {
    let env = common::TestEnv::start().await;

    // `kept` exists in both releases; `dropped` only in the old one.
    for (slug, release, latest) in [
        ("api/kept", "1.0.0", true),
        ("api/kept", "1.2.0", false),
        ("api/dropped", "1.0.0", true),
    ] {
        env.repo
            .create_or_update(doc(slug, release, latest))
            .await
            .unwrap();
    }
    // Bodies must exist in storage for the reindex to have something to index.
    for slug in ["api/kept", "api/dropped"] {
        env.storage
            .put_object(
                &format!("docs/{}.md", slug.replace('/', "_")),
                format!("# {slug}\n\nbody").into_bytes(),
            )
            .await
            .unwrap();
    }

    let affected = env
        .repo
        .promote_release("assets-manager", "1.2.0")
        .await
        .unwrap();

    lekton::api::releases::reindex_promoted(
        env.repo.as_ref(),
        env.release_repo.as_ref(),
        "assets-manager",
        env.storage.as_ref(),
        Some(env.search.as_ref()),
        None,
        &affected,
    )
    .await;

    // `kept` is latest under 1.2.0 now, and indexing it succeeded, so the stale
    // flag is cleared.
    let kept_latest = env
        .repo
        .find_all_by_slug("api/kept")
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.is_latest)
        .expect("one copy is latest");
    assert_eq!(kept_latest.release.as_deref(), Some("1.2.0"));
    assert!(
        !kept_latest.needs_reindex,
        "a successfully re-indexed document must not stay flagged stale"
    );

    // `dropped` is latest nowhere: it was removed from the index, and there is no
    // latest row left to clear a flag on.
    let dropped = env.repo.find_all_by_slug("api/dropped").await.unwrap();
    assert!(
        dropped.iter().all(|d| !d.is_latest),
        "a slug the promoted release dropped must not be latest anywhere"
    );
}

// ── Finalization ─────────────────────────────────────────────────────────────

fn hashed_doc(slug: &str, release: &str, content_hash: &str) -> Document {
    Document {
        content_hash: Some(content_hash.to_string()),
        metadata_hash: Some("sha256:meta".to_string()),
        ..doc(slug, release, false)
    }
}

fn expectation(
    slug: &str,
    content_hash: &str,
) -> lekton::db::release_repository::ReleaseDocumentExpectation {
    lekton::db::release_repository::ReleaseDocumentExpectation {
        slug: slug.to_string(),
        source_path: format!("{slug}.md"),
        content_hash: content_hash.to_string(),
        metadata_hash: Some("sha256:meta".to_string()),
    }
}

async fn finalize(
    env: &common::TestEnv,
    release: &str,
) -> lekton::api::releases::FinalizeReleaseResponse {
    lekton::api::releases::process_finalize_release(
        env.repo.as_ref(),
        env.release_repo.as_ref(),
        env.service_token_repo.as_ref(),
        Some("test-token"),
        lekton::api::releases::FinalizeReleaseRequest {
            service_token: "test-token".to_string(),
            source_id: "assets-manager".to_string(),
            release: release.to_string(),
        },
    )
    .await
    .expect("finalize")
}

/// A release nothing aliases resolves for nobody — not for unpinned readers, not
/// for search, not for RAG. So the first release a source publishes has to take
/// the alias by itself, or `--version` without `--latest` would leave the source
/// with no reachable documents at all.
#[tokio::test]
async fn finalizing_a_sources_first_release_makes_it_latest() {
    let env = common::TestEnv::start().await;

    env.release_repo
        .stage(
            "assets-manager",
            "1.0.0",
            &[expectation("api/auth", "sha1")],
        )
        .await
        .unwrap();
    env.repo
        .create_or_update(hashed_doc("api/auth", "1.0.0", "sha1"))
        .await
        .unwrap();

    let response = finalize(&env, "1.0.0").await;

    assert!(response.became_latest);
    assert_eq!(
        env.release_repo.latest("assets-manager").await.unwrap(),
        Some("1.0.0".to_string()),
    );
    let stored = env
        .repo
        .find_all_by_slug("api/auth")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        stored.is_latest,
        "the denormalized flag must follow the implicit promotion, \
         or the document resolves for nobody"
    );
    assert_eq!(
        response.reindex_pending, 1,
        "the document was written before the alias existed, so it is not indexed yet"
    );
}

/// Only the *first* release is implicit. Tagging later ones is the whole point of
/// `--latest`, so finalization must leave the alias where it is.
#[tokio::test]
async fn finalizing_a_later_release_leaves_the_alias_alone() {
    let env = common::TestEnv::start().await;

    env.release_repo
        .register("assets-manager", "1.0.0")
        .await
        .unwrap();
    env.release_repo
        .set_latest("assets-manager", "1.0.0")
        .await
        .unwrap();
    env.release_repo
        .stage(
            "assets-manager",
            "2.0.0",
            &[expectation("api/auth", "sha2")],
        )
        .await
        .unwrap();
    env.repo
        .create_or_update(hashed_doc("api/auth", "2.0.0", "sha2"))
        .await
        .unwrap();

    let response = finalize(&env, "2.0.0").await;

    assert!(!response.became_latest);
    assert_eq!(
        env.release_repo.latest("assets-manager").await.unwrap(),
        Some("1.0.0".to_string()),
        "readers stay on the tagged release until someone promotes"
    );
    assert!(response.superseded_unversioned.is_empty());
}

/// The one archive this protocol performs unasked, and it happens *here* rather
/// than during sync: a run whose uploads fail must leave the previously-live
/// documents exactly where they were.
#[tokio::test]
async fn the_first_release_supersedes_the_unversioned_set_at_finalization() {
    let env = common::TestEnv::start().await;

    let legacy = Document {
        release: None,
        is_latest: true,
        ..hashed_doc("api/legacy", "unused", "sha-old")
    };
    env.repo.create_or_update(legacy).await.unwrap();
    env.release_repo
        .stage(
            "assets-manager",
            "1.0.0",
            &[expectation("api/auth", "sha1")],
        )
        .await
        .unwrap();
    env.repo
        .create_or_update(hashed_doc("api/auth", "1.0.0", "sha1"))
        .await
        .unwrap();

    let response = finalize(&env, "1.0.0").await;

    assert_eq!(
        response.superseded_unversioned,
        vec!["api/legacy".to_string()]
    );
    let archived = env
        .repo
        .find_all_by_slug("api/legacy")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        archived.is_archived,
        "archived, not deleted, so the rows stay recoverable"
    );
}

/// A staged release whose uploads never landed must not be finalizable, and so
/// must not archive the set it would have replaced.
#[tokio::test]
async fn an_incomplete_first_release_supersedes_nothing() {
    let env = common::TestEnv::start().await;

    let legacy = Document {
        release: None,
        is_latest: true,
        ..hashed_doc("api/legacy", "unused", "sha-old")
    };
    env.repo.create_or_update(legacy).await.unwrap();
    env.release_repo
        .stage(
            "assets-manager",
            "1.0.0",
            &[expectation("api/auth", "sha1")],
        )
        .await
        .unwrap();
    // `api/auth` was never uploaded.

    let err = lekton::api::releases::process_finalize_release(
        env.repo.as_ref(),
        env.release_repo.as_ref(),
        env.service_token_repo.as_ref(),
        Some("test-token"),
        lekton::api::releases::FinalizeReleaseRequest {
            service_token: "test-token".to_string(),
            source_id: "assets-manager".to_string(),
            release: "1.0.0".to_string(),
        },
    )
    .await
    .expect_err("an incomplete release must not finalize");

    assert!(err.to_string().contains("incomplete"), "got: {err}");
    let untouched = env
        .repo
        .find_all_by_slug("api/legacy")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        !untouched.is_archived,
        "a failed publish must leave readers where they were"
    );
    assert_eq!(
        env.release_repo.latest("assets-manager").await.unwrap(),
        None
    );
}

/// Regression: a slow reindex must not resurrect a demotion.
///
/// Publishing two releases back to back leaves the first promotion's reindex
/// still running while the second lands. That task holds a snapshot taken when
/// its document was latest; writing the whole document back from it re-set
/// `is_latest`, leaving two releases of one source claiming the alias.
#[tokio::test]
async fn a_stale_reindex_snapshot_cannot_undo_a_later_demotion() {
    let env = common::TestEnv::start().await;

    env.repo
        .create_or_update(doc("api/only-in-old", "1.0.0", true))
        .await
        .unwrap();
    env.storage
        .put_object("docs/api_only-in-old.md", b"# Old\n\nbody".to_vec())
        .await
        .unwrap();

    // Snapshot taken while it is still latest — what the in-flight task holds.
    let stale = env
        .repo
        .find_all_by_slug("api/only-in-old")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(stale.is_latest);

    // A newer release lands and takes the alias.
    env.repo
        .create_or_update(doc("api/other", "1.2.0", false))
        .await
        .unwrap();
    env.repo
        .promote_release("assets-manager", "1.2.0")
        .await
        .unwrap();

    // The late task finishes and clears its flag.
    env.repo
        .clear_needs_reindex(&stale.slug, stale.release.as_deref())
        .await
        .unwrap();

    let after = env
        .repo
        .find_all_by_slug("api/only-in-old")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        !after.is_latest,
        "clearing the flag must not resurrect a demoted release"
    );
    assert!(!after.needs_reindex, "and must still clear the flag");

    let claiming: Vec<String> = env
        .repo
        .list_all()
        .await
        .unwrap()
        .into_iter()
        .filter(|d| d.source_id.as_deref() == Some("assets-manager") && d.is_latest)
        .map(|d| d.release.unwrap_or_default())
        .collect();
    assert_eq!(
        claiming,
        vec!["1.2.0".to_string()],
        "exactly one release may claim the alias"
    );
}

/// A reindex clears `needs_reindex` from a snapshot read long before. An ingest
/// that landed in between and failed to index has set the flag again, and the
/// late clear must not hide that failure.
#[tokio::test]
async fn a_reindex_clears_needs_reindex_only_if_the_document_is_unchanged() {
    let env = common::TestEnv::start().await;

    let mut flagged = doc("api/auth", "1.0.0", true);
    flagged.needs_reindex = true;
    env.repo.create_or_update(flagged).await.unwrap();
    let snapshot = env
        .repo
        .find_all_by_slug("api/auth")
        .await
        .unwrap()
        .pop()
        .unwrap();

    // A newer ingest also failed to index.
    let mut newer = snapshot.clone();
    newer.last_updated = snapshot.last_updated + chrono::Duration::seconds(5);
    env.repo.create_or_update(newer).await.unwrap();

    assert!(!env
        .repo
        .clear_needs_reindex_if_unchanged(&snapshot)
        .await
        .unwrap());
    let current = env
        .repo
        .find_all_by_slug("api/auth")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(current.needs_reindex, "the newer failure must stay flagged");

    // Unchanged since the snapshot: cleared.
    assert!(env
        .repo
        .clear_needs_reindex_if_unchanged(&current)
        .await
        .unwrap());
    let cleared = env
        .repo
        .find_all_by_slug("api/auth")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(!cleared.needs_reindex);
}

/// Hidden documents stay out of search: a promotion whose new release hides a
/// slug must remove that slug's entry rather than index the hidden copy.
#[tokio::test]
async fn promotion_reindex_removes_a_slug_the_new_release_hides() {
    let env = common::TestEnv::start().await;

    let visible = doc("api/secret", "1.0.0", true);
    let hidden = Document {
        is_hidden: true,
        ..doc("api/secret", "1.2.0", false)
    };
    env.repo.create_or_update(visible.clone()).await.unwrap();
    env.repo.create_or_update(hidden).await.unwrap();
    env.storage
        .put_object("docs/api_secret.md", b"# Secret\n\nbody".to_vec())
        .await
        .unwrap();
    env.search
        .index_document(&lekton::search::client::build_search_document(
            &visible, "# Secret",
        ))
        .await
        .unwrap();
    env.wait_for_search_indexing().await;
    assert_eq!(
        env.search.list_indexed_slugs().await.unwrap(),
        ["api/secret"]
    );

    let affected = env
        .repo
        .promote_release("assets-manager", "1.2.0")
        .await
        .unwrap();
    lekton::api::releases::reindex_promoted(
        env.repo.as_ref(),
        env.release_repo.as_ref(),
        "assets-manager",
        env.storage.as_ref(),
        Some(env.search.as_ref()),
        None,
        &affected,
    )
    .await;
    env.wait_for_search_indexing().await;

    assert!(
        env.search.list_indexed_slugs().await.unwrap().is_empty(),
        "the hidden copy must not be indexed"
    );
    let latest = env
        .repo
        .find_all_by_slug("api/secret")
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.is_latest)
        .unwrap();
    assert!(!latest.needs_reindex);
}

/// Archiving and promotion change what a document's index entries should be
/// without touching `last_updated`. A clear from a snapshot read before either
/// must not match: the flag has to stay for the next pass.
#[tokio::test]
async fn a_reindex_clear_does_not_match_after_archiving_or_promotion() {
    let env = common::TestEnv::start().await;

    // Archived after the snapshot was indexed.
    let mut flagged = doc("api/archived", "1.0.0", true);
    flagged.needs_reindex = true;
    env.repo.create_or_update(flagged).await.unwrap();
    let snapshot = env
        .repo
        .find_all_by_slug("api/archived")
        .await
        .unwrap()
        .pop()
        .unwrap();
    env.repo
        .set_archived("api/archived", Some("1.0.0"), true)
        .await
        .unwrap();
    assert!(!env
        .repo
        .clear_needs_reindex_if_unchanged(&snapshot)
        .await
        .unwrap());
    let current = env
        .repo
        .find_all_by_slug("api/archived")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(current.needs_reindex);

    // Promoted to latest (and flagged) after the snapshot was read.
    env.repo
        .create_or_update(doc("api/promoted", "1.0.0", true))
        .await
        .unwrap();
    env.repo
        .create_or_update(doc("api/promoted", "1.2.0", false))
        .await
        .unwrap();
    let snapshot = env
        .repo
        .find_all_by_slug("api/promoted")
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.release.as_deref() == Some("1.2.0"))
        .unwrap();
    env.repo
        .promote_release("assets-manager", "1.2.0")
        .await
        .unwrap();
    assert!(!env
        .repo
        .clear_needs_reindex_if_unchanged(&snapshot)
        .await
        .unwrap());
    let promoted = env
        .repo
        .find_all_by_slug("api/promoted")
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.release.as_deref() == Some("1.2.0"))
        .unwrap();
    assert!(promoted.is_latest && promoted.needs_reindex);
}
