use std::sync::atomic::{AtomicU64, Ordering};

use crate::components::LektonMark;
use leptos::portal::Portal;
use leptos::prelude::StoredValue;
use leptos::prelude::*;
use serde::{Deserialize, Serialize};

/// Monotonic counter for generating stable client-side message IDs.
/// Prevents key collisions when the same text is sent more than once in a session.
static CLIENT_MSG_COUNTER: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "hydrate")]
const STREAM_RENDER_THROTTLE_MS: u32 = 50;

/// Query parameter of the "Let Me Lekton That For You" easter egg: opening
/// `/chat?lmltfy=<question>` shows a fake cursor typing and sending the question.
#[cfg(feature = "hydrate")]
const LMLTFY_PARAM: &str = "lmltfy";
/// Same as [`LMLTFY_PARAM`], with the question URL-safe base64 encoded so the
/// link does not give it away. Takes precedence when both are present.
#[cfg(feature = "hydrate")]
const LMLTFY_BASE64_PARAM: &str = "lmltfy64";
/// Longest question the easter egg types out; longer ones are truncated.
#[cfg(any(feature = "hydrate", test))]
const LMLTFY_MAX_CHARS: usize = 300;

/// The question to type for a raw `lmltfy` value, if there is one.
#[cfg(any(feature = "hydrate", test))]
fn lmltfy_question(raw: Option<String>) -> Option<String> {
    let question: String = raw?.trim().chars().take(LMLTFY_MAX_CHARS).collect();
    (!question.is_empty()).then_some(question)
}

/// The raw question carried by a link: the decoded `lmltfy64` value if there
/// is one (None if it is not URL-safe base64 of UTF-8 text), else `lmltfy`.
#[cfg(any(feature = "hydrate", test))]
fn lmltfy_raw(plain: Option<String>, encoded: Option<String>) -> Option<String> {
    use base64::engine::{general_purpose::URL_SAFE_NO_PAD, Engine as _};

    let Some(encoded) = encoded else {
        return plain;
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded.trim().trim_end_matches('='))
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn next_client_msg_id() -> String {
    format!(
        "client-{}",
        CLIENT_MSG_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

use crate::app::BudgetStatus;
use crate::auth::refresh_client::with_auth_retry;
use crate::components::MarkdownContent;
use crate::db::chat_models::{
    link_citations, parse_citations, source_listing, ChatMessageStatus, SourceListing,
    SourceListingKind, SourceReference,
};
use crate::rendering::markdown::render_markdown_escaped as render_markdown;

/// Feedback state on a single assistant message.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiFeedback {
    pub rating: String, // "positive" | "negative"
    pub comment: Option<String>,
}

/// A single completed message in the chat UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiMessage {
    /// Server-assigned message ID; None for locally-added user messages
    /// (before the session is confirmed) and for legacy loaded messages
    /// that pre-date this field.
    pub id: Option<String>,
    pub role: String,
    pub content: String,
    pub sources: Option<Vec<SourceReference>>,
    /// Current feedback given by the user for this message, if any.
    pub feedback: Option<UiFeedback>,
    /// How the answer ended. An unfinished answer is flagged and can be
    /// regenerated instead of passing for a complete one.
    #[serde(default)]
    pub status: ChatMessageStatus,
    /// Source numbers the answer cites; `None` for answers saved before
    /// citations, which list every source.
    #[serde(default)]
    pub cited_sources: Option<Vec<u32>>,
}

/// Session summary for the sidebar.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    /// RFC 3339 time of the last message, shown so similar titles can be told apart.
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Copy)]
pub struct ChatContext {
    pub messages: RwSignal<Vec<UiMessage>>,
    pub session_id: RwSignal<Option<String>>,
    pub sessions: RwSignal<Vec<SessionSummary>>,
    pub is_loading: RwSignal<bool>,
    pub streaming_content: RwSignal<String>,
    pub streaming_sources: RwSignal<Vec<SourceReference>>,
    pub error_msg: RwSignal<Option<String>>,
}

impl ChatContext {
    pub fn new() -> Self {
        Self {
            messages: RwSignal::new(Vec::new()),
            session_id: RwSignal::new(None),
            sessions: RwSignal::new(Vec::new()),
            is_loading: RwSignal::new(false),
            streaming_content: RwSignal::new(String::new()),
            streaming_sources: RwSignal::new(Vec::new()),
            error_msg: RwSignal::new(None),
        }
    }
}

impl Default for ChatContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Keeps the open conversation in the page's address, so that it survives a
/// reload and can be bookmarked.
#[cfg(feature = "hydrate")]
fn keep_session_in_address(session_id: RwSignal<Option<String>>) {
    use gloo_timers::future::TimeoutFuture;

    let route = leptos_router::hooks::use_location();
    let navigate = leptos_router::hooks::use_navigate();
    Effect::new(move |_| {
        let session = session_id.get();
        // The link to the chat in the header drops the parameter. Read, not only
        // tracked: a memo nobody read would miss the change.
        let _ = route.search.get();
        let navigate = navigate.clone();
        leptos::task::spawn_local(async move {
            let address = window().location();
            // The browser's address changes after the route does: replaced too
            // early, it would take the place of the page just left.
            loop {
                if route.pathname.try_get_untracked().as_deref() != Some("/chat") {
                    return;
                }
                if address.pathname().is_ok_and(|path| path == "/chat") {
                    break;
                }
                TimeoutFuture::new(20).await;
            }
            let Ok(params) = address
                .search()
                .and_then(|search| web_sys::UrlSearchParams::new_with_str(&search))
            else {
                return;
            };
            if session_id.get_untracked() != session || params.get("session") == session {
                return;
            }
            match &session {
                Some(session) => params.set("session", session),
                None => params.delete("session"),
            }
            let search = String::from(params.to_string());
            let separator = if search.is_empty() { "" } else { "?" };
            navigate(
                &format!("/chat{separator}{search}"),
                leptos_router::NavigateOptions {
                    replace: true,
                    scroll: false,
                    ..Default::default()
                },
            );
        });
    });
}

#[component]
pub fn ChatPage() -> impl IntoView {
    #[allow(unused_variables)]
    let context = use_context::<ChatContext>().expect("ChatContext not found");

    // Load sessions on mount; if a `session` query param is present (deep-link,
    // e.g. "View session" from the profile feedback list), open that session.
    #[cfg(feature = "hydrate")]
    {
        use leptos::task::spawn_local;
        let sessions = context.sessions;
        let messages = context.messages;
        let session_id = context.session_id;
        let deep_link_session = leptos_router::hooks::use_query_map()
            .read_untracked()
            .get("session");
        spawn_local(async move {
            if let Ok(list) = fetch_sessions().await {
                sessions.set(list);
            }
        });
        if let Some(sid) = deep_link_session {
            session_id.set(Some(sid.clone()));
            messages.set(Vec::new());
            let error_msg = context.error_msg;
            spawn_local(async move {
                match fetch_session_messages(&sid).await {
                    Ok(msgs) => messages.set(msgs),
                    Err(e) if e.ends_with("404") => {
                        session_id.set(None);
                        error_msg.set(Some(
                            "This conversation was deleted or belongs to another account.".into(),
                        ));
                    }
                    Err(e) => error_msg.set(Some(e)),
                }
            });
        }
        keep_session_in_address(session_id);
    }

    let current_user = use_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();
    let is_logged_in = move || current_user.map(|sig| sig.get().is_some()).unwrap_or(false);
    let login_href = crate::components::use_login_href();

    view! {
        <leptos_meta::Title text=crate::components::page_title(&["Chat"]) />
        <Show when=is_logged_in fallback=move || view! {
            <crate::components::StatePanel
                kind=crate::components::PageState::SignIn
                title="Sign in to use the assistant"
                message="The assistant answers from the documentation your account can read. You will come back here after signing in."
            >
                <a href=move || login_href.get() class="btn btn-primary">"Sign in"</a>
            </crate::components::StatePanel>
        }>
            <div class="h-full flex flex-col">
                <ChatContent />
            </div>
        </Show>
    }
}

#[component]
fn ChatContent() -> impl IntoView {
    let context = use_context::<ChatContext>().expect("ChatContext not found");
    let messages = context.messages;
    #[allow(unused_variables)]
    let session_id = context.session_id;
    let is_loading = context.is_loading;
    let streaming_content = context.streaming_content;
    let streaming_sources = context.streaming_sources;
    let error_msg = context.error_msg;
    let (streaming_html, set_streaming_html) = signal(String::new());
    #[cfg(feature = "hydrate")]
    let stream_render_version = RwSignal::new(0_u64);

    let (input, set_input) = signal(String::new());
    let textarea_ref = NodeRef::<leptos::html::Textarea>::new();
    // Keep the newest text in view while answering, unless the reader has
    // scrolled up to read something else.
    let messages_ref = NodeRef::<leptos::html::Div>::new();
    let follow_answer = RwSignal::new(true);
    let stopping = RwSignal::new(false);
    // Set by the first event of a turn: from then on the server can stop it,
    // even while it is still searching.
    let turn_started = RwSignal::new(false);
    let can_stop = Signal::derive(move || is_loading.get() && turn_started.get());
    let send_button_ref = NodeRef::<leptos::html::Button>::new();
    // Position (viewport px) and pressed state of the lmltfy fake cursor.
    let cursor_pos = RwSignal::new(None::<(f64, f64)>);
    let cursor_pressed = RwSignal::new(false);

    // Budget standing, re-read whenever a turn finishes. Resolves to None on an
    // instance that does not enforce budgets, and the indicator stays hidden.
    let budget = LocalResource::new(move || {
        // Re-runs on every change to the loading flag, which covers both the
        // start and the end of a turn.
        let _ = is_loading.get();
        with_auth_retry(crate::app::get_my_budget)
    });

    Effect::new(move || {
        let _ = streaming_html.get();
        let _ = messages.with(Vec::len);
        let _ = is_loading.get();
        #[cfg(feature = "hydrate")]
        if let Some(el) = messages_ref
            .get_untracked()
            .filter(|_| follow_answer.get_untracked())
        {
            el.set_scroll_top(el.scroll_height());
        }
    });

    let stop_answer = move || {
        let Some(sid) = session_id.get_untracked() else {
            return;
        };
        stopping.set(true);
        #[cfg(feature = "hydrate")]
        leptos::task::spawn_local(async move {
            // The stream then ends with the part already written, saved as stopped.
            if let Err(e) = fetch_stop_answer(&sid).await {
                error_msg.set(Some(format!("Could not stop the answer: {e}")));
            }
        });
        #[cfg(not(feature = "hydrate"))]
        let _ = sid;
    };

    Effect::new(move || {
        let content = streaming_content.get();
        if content.is_empty() {
            set_streaming_html.set(String::new());
            return;
        }

        #[cfg(feature = "hydrate")]
        {
            let version = stream_render_version.get_untracked().wrapping_add(1);
            stream_render_version.set(version);

            leptos::task::spawn_local(async move {
                gloo_timers::future::TimeoutFuture::new(STREAM_RENDER_THROTTLE_MS).await;
                if stream_render_version.get_untracked() == version {
                    let sources = streaming_sources.get_untracked();
                    set_streaming_html.set(render_answer(&content, &sources));
                }
            });
        }

        #[cfg(not(feature = "hydrate"))]
        {
            let sources = streaming_sources.get_untracked();
            set_streaming_html.set(render_answer(&content, &sources));
        }
    });

    // Streams one turn — a new question, or a regeneration of an unfinished
    // answer — and commits the result. A partial answer keeps its status, so
    // it is never shown as complete.
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let run_turn = move |message: String, regenerate_message_id: Option<String>| {
        error_msg.set(None);
        streaming_content.set(String::new());
        streaming_sources.set(Vec::new());
        is_loading.set(true);
        stopping.set(false);
        turn_started.set(false);
        follow_answer.set(true);

        #[cfg(feature = "hydrate")]
        {
            use leptos::task::spawn_local;
            spawn_local(async move {
                match fetch_chat_stream(context, turn_started, message, regenerate_message_id).await
                {
                    Ok(outcome) => {
                        let content = streaming_content.get_untracked();
                        if !content.is_empty() || !outcome.status.is_complete() {
                            let sources = optional_sources(streaming_sources.get_untracked());
                            // The server parses the saved answer; a stream that
                            // broke before `done` is parsed the same way here.
                            let cited_sources = outcome.cited_sources.unwrap_or_else(|| {
                                parse_citations(&content, sources.as_ref().map_or(0, Vec::len))
                            });
                            messages.update(|msgs| {
                                msgs.push(UiMessage {
                                    id: outcome.message_id,
                                    role: "assistant".into(),
                                    content,
                                    sources,
                                    feedback: None,
                                    status: outcome.status,
                                    cited_sources: Some(cited_sources),
                                });
                            });
                        }
                        error_msg.set(outcome.error);
                    }
                    Err(e) => error_msg.set(Some(e)),
                }
                streaming_content.set(String::new());
                streaming_sources.set(Vec::new());
                is_loading.set(false);
            });
        }
    };

    let send_message = move || {
        let msg = input.get_untracked().trim().to_string();
        if msg.is_empty() || is_loading.get_untracked() {
            return;
        }

        set_input.set(String::new());
        // Reset textarea height
        #[cfg(feature = "hydrate")]
        if let Some(el) = textarea_ref.get() {
            let style = web_sys::HtmlElement::style(el.as_ref());
            let _ = style.set_property("height", "auto");
        }

        // Add user message to completed messages list with a stable client-side ID.
        messages.update(|msgs| {
            msgs.push(UiMessage {
                id: Some(next_client_msg_id()),
                role: "user".into(),
                content: msg.clone(),
                sources: None,
                feedback: None,
                status: ChatMessageStatus::Complete,
                cited_sources: None,
            });
        });

        run_turn(msg, None);
    };

    // Replace an unfinished answer: the server asks its question again.
    let regenerate = Callback::new(move |message_id: String| {
        if is_loading.get_untracked() {
            return;
        }
        messages.update(|msgs| msgs.retain(|m| m.id.as_deref() != Some(message_id.as_str())));
        run_turn(String::new(), Some(message_id));
    });

    // The stream broke before the server confirmed the answer. The server
    // keeps generating after a disconnect, so reloading usually shows it.
    let reload_session = Callback::new(move |_: ()| {
        #[cfg(feature = "hydrate")]
        if let Some(sid) = session_id.get_untracked() {
            leptos::task::spawn_local(async move {
                match fetch_session_messages(&sid).await {
                    Ok(msgs) => messages.set(msgs),
                    Err(e) => error_msg.set(Some(e)),
                }
            });
        }
    });

    #[cfg(feature = "hydrate")]
    if let Some(question) = {
        let query = leptos_router::hooks::use_query_map().read_untracked();
        lmltfy_question(lmltfy_raw(
            query.get(LMLTFY_PARAM),
            query.get(LMLTFY_BASE64_PARAM),
        ))
    } {
        use gloo_timers::future::TimeoutFuture;

        // Consume the link, so reloading the page does not send the question again.
        let window = leptos::prelude::window();
        if let (Ok(href), Ok(history)) = (window.location().href(), window.history()) {
            if let Ok(url) = web_sys::Url::new(&href) {
                url.search_params().delete(LMLTFY_PARAM);
                url.search_params().delete(LMLTFY_BASE64_PARAM);
                let state = history.state().unwrap_or(wasm_bindgen::JsValue::NULL);
                let _ = history.replace_state_with_url(&state, "", Some(&url.href()));
            }
        }

        leptos::task::spawn_local(async move {
            // Viewport centre of an element, or None once the chat has been
            // unmounted.
            let aim = |el: Option<web_sys::Element>| {
                let rect = el?.get_bounding_client_rect();
                Some((
                    rect.left() + rect.width() / 2.0,
                    rect.top() + rect.height() / 2.0,
                ))
            };
            let textarea = || textarea_ref.try_get_untracked().flatten();
            let click = || async move {
                cursor_pressed.set(true);
                TimeoutFuture::new(150).await;
                cursor_pressed.set(false);
            };

            // Let the page settle, then drop the cursor in the upper middle.
            TimeoutFuture::new(600).await;
            let width = window
                .inner_width()
                .ok()
                .and_then(|w| w.as_f64())
                .unwrap_or(800.0);
            let height = window
                .inner_height()
                .ok()
                .and_then(|h| h.as_f64())
                .unwrap_or(600.0);
            cursor_pos.set(Some((width / 2.0, height / 4.0)));
            TimeoutFuture::new(400).await;

            let Some(target) = aim(textarea().map(Into::into)) else {
                return;
            };
            cursor_pos.set(Some(target));
            TimeoutFuture::new(1300).await;
            click().await;
            let Some(el) = textarea() else { return };
            let _ = el.focus();

            for ch in question.chars() {
                set_input.update(|text| text.push(ch));
                if let Some(el) = textarea() {
                    autosize_textarea(&el);
                }
                TimeoutFuture::new(40 + (js_sys::Math::random() * 90.0) as u32).await;
            }
            TimeoutFuture::new(400).await;

            let button = send_button_ref.try_get_untracked().flatten();
            let Some(target) = aim(button.map(Into::into)) else {
                return;
            };
            cursor_pos.set(Some(target));
            TimeoutFuture::new(900).await;
            click().await;
            send_message();
            TimeoutFuture::new(500).await;
            cursor_pos.set(None);
        });
    }

    view! {
        <div class="flex flex-col h-full bg-base-100">
            <Show when=move || cursor_pos.get().is_some() fallback=|| ()>
                // Portalled to <body>: an ancestor with a transform would otherwise
                // become the containing block of this `fixed` overlay and offset it.
                <Portal>
                    <div
                        class="fixed left-0 top-0 z-[9999] pointer-events-none drop-shadow-md transition-transform duration-[1200ms] ease-in-out"
                        style=move || {
                            // The arrow tip sits at (4, 2) inside the icon.
                            let (x, y) = cursor_pos.get().unwrap_or_default();
                            format!("transform: translate({}px, {}px);", x - 4.0, y - 2.0)
                        }
                    >
                        <svg
                            width="24"
                            height="24"
                            viewBox="0 0 24 24"
                            class="origin-[4px_2px] transition-transform duration-100"
                            class:scale-75=move || cursor_pressed.get()
                        >
                            <path d="M4 2v17l4.5-4.5 3 6.5 2.5-1-3-6.5H17z" fill="white" stroke="black" stroke-width="1.5" stroke-linejoin="round"/>
                        </svg>
                    </div>
                </Portal>
            </Show>
            // Main chat area
            <div class="flex-1 flex flex-col min-w-0 overflow-hidden">

                // Messages
                <div
                    class="flex-1 overflow-y-auto px-4 py-6 md:p-8 space-y-6"
                    node_ref=messages_ref
                    on:scroll=move |_| {
                        #[cfg(feature = "hydrate")]
                        if let Some(el) = messages_ref.get_untracked() {
                            let from_bottom = el.scroll_height() - el.scroll_top() - el.client_height();
                            follow_answer.set(from_bottom < 80);
                        }
                    }
                >
                    <Show when=move || messages.get().is_empty() fallback=|| ()>
                        <div class="flex items-center justify-center h-full">
                            <div class="text-center max-w-md space-y-6">
                                <div class="w-16 h-16 bg-primary/10 rounded-2xl flex items-center justify-center mx-auto text-primary shadow-inner">
                                    <svg class="w-8 h-8" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/></svg>
                                </div>
                                <div class="space-y-2">
                                    <h2 class="text-2xl font-bold tracking-tight">"AI Assistant"</h2>
                                    <p class="text-base-content/65">"Ask anything about the documentation you can read."</p>
                                </div>
                            </div>
                        </div>
                    </Show>

                    <For
                        each=move || {
                            let msgs = messages.get();
                            msgs.into_iter().enumerate().collect::<Vec<_>>()
                        }
                        key=|(_, msg)| {
                            msg.id.clone().unwrap_or_else(|| format!("{}-{}", msg.role, msg.content))
                        }
                        children=move |(idx, msg)| {
                            let is_user = msg.role == "user";
                            let msg_id = msg.id.clone();
                            let status = msg.status;
                            let is_last = Signal::derive(move || messages.with(|m| m.len() == idx + 1));
                            let notice_id = msg.id.clone();
                            let initial_feedback = msg.feedback.clone();
                            let msg_sources = msg.sources.clone();
                            let cited_sources = msg.cited_sources.clone();
                            view! {
                                <div class=format!(
                                    "flex w-full group {}",
                                    if is_user { "justify-end" } else { "justify-start" }
                                )>
                                    <div class=format!(
                                        "flex max-w-[85%] md:max-w-[75%] gap-3 {}",
                                        if is_user { "flex-row-reverse" } else { "flex-row" }
                                    )>
                                        // Avatar
                                        <div class=format!(
                                            "w-8 h-8 rounded-lg flex-shrink-0 flex items-center justify-center shadow-sm {}",
                                            if is_user { "bg-primary text-primary-content" } else { "bg-base-300 text-base-content" }
                                        )>
                                            {if is_user {
                                                view! { <svg class="w-4 h-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/></svg> }.into_any()
                                            } else {
                                                view! { <LektonMark class="w-4 h-4"/> }.into_any()
                                            }}
                                        </div>

                                        // Bubble + feedback
                                        <div class="flex flex-col gap-1">
                                            <div class=format!(
                                                "px-4 py-2.5 rounded-2xl shadow-sm text-[15px] leading-relaxed relative {}",
                                                if is_user {
                                                    "bg-primary text-primary-content rounded-tr-none"
                                                } else {
                                                    "bg-base-200/80 text-base-content border border-base-200 rounded-tl-none prose prose-sm max-w-none prose-headings:text-base-content prose-p:text-base-content/90"
                                                }
                                            )>
                                                {if is_user {
                                                    view! { <div class="whitespace-pre-wrap">{msg.content.clone()}</div> }.into_any()
                                                } else if msg.content.is_empty() {
                                                    view! { <p class="italic text-base-content/70">"No answer was received."</p> }.into_any()
                                                } else {
                                                    view! { <MarkdownContent html=render_answer(&msg.content, msg_sources.as_deref().unwrap_or_default()) /> }.into_any()
                                                }}
                                            </div>

                                            {(!is_user && !status.is_complete()).then(|| view! {
                                                <UnfinishedAnswerNotice
                                                    status=status
                                                    message_id=notice_id.clone()
                                                    is_last=is_last
                                                    is_loading=is_loading
                                                    on_regenerate=regenerate
                                                    on_reload=reload_session
                                                />
                                            })}

                                            {if is_user {
                                                view! { <div></div> }.into_any()
                                            } else if let Some(sources) = msg_sources.clone().filter(|sources| !sources.is_empty()) {
                                                let listing = source_listing(&sources, cited_sources.as_deref());
                                                view! { <SourceReferencesBlock listing=listing /> }.into_any()
                                            } else {
                                                view! { <div></div> }.into_any()
                                            }}

                                            // Feedback bar — only for complete assistant messages with a known ID
                                            {if !is_user && status.is_complete() {
                                                if let Some(mid) = msg_id {
                                                    view! {
                                                        <MessageFeedbackBar
                                                            message_id=mid
                                                            initial_feedback=initial_feedback
                                                            messages=messages
                                                            msg_index=idx
                                                        />
                                                    }.into_any()
                                                } else {
                                                    view! { <div></div> }.into_any()
                                                }
                                            } else {
                                                view! { <div></div> }.into_any()
                                            }}
                                        </div>
                                    </div>
                                </div>
                            }
                        }
                    />

                    // In-progress assistant message (shown while streaming)
                    <Show when=move || is_loading.get() fallback=|| ()>
                        <div class="flex w-full group justify-start">
                            <div class="flex max-w-[85%] md:max-w-[75%] gap-3 flex-row">
                                <div class="w-8 h-8 rounded-lg flex-shrink-0 flex items-center justify-center shadow-sm bg-base-300 text-base-content">
                                    <LektonMark class="w-4 h-4"/>
                                </div>
                                <div class="flex flex-col gap-1">
                                    <div class="px-4 py-2.5 rounded-2xl shadow-sm text-[15px] leading-relaxed relative bg-base-200/80 text-base-content border border-base-200 rounded-tl-none prose prose-sm max-w-none prose-headings:text-base-content prose-p:text-base-content/90">
                                        {move || {
                                            let content = streaming_content.get();
                                            if content.is_empty() {
                                                // What the wait is for: retrieval, then the first words.
                                                let phase = streaming_sources.with(|sources| match sources.len() {
                                                    0 => "Searching the documentation…".to_string(),
                                                    1 => "Reading 1 source…".to_string(),
                                                    n => format!("Reading {n} sources…"),
                                                });
                                                view! {
                                                    <span class="flex items-center gap-2 py-1 text-sm text-base-content/75 not-prose" role="status">
                                                        <span class="loading loading-dots loading-sm opacity-60" aria-hidden="true"></span>
                                                        {phase}
                                                    </span>
                                                }.into_any()
                                            } else {
                                                // Use inner_html directly instead of MarkdownContent while the message is
                                                // streaming: a partially-received mermaid block would fail the mermaid
                                                // parser. Mermaid rendering is triggered once the message commits via
                                                // MarkdownContent in the history view above.
                                                view! { <div inner_html=streaming_html.get()></div> }.into_any()
                                            }
                                        }}
                                    </div>
                                    <Show when=move || !streaming_sources.get().is_empty() fallback=|| ()>
                                        {move || {
                                            let sources = streaming_sources.get();
                                            let cited = parse_citations(&streaming_content.get(), sources.len());
                                            view! { <SourceReferencesBlock listing=source_listing(&sources, Some(&cited)) /> }
                                        }}
                                    </Show>
                                </div>
                            </div>
                        </div>
                    </Show>

                    // Error message
                    <Show when=move || error_msg.get().is_some() fallback=|| ()>
                        <div class="alert alert-error font-medium shadow-lg max-w-2xl mx-auto rounded-xl">
                            <svg xmlns="http://www.w3.org/2000/svg" class="stroke-current shrink-0 h-6 w-6" fill="none" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M10 14l2-2m0 0l2-2m-2 2l-2-2m2 2l2 2m7-2a9 9 0 11-18 0 9 9 0 0118 0z" /></svg>
                            <span>{move || error_msg.get().unwrap_or_default()}</span>
                        </div>
                    </Show>
                </div>

                // Input area
                <div class="p-4 md:p-6 bg-gradient-to-t from-base-100 via-base-100 to-transparent">
                    <div class="max-w-4xl mx-auto relative group">
                        <div class="absolute -inset-0.5 bg-gradient-to-r from-primary/20 to-secondary/20 rounded-2xl blur opacity-0 group-focus-within:opacity-100 transition duration-300"></div>
                        <div class="relative flex items-end gap-3 bg-base-100 border border-base-200 shadow-xl rounded-2xl px-4 py-3 transition-all group-focus-within:border-primary/50 group-focus-within:ring-2 group-focus-within:ring-primary/10">
                            <textarea
                                data-lekton-chat-input
                                class="w-full bg-transparent outline-none border-0 resize-none text-sm text-base-content placeholder:text-base-content/65 leading-6 overflow-y-hidden"
                                style="height: 24px; min-height: 24px;"
                                placeholder="Type your message..."
                                node_ref=textarea_ref
                                prop:value=move || input.get()
                                on:input=move |ev| {
                                    set_input.set(event_target_value(&ev));
                                    #[cfg(feature = "hydrate")]
                                    {
                                        use wasm_bindgen::JsCast;
                                        if let Some(target) = ev.target() {
                                            if let Ok(el) = target.dyn_into::<web_sys::HtmlTextAreaElement>() {
                                                autosize_textarea(&el);
                                            }
                                        }
                                    }
                                }
                                on:keydown=move |ev: leptos::web_sys::KeyboardEvent| {
                                    if ev.key() == "Enter" && !ev.shift_key() {
                                        ev.prevent_default();
                                        send_message();
                                    }
                                }
                                prop:disabled=move || is_loading.get()
                                rows=1
                            />
                            <Show
                                when=move || can_stop.get()
                                fallback=move || view! {
                                    <button
                                        class=move || format!(
                                            "btn btn-primary btn-square h-9 w-9 min-h-0 rounded-lg flex-shrink-0 transition-all {}",
                                            if is_loading.get() || input.get().trim().is_empty() { "opacity-40 grayscale" } else { "shadow-md shadow-primary/20" }
                                        )
                                        aria-label=move || {
                                            if is_loading.get() {
                                                "Sending message"
                                            } else {
                                                "Send message"
                                            }
                                        }
                                        node_ref=send_button_ref
                                        on:click=move |_| send_message()
                                        prop:disabled=move || is_loading.get() || input.get().trim().is_empty()
                                    >
                                        <Show when=move || is_loading.get() fallback=|| view! {
                                            <svg class="w-5 h-5" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="m22 2-7 20-4-9-9-4Z"/><path d="M22 2 11 13"/></svg>
                                        }>
                                            <span class="loading loading-spinner loading-sm"></span>
                                        </Show>
                                    </button>
                                }
                            >
                                <button
                                    type="button"
                                    class="btn btn-outline btn-square h-9 w-9 min-h-0 rounded-lg flex-shrink-0"
                                    aria-label="Stop the answer"
                                    title="Stop the answer"
                                    prop:disabled=move || stopping.get()
                                    on:click=move |_| stop_answer()
                                >
                                    <svg class="w-4 h-4" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="6" y="6" width="12" height="12" rx="2"/></svg>
                                </button>
                            </Show>
                        </div>
                        <div class="mt-2 flex justify-between items-center gap-3 px-2">
                            <span class="text-xs text-base-content/70 italic">"Shift + Enter for new line"</span>
                            <div class="flex items-center gap-3">
                                <BudgetIndicator budget=budget />
                                <span class="text-xs text-base-content/70">"AI responses may be inaccurate"</span>
                            </div>
                        </div>
                    </div>
                </div>
            </div>
        </div>
    }
}

/// Grows the chat textarea with its content, up to about six rows.
#[cfg(feature = "hydrate")]
fn autosize_textarea(el: &web_sys::HtmlTextAreaElement) {
    let style = web_sys::HtmlElement::style(el.as_ref());
    let _ = style.set_property("height", "auto");
    let sh = el.scroll_height();
    let capped = sh.min(192); // ~6 rows max
    let _ = style.set_property("height", &format!("{capped}px"));
    let overflow = if sh > 192 { "auto" } else { "hidden" };
    let _ = style.set_property("overflow-y", overflow);
}

/// Quiet indicator of what the signed-in user has left to spend.
///
/// Shown only once it starts to matter. A gauge sitting at 100% every day is
/// noise that teaches people to ignore the spot it occupies — which is exactly
/// where the warning has to land when it finally appears.
#[component]
fn BudgetIndicator(
    budget: LocalResource<Result<Option<BudgetStatus>, ServerFnError>>,
) -> impl IntoView {
    /// Below this the indicator appears at all.
    const SHOW_BELOW: f64 = 0.5;
    /// Below this the answers themselves are already degraded.
    const THRIFTY_BELOW: f64 = 0.2;

    view! {
        {move || {
            let status = budget.get()?.ok().flatten()?;
            if status.headroom >= SHOW_BELOW {
                return None;
            }
            let percent = (status.headroom * 100.0).round() as i64;

            Some(if status.thrifty || status.headroom < THRIFTY_BELOW {
                view! {
                    <span
                        class="text-xs text-warning font-medium"
                        title="Your AI budget is nearly used up. Answers are being generated with a lighter pipeline to stretch what is left."
                    >
                        {format!("AI budget {percent}% — saving credits")}
                    </span>
                }.into_any()
            } else {
                view! {
                    <span
                        class="text-xs text-base-content/70"
                        title="Share of your AI budget still available. It refills over time."
                    >
                        {format!("AI budget {percent}%")}
                    </span>
                }.into_any()
            })
        }}
    }
}

/// Shown under an answer that did not finish, so a partial reply is never
/// mistaken for a complete one. The last answer of the session can be
/// regenerated (or reloaded, when the server never confirmed it).
#[component]
fn UnfinishedAnswerNotice(
    status: ChatMessageStatus,
    /// Server ID of the answer; `None` when the stream broke before the
    /// server confirmed it.
    message_id: Option<String>,
    #[prop(into)] is_last: Signal<bool>,
    #[prop(into)] is_loading: Signal<bool>,
    on_regenerate: Callback<String>,
    on_reload: Callback<()>,
) -> impl IntoView {
    let (text, status_attr) = match status {
        ChatMessageStatus::Error => ("This answer failed before it was complete.", "error"),
        ChatMessageStatus::Stopped => ("You stopped this answer.", "stopped"),
        _ => (
            "This answer was interrupted before it was complete.",
            "interrupted",
        ),
    };

    // A stop the reader asked for is not a warning.
    let stopped = status == ChatMessageStatus::Stopped;
    view! {
        <div
            role="status"
            data-lekton-chat-status=status_attr
            class=if stopped {
                "flex flex-wrap items-center gap-2 rounded-lg border border-base-300 bg-base-200/60 px-3 py-2 text-xs text-base-content"
            } else {
                "flex flex-wrap items-center gap-2 rounded-lg border border-warning/50 bg-warning/10 px-3 py-2 text-xs text-base-content"
            }
        >
            {if stopped {
                view! { <svg class="w-4 h-4 shrink-0 text-base-content/70" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="6" y="6" width="12" height="12" rx="2"/></svg> }.into_any()
            } else {
                view! { <svg class="w-4 h-4 shrink-0 text-warning" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/></svg> }.into_any()
            }}
            <span class="flex-1 min-w-0">{text}</span>
            <Show when=move || is_last.get() fallback=|| ()>
                {match message_id.clone() {
                    Some(id) => view! {
                        <button
                            class=if stopped { "btn btn-xs btn-ghost border border-base-300" } else { "btn btn-xs btn-warning" }
                            prop:disabled=move || is_loading.get()
                            on:click=move |_| on_regenerate.run(id.clone())
                        >
                            "Regenerate"
                        </button>
                    }.into_any(),
                    None => view! {
                        <button
                            class="btn btn-xs btn-ghost border border-base-300"
                            prop:disabled=move || is_loading.get()
                            on:click=move |_| on_reload.run(())
                        >
                            "Reload conversation"
                        </button>
                    }.into_any(),
                }}
            </Show>
        </div>
    }
}

/// Where a source opens: attachments in a new tab (optionally at a page),
/// documents in the in-app viewer at their section.
fn source_href(source: &SourceReference) -> (String, &'static str) {
    match source.attachment_key.as_deref() {
        Some(key) => {
            let href = match source.source_page {
                Some(page) => format!("/api/v1/assets/{}#page={}", key, page),
                None => format!("/api/v1/assets/{}", key),
            };
            (href, "_blank")
        }
        None => {
            let href = match source.section_anchor.as_deref() {
                Some(anchor) if !anchor.is_empty() => {
                    format!("/docs/{}#{}", source.document_slug, anchor)
                }
                _ => format!("/docs/{}", source.document_slug),
            };
            (crate::components::pinned_doc_href(&href), "_self")
        }
    }
}

/// An answer as HTML, its `[n]` citations linked to the sources they name.
fn render_answer(content: &str, sources: &[SourceReference]) -> String {
    let numbered = source_listing(sources, None).sources;
    let linked = link_citations(content, |n| {
        numbered
            .iter()
            .find(|(number, _)| *number == n)
            .map(|(_, source)| source_href(source).0)
    });
    render_markdown(&linked)
}

/// The pages an answer drew on, listed under it: the ones it cites, or all of
/// them for answers saved before citations. An answer citing nothing keeps
/// them folded away as related reading.
#[component]
fn SourceReferencesBlock(listing: SourceListing) -> impl IntoView {
    let subtitle = match listing.kind {
        SourceListingKind::All => " · most relevant first",
        SourceListingKind::Cited => " · cited in the answer",
        SourceListingKind::Uncited => " · not cited in the answer",
    };
    let sources = listing.sources;
    let list = view! {
        <ol class="flex flex-col gap-1.5">
            <For
                each=move || sources.clone()
                key=|(number, source)| format!(
                    "{number}-{}-{}",
                    source.document_slug,
                    source.section_anchor.clone().unwrap_or_default()
                )
                children=move |(number, source)| {
                    let document_title = source.document_title.clone();
                    let section_title = source.section_title.clone();
                    // The retrieval score is not shown: its scale depends on the
                    // retrieval mode (cosine, fused rank, reranker), so a bare
                    // "0.70" means nothing to a reader. The order carries it.
                    let snippet = source.display_snippet().filter(|s| !s.is_empty());
                    let display_title = section_title.clone().unwrap_or_else(|| document_title.clone());
                    let document_line = (display_title != document_title).then(|| document_title.clone());
                    let (href, link_target) = source_href(&source);
                    view! {
                        <li>
                            <a
                                href=href
                                target=link_target
                                class="flex gap-2.5 rounded-lg px-2 py-1.5 no-underline transition-colors hover:bg-base-200"
                            >
                                <span class="mt-0.5 flex h-5 min-w-5 shrink-0 items-center justify-center rounded bg-base-200 text-[0.75rem] font-semibold text-base-content/80" aria-hidden="true">{number}</span>
                                <span class="min-w-0">
                                    <span class="block text-sm font-medium text-base-content">{display_title}</span>
                                    {document_line.map(|title| view! { <span class="block text-xs text-base-content/70">{title}</span> })}
                                    {snippet.map(|text| view! { <span class="mt-0.5 block text-xs leading-5 text-base-content/70 line-clamp-2">{text}</span> })}
                                </span>
                            </a>
                        </li>
                    }
                }
            />
        </ol>
    };
    if listing.kind == SourceListingKind::Uncited {
        view! {
            <details class="rounded-xl border border-base-300/80 bg-base-100/70 px-3 py-2.5" aria-label="Related sources">
                <summary class="cursor-pointer text-xs font-semibold text-base-content/75">
                    "Related sources" <span class="font-normal text-base-content/70">{subtitle}</span>
                </summary>
                <div class="mt-2">{list}</div>
            </details>
        }
        .into_any()
    } else {
        view! {
            <section class="rounded-xl border border-base-300/80 bg-base-100/70 px-3 py-2.5" aria-label="Sources">
                <h3 class="mb-2 text-xs font-semibold text-base-content/75">
                    "Sources" <span class="font-normal text-base-content/70">{subtitle}</span>
                </h3>
                {list}
            </section>
        }
        .into_any()
    }
}

// ── Feedback bar component ───────────────────────────────────────────────────

#[component]
fn MessageFeedbackBar(
    message_id: String,
    initial_feedback: Option<UiFeedback>,
    messages: RwSignal<Vec<UiMessage>>,
    msg_index: usize,
) -> impl IntoView {
    // All signals are Copy — safe to capture in multiple closures.
    let feedback = RwSignal::new(initial_feedback);
    let show_comment_box = RwSignal::new(false);
    let comment_input = RwSignal::new(String::new());
    // Error surfaced when a feedback write to the server fails; the optimistic
    // UI state is rolled back so it never diverges from what was persisted.
    let feedback_error = RwSignal::new(Option::<String>::None);

    // StoredValue<String> is Copy so it can be used in multiple Fn closures.
    #[allow(unused_variables)]
    let mid = StoredValue::new(message_id);

    // Helper: sync feedback change back to the parent messages list.
    // Captures only Copy values (RwSignal + usize) → the closure itself is Copy.
    let update_message_feedback = move |new_fb: Option<UiFeedback>| {
        messages.update(|msgs| {
            if let Some(m) = msgs.get_mut(msg_index) {
                m.feedback = new_fb;
            }
        });
    };

    // Run a feedback write to the server after an optimistic UI update: on
    // failure, roll the UI back to `prior` and surface the error instead of
    // silently leaving the UI out of sync with the server.
    #[cfg(feature = "hydrate")]
    let run_feedback = move |prior: Option<UiFeedback>,
                             fut: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), String>>>,
    >| {
        leptos::task::spawn_local(async move {
            match fut.await {
                Ok(()) => feedback_error.set(None),
                Err(e) => {
                    feedback.set(prior.clone());
                    update_message_feedback(prior);
                    feedback_error.set(Some(e));
                }
            }
        });
    };

    view! {
        <div class="flex flex-col gap-1.5 mt-0.5">
            // Feedback buttons row
            <div class="flex items-center gap-1 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition-opacity">
                // Thumbs up
                <button
                    class=move || format!(
                        "btn btn-ghost btn-xs h-11 min-h-11 w-11 min-w-11 px-1.5 rounded-md gap-1 text-xs {}",
                        if feedback.get().as_ref().map(|f| f.rating == "positive").unwrap_or(false) {
                            "text-success bg-success/10"
                        } else {
                            "text-base-content/65 hover:text-success hover:bg-success/10"
                        }
                    )
                    on:click=move |_| {
                        let current = feedback.get_untracked();
                        show_comment_box.set(false);
                        comment_input.set(String::new());
                        if current.as_ref().map(|f| f.rating == "positive").unwrap_or(false) {
                            feedback.set(None);
                            update_message_feedback(None);
                            #[cfg(feature = "hydrate")]
                            {
                                let m = mid.get_value();
                                run_feedback(current.clone(), Box::pin(async move { fetch_delete_feedback(&m).await }));
                            }
                        } else {
                            let fb = UiFeedback { rating: "positive".into(), comment: None };
                            feedback.set(Some(fb.clone()));
                            update_message_feedback(Some(fb));
                            #[cfg(feature = "hydrate")]
                            {
                                let m = mid.get_value();
                                run_feedback(current.clone(), Box::pin(async move { fetch_submit_feedback(&m, "positive", None).await }));
                            }
                        }
                    }
                    title="Helpful"
                    aria-label="Mark response as helpful"
                    aria-pressed=move || feedback.get().as_ref().map(|f| f.rating == "positive").unwrap_or(false)
                >
                    <svg class="w-3.5 h-3.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                        <path d="M14 9V5a3 3 0 0 0-3-3l-4 9v11h11.28a2 2 0 0 0 2-1.7l1.38-9a2 2 0 0 0-2-2.3H14Z"/>
                        <path d="M7 22H4a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2h3"/>
                    </svg>
                </button>

                // Thumbs down
                <button
                    class=move || format!(
                        "btn btn-ghost btn-xs h-11 min-h-11 w-11 min-w-11 px-1.5 rounded-md gap-1 text-xs {}",
                        if feedback.get().as_ref().map(|f| f.rating == "negative").unwrap_or(false) {
                            "text-error bg-error/10"
                        } else {
                            "text-base-content/65 hover:text-error hover:bg-error/10"
                        }
                    )
                    on:click=move |_| {
                        let current = feedback.get_untracked();
                        if current.as_ref().map(|f| f.rating == "negative").unwrap_or(false) {
                            feedback.set(None);
                            update_message_feedback(None);
                            show_comment_box.set(false);
                            comment_input.set(String::new());
                            #[cfg(feature = "hydrate")]
                            {
                                let m = mid.get_value();
                                run_feedback(current.clone(), Box::pin(async move { fetch_delete_feedback(&m).await }));
                            }
                        } else {
                            show_comment_box.set(true);
                            comment_input.set(
                                current.as_ref().and_then(|f| f.comment.clone()).unwrap_or_default()
                            );
                        }
                    }
                    title="Not helpful"
                    aria-label="Mark response as not helpful"
                    aria-pressed=move || feedback.get().as_ref().map(|f| f.rating == "negative").unwrap_or(false)
                >
                    <svg class="w-3.5 h-3.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                        <path d="M10 15v4a3 3 0 0 0 3 3l4-9V2H5.72a2 2 0 0 0-2 1.7l-1.38 9a2 2 0 0 0 2 2.3H10Z"/>
                        <path d="M17 2h2.67A2.31 2.31 0 0 1 22 4v7a2.31 2.31 0 0 1-2.33 2H17"/>
                    </svg>
                </button>

                // Existing feedback indicator — uses Show so the reactive closure
                // only runs when feedback is Some, avoiding FnOnce capture issues.
                <Show when=move || feedback.get().is_some() fallback=|| ()>
                    {move || feedback.get().map(|fb| {
                        let is_pos = fb.rating == "positive";
                        let label = if is_pos { "Helpful" } else { "Not helpful" };
                        let badge_class = format!(
                            "badge badge-xs gap-1 {}",
                            if is_pos { "badge-success badge-soft" } else { "badge-error badge-soft" }
                        );
                        view! {
                            <span class=badge_class>
                                {label}
                                <button
                                    class="ml-0.5 opacity-60 hover:opacity-100"
                                    on:click=move |_| {
                                        #[cfg(feature = "hydrate")]
                                        let prior = feedback.get_untracked();
                                        feedback.set(None);
                                        update_message_feedback(None);
                                        show_comment_box.set(false);
                                        comment_input.set(String::new());
                                        #[cfg(feature = "hydrate")]
                                        {
                                            let m = mid.get_value();
                                            run_feedback(prior, Box::pin(async move { fetch_delete_feedback(&m).await }));
                                        }
                                    }
                                    title="Remove feedback"
                                    aria-label="Remove feedback"
                                >
                                    <svg class="w-2.5 h-2.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
                                </button>
                            </span>
                        }
                    })}
                </Show>
            </div>

            // Feedback write error — the optimistic state was rolled back.
            <Show when=move || feedback_error.get().is_some() fallback=|| ()>
                {move || feedback_error.get().map(|e| view! {
                    <p class="text-[11px] text-error" role="alert">
                        {format!("Couldn't save feedback: {e}")}
                    </p>
                })}
            </Show>

            // Negative comment box (shown when thumbs-down clicked and no feedback set yet)
            <Show when=move || show_comment_box.get() fallback=|| ()>
                <div class="flex flex-col gap-2 p-2 bg-base-200/50 rounded-lg border border-base-300 max-w-sm">
                    <p class="text-[11px] text-base-content/70">"What was wrong? (optional)"</p>
                    <textarea
                        class="textarea textarea-sm textarea-bordered text-xs resize-none bg-base-100 min-h-[52px]"
                        placeholder="Tell us what could be improved..."
                        prop:value=move || comment_input.get()
                        on:input=move |ev| comment_input.set(event_target_value(&ev))
                        rows=2
                    />
                    <div class="flex gap-2 justify-end">
                        <button
                            class="btn btn-ghost btn-xs"
                            on:click=move |_| { show_comment_box.set(false); comment_input.set(String::new()); }
                        >
                            "Cancel"
                        </button>
                        <button
                            class="btn btn-error btn-xs"
                            on:click=move |_| {
                                #[cfg(feature = "hydrate")]
                                let prior = feedback.get_untracked();
                                let comment_val = comment_input.get_untracked();
                                let comment = if comment_val.trim().is_empty() {
                                    None
                                } else {
                                    Some(comment_val.trim().to_string())
                                };
                                let fb = UiFeedback { rating: "negative".into(), comment: comment.clone() };
                                feedback.set(Some(fb.clone()));
                                update_message_feedback(Some(fb));
                                show_comment_box.set(false);
                                comment_input.set(String::new());
                                #[cfg(feature = "hydrate")]
                                {
                                    let m = mid.get_value();
                                    let c = comment;
                                    run_feedback(prior, Box::pin(async move { fetch_submit_feedback(&m, "negative", c.as_deref()).await }));
                                }
                            }
                        >
                            "Submit"
                        </button>
                    </div>
                </div>
            </Show>
        </div>
    }
}

// ── Client-side fetch helpers (hydrate only) ─────────────────────────────────

/// Calls `make_req()`, and if the server responds with 401 attempts one token
/// refresh before retrying.  On a failed refresh the browser is redirected to
/// `/login`.
#[cfg(feature = "hydrate")]
async fn fetch_with_auth_retry<F, Fut>(make_req: F) -> Result<leptos::web_sys::Response, String>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<leptos::web_sys::Response, String>>,
{
    use crate::auth::refresh_client::try_refresh;

    let resp = make_req().await?;
    if resp.status() != 401 {
        return Ok(resp);
    }
    match try_refresh().await {
        Ok(()) => make_req().await,
        Err(_) => {
            if let (Some(window), Some(href)) = (
                web_sys::window(),
                crate::auth::return_to::current_login_href(),
            ) {
                let _ = window.location().set_href(&href);
            }
            Err("Session expired".to_string())
        }
    }
}

#[cfg(feature = "hydrate")]
pub async fn fetch_sessions() -> Result<Vec<SessionSummary>, String> {
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;

    let resp = fetch_with_auth_retry(|| async {
        let window = leptos::web_sys::window().ok_or_else(|| "no window".to_string())?;
        let resp_value = JsFuture::from(window.fetch_with_str("/api/v1/rag/sessions"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        resp_value
            .dyn_into::<leptos::web_sys::Response>()
            .map_err(|_| "not a Response".to_string())
    })
    .await?;

    if !resp.ok() {
        return Ok(Vec::new());
    }
    let json = JsFuture::from(resp.json().map_err(|e| format!("{e:?}"))?)
        .await
        .map_err(|e| format!("{e:?}"))?;

    let sessions: Vec<SessionSummary> =
        serde_wasm_bindgen::from_value(json).map_err(|e| format!("{e}"))?;
    Ok(sessions)
}

#[cfg(feature = "hydrate")]
pub async fn fetch_session_messages(session_id: &str) -> Result<Vec<UiMessage>, String> {
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;

    let url = format!("/api/v1/rag/sessions/{session_id}/messages");
    let resp = fetch_with_auth_retry(|| {
        let url = url.clone();
        async move {
            let window = leptos::web_sys::window().ok_or_else(|| "no window".to_string())?;
            let resp_value = JsFuture::from(window.fetch_with_str(&url))
                .await
                .map_err(|e| format!("{e:?}"))?;
            resp_value
                .dyn_into::<leptos::web_sys::Response>()
                .map_err(|_| "not a Response".to_string())
        }
    })
    .await?;

    if !resp.ok() {
        return Err(format!("Failed to load messages: {}", resp.status()));
    }
    let json = JsFuture::from(resp.json().map_err(|e| format!("{e:?}"))?)
        .await
        .map_err(|e| format!("{e:?}"))?;

    #[derive(serde::Deserialize)]
    struct MsgResp {
        id: Option<String>,
        role: String,
        content: String,
        sources: Option<Vec<SourceReference>>,
        feedback: Option<UiFeedback>,
        #[serde(default)]
        status: ChatMessageStatus,
        #[serde(default)]
        cited_sources: Option<Vec<u32>>,
    }
    let msgs: Vec<MsgResp> = serde_wasm_bindgen::from_value(json).map_err(|e| format!("{e}"))?;
    Ok(msgs
        .into_iter()
        .map(|m| UiMessage {
            id: m.id,
            role: m.role,
            content: m.content,
            sources: m.sources,
            feedback: m.feedback,
            status: m.status,
            cited_sources: m.cited_sources,
        })
        .collect())
}

#[cfg(feature = "hydrate")]
pub async fn fetch_delete_session(session_id: &str) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let url = format!("/api/v1/rag/sessions/{session_id}");
    fetch_with_auth_retry(|| {
        let url = url.clone();
        async move {
            let window = leptos::web_sys::window().ok_or_else(|| "no window".to_string())?;
            let opts = leptos::web_sys::RequestInit::new();
            opts.set_method("DELETE");
            let request = leptos::web_sys::Request::new_with_str_and_init(&url, &opts)
                .map_err(|e| format!("{e:?}"))?;
            JsFuture::from(window.fetch_with_request(&request))
                .await
                .map_err(|e| format!("{e:?}"))?
                .dyn_into::<leptos::web_sys::Response>()
                .map_err(|_| "not a Response".to_string())
        }
    })
    .await?;
    Ok(())
}

/// Asks the server to stop the answer being written in `session_id`.
#[cfg(feature = "hydrate")]
async fn fetch_stop_answer(session_id: &str) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let url = format!("/api/v1/rag/sessions/{session_id}/stop");
    let resp = fetch_with_auth_retry(|| {
        let url = url.clone();
        async move {
            let window = leptos::web_sys::window().ok_or_else(|| "no window".to_string())?;
            let opts = leptos::web_sys::RequestInit::new();
            opts.set_method("POST");
            let request = leptos::web_sys::Request::new_with_str_and_init(&url, &opts)
                .map_err(|e| format!("{e:?}"))?;
            JsFuture::from(window.fetch_with_request(&request))
                .await
                .map_err(|e| format!("{e:?}"))?
                .dyn_into::<leptos::web_sys::Response>()
                .map_err(|_| "not a Response".to_string())
        }
    })
    .await?;
    if resp.ok() {
        Ok(())
    } else {
        Err(format!("status {}", resp.status()))
    }
}

#[cfg(feature = "hydrate")]
async fn fetch_submit_feedback(
    message_id: &str,
    rating: &str,
    comment: Option<&str>,
) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{Headers, Request, RequestInit};

    let url = format!("/api/v1/rag/messages/{message_id}/feedback");
    let body_str = serde_json::json!({ "rating": rating, "comment": comment }).to_string();
    fetch_with_auth_retry(|| {
        let url = url.clone();
        let body_str = body_str.clone();
        async move {
            let window = web_sys::window().ok_or_else(|| "no window".to_string())?;
            let opts = RequestInit::new();
            opts.set_method("POST");
            let headers = Headers::new().map_err(|e| format!("{e:?}"))?;
            headers
                .set("Content-Type", "application/json")
                .map_err(|e| format!("{e:?}"))?;
            opts.set_headers(&headers);
            opts.set_body(&JsValue::from_str(&body_str));
            let request =
                Request::new_with_str_and_init(&url, &opts).map_err(|e| format!("{e:?}"))?;
            JsFuture::from(window.fetch_with_request(&request))
                .await
                .map_err(|e| format!("{e:?}"))?
                .dyn_into::<web_sys::Response>()
                .map_err(|_| "not a Response".to_string())
        }
    })
    .await?;
    Ok(())
}

#[cfg(feature = "hydrate")]
async fn fetch_delete_feedback(message_id: &str) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    let url = format!("/api/v1/rag/messages/{message_id}/feedback");
    fetch_with_auth_retry(|| {
        let url = url.clone();
        async move {
            let window = web_sys::window().ok_or_else(|| "no window".to_string())?;
            let opts = leptos::web_sys::RequestInit::new();
            opts.set_method("DELETE");
            let request = leptos::web_sys::Request::new_with_str_and_init(&url, &opts)
                .map_err(|e| format!("{e:?}"))?;
            JsFuture::from(window.fetch_with_request(&request))
                .await
                .map_err(|e| format!("{e:?}"))?
                .dyn_into::<leptos::web_sys::Response>()
                .map_err(|_| "not a Response".to_string())
        }
    })
    .await?;
    Ok(())
}

/// How a streamed chat turn ended, as far as the client could tell.
#[cfg(feature = "hydrate")]
pub struct StreamOutcome {
    /// ID of the saved assistant message (from the `done` event).
    pub message_id: Option<String>,
    pub status: ChatMessageStatus,
    /// Error reported by the server during the stream, if any.
    pub error: Option<String>,
    /// Source numbers the saved answer cites (from the `done` event).
    pub cited_sources: Option<Vec<u32>>,
}

/// Stream chat response via fetch + ReadableStream.
///
/// A stream that ends — or breaks — before the `done` event yields an
/// `Interrupted` outcome: the content received so far is partial.
#[cfg(feature = "hydrate")]
pub async fn fetch_chat_stream(
    context: ChatContext,
    turn_started: RwSignal<bool>,
    message: String,
    regenerate_message_id: Option<String>,
) -> Result<StreamOutcome, String> {
    use js_sys::Reflect;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        Headers, ReadableStreamDefaultReader, Request, RequestInit, Response, TextDecoder,
    };

    // Build request body once; the closure will re-use it on retry.
    let body_str = serde_json::json!({
        "session_id": context.session_id.get_untracked(),
        "message": message,
        "regenerate_message_id": regenerate_message_id,
    })
    .to_string();

    let resp = fetch_with_auth_retry(|| {
        let body_str = body_str.clone();
        async move {
            let window = web_sys::window().ok_or_else(|| "No window".to_string())?;
            let opts = RequestInit::new();
            opts.set_method("POST");
            let headers = Headers::new().map_err(|e| format!("{e:?}"))?;
            headers
                .set("Content-Type", "application/json")
                .map_err(|e| format!("{e:?}"))?;
            opts.set_headers(&headers);
            opts.set_body(&JsValue::from_str(&body_str));
            let request = Request::new_with_str_and_init("/api/v1/rag/chat", &opts)
                .map_err(|e| format!("{e:?}"))?;
            JsFuture::from(window.fetch_with_request(&request))
                .await
                .map_err(|e| format!("{e:?}"))?
                .dyn_into::<Response>()
                .map_err(|_| "not a Response".to_string())
        }
    })
    .await?;

    if !resp.ok() {
        // The API explains a refusal (rate limit, spending cap) in `error`.
        let status = resp.status();
        let reason = match resp.text() {
            Ok(text) => JsFuture::from(text)
                .await
                .ok()
                .and_then(|body| body.as_string())
                .and_then(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
                .and_then(|body| body["error"].as_str().map(str::to_string)),
            Err(_) => None,
        };
        return Err(match reason {
            Some(reason) if status == 429 => reason,
            _ => format!("Chat request failed: {status}"),
        });
    }

    // Read the SSE stream
    let body = resp.body().ok_or("no body")?;
    let reader = body
        .get_reader()
        .dyn_into::<ReadableStreamDefaultReader>()
        .map_err(|_| "not a reader")?;

    let decoder = TextDecoder::new().map_err(|e| format!("{e:?}"))?;
    let mut buffer = String::new();
    let mut stream_error = None;

    loop {
        // A network error mid-stream (proxy timeout, dropped connection)
        // leaves a partial answer, not a failed request.
        let Ok(chunk) = JsFuture::from(reader.read()).await else {
            break;
        };

        let done = Reflect::get(&chunk, &JsValue::from_str("done"))
            .map_err(|e| format!("{e:?}"))?
            .as_bool()
            .unwrap_or(true);

        if done {
            break;
        }

        let value =
            Reflect::get(&chunk, &JsValue::from_str("value")).map_err(|e| format!("{e:?}"))?;

        // Decode bytes to string
        let value_obj: js_sys::Object = value.into();
        let text = decoder
            .decode_with_buffer_source(&value_obj)
            .map_err(|e| format!("{e:?}"))?;

        buffer.push_str(&text);

        // Process complete SSE events from buffer
        while let Some(event_end) = buffer.find("\n\n") {
            let event_text = buffer[..event_end].to_string();
            buffer = buffer[event_end + 2..].to_string();

            for line in event_text.lines() {
                if let Some(data) = line.strip_prefix("data:") {
                    let data = data.trim();
                    if let Ok(event) = serde_json::from_str::<serde_json::Value>(data) {
                        match event.get("type").and_then(|t| t.as_str()) {
                            Some("session") => {
                                if let Some(sid) = event.get("session_id").and_then(|s| s.as_str())
                                {
                                    context.session_id.set(Some(sid.to_string()));
                                    turn_started.set(true);
                                    // Refresh sessions list
                                    if let Ok(list) = fetch_sessions().await {
                                        context.sessions.set(list);
                                    }
                                }
                            }
                            Some("delta") => {
                                if let Some(content) = event.get("content").and_then(|c| c.as_str())
                                {
                                    context.streaming_content.update(|s| s.push_str(content));
                                }
                            }
                            Some("sources") => {
                                if let Some(value) = event.get("sources") {
                                    let parsed: Vec<SourceReference> =
                                        serde_json::from_value(value.clone())
                                            .map_err(|e| format!("invalid sources payload: {e}"))?;
                                    context.streaming_sources.set(parsed);
                                }
                            }
                            Some("error") => {
                                // Keep reading: the server follows up with `done`,
                                // carrying the ID of the partial answer it saved.
                                let msg = event
                                    .get("message")
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("Unknown error");
                                stream_error = Some(msg.to_string());
                            }
                            Some("done") => {
                                let message_id = event
                                    .get("message_id")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                let status = event
                                    .get("status")
                                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                                    .unwrap_or(if stream_error.is_some() {
                                        ChatMessageStatus::Error
                                    } else {
                                        ChatMessageStatus::Complete
                                    });
                                let cited_sources = event
                                    .get("cited_sources")
                                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                                return Ok(StreamOutcome {
                                    message_id,
                                    status,
                                    error: stream_error,
                                    cited_sources,
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    Ok(StreamOutcome {
        message_id: None,
        status: ChatMessageStatus::Interrupted,
        error: stream_error,
        cited_sources: None,
    })
}

#[cfg(feature = "hydrate")]
fn optional_sources(sources: Vec<SourceReference>) -> Option<Vec<SourceReference>> {
    if sources.is_empty() {
        None
    } else {
        Some(sources)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(slug: &str, anchor: Option<&str>, number: Option<u32>) -> SourceReference {
        SourceReference {
            document_slug: slug.into(),
            document_title: slug.into(),
            section_title: None,
            section_anchor: anchor.map(str::to_string),
            score: 0.5,
            snippet: None,
            attachment_key: None,
            source_page: None,
            number,
        }
    }

    #[test]
    fn answer_rendering_leaves_code_and_reference_links_untouched() {
        // Used both while streaming and for saved answers.
        let sources = vec![
            source("docs/a", None, Some(1)),
            source("docs/b", None, Some(2)),
        ];
        for answer in [
            "````md\n```\nlet x = v[1];\n```\n````",
            "See the [1][manual].\n\n[manual]: https://example.com/manual",
            "See [1][manual].\n\n[manual]: /v[2] \"Read [3]\"",
        ] {
            assert_eq!(
                render_answer(answer, &sources),
                render_markdown(answer),
                "{answer:?}"
            );
        }
    }

    #[test]
    fn answer_citations_link_to_the_source_with_that_number() {
        // Source 2 is no longer visible to the reader: [3] still means docs/c.
        let sources = vec![
            source("docs/a", None, Some(1)),
            source("docs/c", Some("_flux"), Some(3)),
        ];
        let html = render_answer("Branch from main [3]. Unknown [2].", &sources);
        assert!(html.contains(r#"href="/docs/docs/c#_flux""#), "{html}");
        assert!(
            html.contains("[2]") && !html.contains(r#"href="/docs/docs/b"#),
            "{html}"
        );
        // Answers saved before numbering resolve by position.
        let legacy = vec![source("docs/a", None, None), source("docs/b", None, None)];
        assert!(render_answer("See [2].", &legacy).contains(r#"href="/docs/docs/b""#));
    }

    #[test]
    fn lmltfy_question_trims_the_value() {
        assert_eq!(
            lmltfy_question(Some("  What is Lekton?\n".into())),
            Some("What is Lekton?".into())
        );
    }

    #[test]
    fn lmltfy_question_ignores_missing_or_blank_values() {
        assert_eq!(lmltfy_question(None), None);
        assert_eq!(lmltfy_question(Some(" \t ".into())), None);
    }

    #[test]
    fn lmltfy_question_truncates_long_values_on_char_boundaries() {
        let question = lmltfy_question(Some("è".repeat(LMLTFY_MAX_CHARS + 10))).unwrap();
        assert_eq!(question.chars().count(), LMLTFY_MAX_CHARS);
    }

    #[test]
    fn lmltfy_raw_uses_the_plain_value_without_an_encoded_one() {
        assert_eq!(lmltfy_raw(Some("hi".into()), None), Some("hi".into()));
        assert_eq!(lmltfy_raw(None, None), None);
    }

    #[test]
    fn lmltfy_raw_decodes_url_safe_base64_with_or_without_padding() {
        // "Perché?>" encodes to "UGVyY2jDqT8-", exercising the URL-safe alphabet.
        assert_eq!(
            lmltfy_raw(None, Some("UGVyY2jDqT8-".into())),
            Some("Perché?>".into())
        );
        assert_eq!(lmltfy_raw(None, Some("aGk".into())), Some("hi".into()));
        assert_eq!(lmltfy_raw(None, Some("aGk=".into())), Some("hi".into()));
    }

    #[test]
    fn lmltfy_raw_prefers_the_encoded_value() {
        assert_eq!(
            lmltfy_raw(Some("plain".into()), Some("aGk".into())),
            Some("hi".into())
        );
    }

    #[test]
    fn lmltfy_raw_ignores_invalid_encoded_values() {
        assert_eq!(
            lmltfy_raw(Some("plain".into()), Some("not base64!".into())),
            None
        );
        // Valid base64, but not UTF-8.
        assert_eq!(lmltfy_raw(None, Some("_w".into())), None);
    }
}
