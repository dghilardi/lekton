//! A chat turn over HTTP while its retrieval is slow or fails.

use crate::common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::{get, post};
use axum::Router;
use lekton::db::chat_repository::MongoChatRepository;
use lekton::error::AppError;
use lekton::rag::{
    chat::ChatService,
    embedding::{EmbedPurpose, EmbeddingService},
    retrieval::RetrievalEngine,
    vectorstore::QdrantVectorStore,
};
use lekton::usage::{guard, UsageKey};
use serde_json::{json, Value};

/// How each question's embedding goes, in order. Retrieval never gets further.
struct ScriptedEmbedding(Mutex<VecDeque<Result<(), AppError>>>);

#[async_trait::async_trait]
impl EmbeddingService for ScriptedEmbedding {
    async fn embed(
        &self,
        _: &UsageKey,
        _: EmbedPurpose,
        _: &[String],
    ) -> Result<Vec<Vec<f32>>, AppError> {
        let step = self.0.lock().unwrap().pop_front().expect("scripted step");
        match step {
            Ok(()) => std::future::pending().await,
            Err(error) => Err(error),
        }
    }
}

/// The next event of a chat response, or `None` when the stream ends.
async fn next_event(response: &mut reqwest::Response) -> Option<Value> {
    let mut text = String::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(10), response.chunk())
            .await
            .expect("no event within 10 seconds")
            .unwrap()?;
        text.push_str(std::str::from_utf8(&chunk).unwrap());
        if text.ends_with("\n\n") {
            let data = text.trim().strip_prefix("data:").expect("one data event");
            return Some(serde_json::from_str(data).unwrap());
        }
    }
}

#[tokio::test]
async fn a_turn_streams_before_retrieval_ends_and_frees_its_slot_when_stopped_or_failed() {
    let env = common::TestEnv::start().await;
    let chat_repo = Arc::new(MongoChatRepository::new(&env.db));
    // Process-wide, but per caller, and no other test here asks for an answer.
    guard::install(guard::LlmGuard::new(
        1,
        0.0,
        chrono::Utc::now().date_naive(),
    ));

    let mut app: lekton::config::AppConfig = config::Config::builder()
        .add_source(config::File::from_str(
            include_str!("../../config/default.toml"),
            config::FileFormat::Toml,
        ))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap();
    app.rag.llm.url = "http://unused.invalid/v1".into();
    app.rag.llm.model = "unused-chat".into();
    let engine = RetrievalEngine::from_rag_config(
        &app.rag,
        Arc::new(ScriptedEmbedding(Mutex::new(VecDeque::from([
            Ok(()),
            Err(AppError::TooManyRequests("Try again in a moment.".into())),
            Err(AppError::Internal("connection to 10.0.0.1 refused".into())),
        ])))),
        Arc::new(QdrantVectorStore::new("http://localhost:6334", "unused").unwrap()),
        None,
        None,
        None,
        true,
    );
    let chat = ChatService::from_rag_config(&app.rag, chat_repo.clone(), Arc::new(engine))
        .await
        .unwrap();

    let mut state = env.app_state.clone();
    state.chat_repo = Some(chat_repo);
    state.chat_service = Some(Arc::new(chat));
    let router = Router::new()
        .route("/chat", post(lekton::api::rag::chat_handler))
        .route(
            "/sessions/{id}/stop",
            post(lekton::api::rag::stop_answer_handler),
        )
        .route(
            "/sessions/{id}/messages",
            get(lekton::api::rag::get_session_messages_handler),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let user = env
        .create_test_user("chat-reader", "reader@example.test", false)
        .await;
    let cookie = env.auth_cookie(&user).to_string();
    let client = reqwest::Client::new();
    let ask = |body: Value| {
        client
            .post(format!("{url}/chat"))
            .header("cookie", &cookie)
            .json(&body)
            .send()
    };

    // The response starts while the retrieval is still running.
    let mut answer = ask(json!({ "message": "How do I deploy?" })).await.unwrap();
    assert_eq!(answer.status(), 200);
    let event = next_event(&mut answer).await.unwrap();
    assert_eq!(event["type"], "session");
    let session = event["session_id"].as_str().unwrap().to_string();
    // The running turn holds the caller's only slot.
    let refused = ask(json!({ "message": "And meanwhile?" })).await.unwrap();
    assert_eq!(refused.status(), 429);

    let stop = client
        .post(format!("{url}/sessions/{session}/stop"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(
        stop.json::<Value>().await.unwrap(),
        json!({ "stopped": true })
    );
    let done = next_event(&mut answer).await.unwrap();
    assert_eq!(
        (&done["type"], &done["status"]),
        (&json!("done"), &json!("stopped"))
    );
    assert_eq!(next_event(&mut answer).await, None);

    // Stopped and failed turns free the slot and can be regenerated. Only
    // throttling is explained to the reader.
    let mut unfinished = done["message_id"].clone();
    for message in [
        "Try again in a moment.",
        "The answer could not be prepared. Please try again.",
    ] {
        let mut answer = ask(json!({
            "session_id": session,
            "regenerate_message_id": unfinished,
        }))
        .await
        .unwrap();
        assert_eq!(answer.status(), 200);
        assert_eq!(next_event(&mut answer).await.unwrap()["type"], "session");
        assert_eq!(
            next_event(&mut answer).await.unwrap(),
            json!({ "type": "error", "message": message })
        );
        let done = next_event(&mut answer).await.unwrap();
        assert_eq!(
            (&done["type"], &done["status"]),
            (&json!("done"), &json!("error"))
        );
        assert_eq!(next_event(&mut answer).await, None);
        unfinished = done["message_id"].clone();
    }

    let messages: Value = client
        .get(format!("{url}/sessions/{session}/messages"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let saved: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["role"].as_str().unwrap(), m["status"].as_str().unwrap()))
        .collect();
    assert_eq!(saved, [("user", "complete"), ("assistant", "error")]);
    assert_eq!(messages[1]["id"], unfinished);
}
