use chrono::{DateTime, Duration, Utc};
use lekton::db::documentation_feedback_models::{
    DeliveryStatus, DocumentationFeedback, DocumentationFeedbackKind as Kind,
    DocumentationFeedbackStatus as Status, FeedbackDelivery,
};
use lekton::db::documentation_feedback_repository::{
    DocumentationFeedbackListParams as Params, DocumentationFeedbackPage,
    DocumentationFeedbackRepository, MongoDocumentationFeedbackRepository,
};
use mongodb::bson::{doc, Document};
use testcontainers::{runners::AsyncRunner, ContainerAsync};
use testcontainers_modules::mongo::Mongo;

struct Fixture {
    _mongo: ContainerAsync<Mongo>,
    documents: mongodb::Collection<Document>,
    repo: MongoDocumentationFeedbackRepository,
}

impl Fixture {
    async fn start() -> Self {
        let mongo = Mongo::default().start().await.unwrap();
        let port = mongo.get_host_port_ipv4(27017).await.unwrap();
        let db = mongodb::Client::with_uri_str(format!("mongodb://127.0.0.1:{port}"))
            .await
            .unwrap()
            .database("feedback_scope");
        Self {
            _mongo: mongo,
            documents: db.collection("documents"),
            repo: MongoDocumentationFeedbackRepository::new(&db),
        }
    }

    async fn document(&self, slug: &str, release: Option<&str>, source: Option<&str>) {
        let mut row = doc! { "slug": slug };
        if let Some(release) = release {
            row.insert("release", release);
        }
        if let Some(source) = source {
            row.insert("source_id", source);
        }
        self.documents.insert_one(row).await.unwrap();
    }
}

fn cutoff() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

fn feedback(id: &str, target: Option<&str>) -> DocumentationFeedback {
    bson::deserialize_from_document(doc! {
        "id": id, "kind": "improvement", "status": "open",
        "title": "Fix [API]", "summary": "Example", "created_by": "reporter",
        "created_at": bson::DateTime::from_chrono(cutoff() - Duration::days(2)),
        "target_resource_uri": target,
    })
    .unwrap()
}

fn stale(id: &str, target: Option<&str>, deliveries: &[&str]) -> DocumentationFeedback {
    let mut item = feedback(id, target);
    let at = cutoff() - Duration::days(1);
    item.claim("agent", at).unwrap();
    for (index, source) in deliveries.iter().enumerate() {
        item.add_delivery(
            "agent",
            FeedbackDelivery {
                id: format!("{id}-{index}"),
                source_id: (*source).into(),
                status: DeliveryStatus::Pending,
                pull_request_url: None,
                created_by: "agent".into(),
                created_at: at,
                completion: None,
            },
        )
        .unwrap();
    }
    item
}

fn assert_page(page: &DocumentationFeedbackPage, total: u64, ids: &[&str]) {
    assert_eq!(page.total, total);
    assert_eq!(
        page.items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ids
    );
}

#[tokio::test]
async fn target_scope_precedes_count_and_pagination_and_combines_with_list_filters() {
    let env = Fixture::start().await;
    env.document("guide/api", None, Some("a")).await;
    env.document("elsewhere", None, Some("b")).await;
    env.document("manual", None, None).await;
    env.document(" ", None, Some("a")).await;
    env.document("wildcard", None, Some("*")).await;
    let repo = &env.repo;
    let a = ["a".to_string()];
    let target = Some("lekton://docs/guide/api");

    // Each excluded row has both a related resource and a delivery in scope.
    for (id, uri) in [
        ("foreign", Some("lekton://docs/elsewhere")),
        ("orphan", Some("lekton://docs/gone")),
        ("manual", Some("lekton://docs/manual")),
        ("none", None),
        ("invalid", Some("https://docs/guide/api")),
        ("blank", Some("lekton://docs/ ")),
        ("padded", Some("lekton://docs/guide/api ")),
        ("bad-source", Some("lekton://docs/wildcard")),
    ] {
        let mut item = stale(id, uri, &["a"]);
        item.related_resources
            .push("lekton://docs/guide/api".into());
        item.created_at = cutoff();
        repo.create(item).await.unwrap();
    }

    // Reverse insertion order for the tie. A foreign delivery does not hide a target.
    repo.create(stale("z", target, &["b"])).await.unwrap();
    repo.create(stale("x", target, &["b"])).await.unwrap();
    let mut newest = feedback("y", target);
    newest.created_at = cutoff() - Duration::hours(1);
    newest.kind = Kind::MissingInfo;
    repo.create(newest).await.unwrap();

    let mut params = Params {
        per_page: 2,
        ..Default::default()
    };
    assert_eq!(repo.list(params.clone()).await.unwrap().total, 11);
    assert_page(
        &repo
            .list_scoped(params.clone(), &["*".into()])
            .await
            .unwrap(),
        0,
        &[],
    );
    assert_page(
        &repo.list_scoped(params.clone(), &[]).await.unwrap(),
        0,
        &[],
    );
    for (index, ids) in [&["y", "x"][..], &["z"], &[]].into_iter().enumerate() {
        params.page = index as u64;
        let page = repo.list_scoped(params.clone(), &a).await.unwrap();
        assert_eq!((page.page, page.per_page), (index as u64, 2));
        assert_page(&page, 3, ids);
    }

    let mut filtered = Params {
        query: Some(" [api] ".into()),
        search_references: false,
        kind: Some(Kind::Improvement),
        status: Some(Status::InProgress),
        delivery_source_id: Some("b".into()),
        page: 1,
        per_page: 1,
    };
    assert_page(
        &repo.list_scoped(filtered.clone(), &a).await.unwrap(),
        2,
        &["z"],
    );
    filtered.query = Some("unmatched".into());
    assert_page(
        &repo.list_scoped(filtered.clone(), &a).await.unwrap(),
        0,
        &[],
    );
    filtered.query = None;
    filtered.delivery_source_id = Some("a".into());
    assert_page(&repo.list_scoped(filtered, &a).await.unwrap(), 0, &[]);
    assert_eq!(
        repo.reopen_stale_claims_scoped(cutoff(), &a).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn all_releases_must_agree_on_one_current_owner_for_listing_and_reopening() {
    let env = Fixture::start().await;
    let repo = &env.repo;
    let a = ["a".to_string()];
    let b = ["b".to_string()];
    let both = ["a".to_string(), "b".to_string()];
    for (slug, second) in [("same", Some("a")), ("mixed", Some("b")), ("missing", None)] {
        env.document(slug, Some("v1"), Some("a")).await;
        env.document(slug, Some("v2"), second).await;
        repo.create(stale(slug, Some(&format!("lekton://docs/{slug}")), &[]))
            .await
            .unwrap();
    }
    assert_page(
        &repo.list_scoped(Params::default(), &both).await.unwrap(),
        1,
        &["same"],
    );
    assert_page(
        &repo.list_scoped(Params::default(), &a).await.unwrap(),
        1,
        &["same"],
    );
    env.documents
        .update_many(
            doc! { "slug": "same" },
            doc! { "$set": { "source_id": "b" } },
        )
        .await
        .unwrap();
    assert_page(
        &repo.list_scoped(Params::default(), &a).await.unwrap(),
        0,
        &[],
    );
    assert_page(
        &repo.list_scoped(Params::default(), &b).await.unwrap(),
        1,
        &["same"],
    );
    assert_eq!(
        repo.reopen_stale_claims_scoped(cutoff(), &a).await.unwrap(),
        0
    );
    assert_eq!(
        repo.reopen_stale_claims_scoped(cutoff(), &both)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        repo.find_by_id("same").await.unwrap().unwrap().status,
        Status::Open
    );
    assert_eq!(repo.reopen_stale_claims(cutoff()).await.unwrap(), 2);
}

#[tokio::test]
async fn scoped_reopening_checks_the_whole_claim_and_only_cancels_granted_pending_deliveries() {
    let env = Fixture::start().await;
    env.document("guide", None, Some("a")).await;
    let repo = &env.repo;
    let a = ["a".to_string()];
    let target = Some("lekton://docs/guide");
    let mut mixed = stale("mixed", target, &["a", "b"]);
    mixed.submit_for_review("agent").unwrap();
    repo.create(mixed).await.unwrap();
    let mut review = stale("review", target, &["a", "b"]);
    review.deliveries[1].status = DeliveryStatus::Completed;
    review.submit_for_review("agent").unwrap();
    repo.create(review.clone()).await.unwrap();
    repo.create(stale("active", target, &[])).await.unwrap();
    let mut fresh = stale("fresh", target, &["a"]);
    fresh.claimed_at = Some(cutoff());
    repo.create(fresh).await.unwrap();
    let mut resolved = stale("resolved", target, &[]);
    resolved.status = Status::Resolved;
    repo.create(resolved).await.unwrap();

    assert_eq!(
        repo.reopen_stale_claims_scoped(cutoff(), &[])
            .await
            .unwrap(),
        0
    );
    let (one, two) = tokio::join!(
        repo.reopen_stale_claims_scoped(cutoff(), &a),
        repo.reopen_stale_claims_scoped(cutoff(), &a)
    );
    assert_eq!(one.unwrap() + two.unwrap(), 2);
    assert!(!repo.save_if_unchanged(review).await.unwrap());
    let reopened = repo.find_by_id("review").await.unwrap().unwrap();
    assert_eq!(reopened.status, Status::Open);
    assert_eq!(reopened.revision, 1);
    assert!(reopened.claimed_at.is_none() && reopened.claimed_by.is_none());
    assert_eq!(reopened.deliveries[0].status, DeliveryStatus::Cancelled);
    assert_eq!(reopened.deliveries[1].status, DeliveryStatus::Completed);
    assert_eq!(
        repo.find_by_id("active").await.unwrap().unwrap().status,
        Status::Open
    );
    let mixed = repo.find_by_id("mixed").await.unwrap().unwrap();
    assert_eq!(mixed.status, Status::InReview);
    assert_eq!(mixed.revision, 0);
    assert_eq!(mixed.claimed_by.as_deref(), Some("agent"));
    assert!(mixed
        .deliveries
        .iter()
        .all(|d| d.status == DeliveryStatus::Pending));

    let both = ["a".to_string(), "b".to_string()];
    assert_eq!(
        repo.reopen_stale_claims_scoped(cutoff(), &both)
            .await
            .unwrap(),
        1
    );
    let mixed = repo.find_by_id("mixed").await.unwrap().unwrap();
    assert!(mixed
        .deliveries
        .iter()
        .all(|d| d.status == DeliveryStatus::Cancelled));
    assert_eq!(
        repo.find_by_id("fresh").await.unwrap().unwrap().status,
        Status::InProgress
    );
    assert_eq!(
        repo.find_by_id("resolved").await.unwrap().unwrap().status,
        Status::Resolved
    );
}
