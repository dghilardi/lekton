use std::collections::BTreeMap;

use leptos::prelude::*;
use serde::{Deserialize, Serialize};

use super::MarkdownContent;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContributorChange {
    pub author: String,
    pub revision: String,
    pub url: Option<String>,
}

#[component]
fn ExternalLinkIcon() -> impl IntoView {
    view! {
        <svg aria-hidden="true" class="size-4 shrink-0" fill="none" stroke="currentColor"
            stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" viewBox="0 0 24 24">
            <path d="M13 5h6v6m0-6-9 9m7-1v6H5V7h6"/>
        </svg>
    }
}

#[component]
fn CommitLink(change: ContributorChange, #[prop(optional)] show_author: bool) -> impl IntoView {
    let short: String = change.revision.chars().take(7).collect();
    if let Some(url) = change.url {
        let label = format!("Open commit {} by {} in a new tab", short, change.author);
        view! {
            <a class="flex items-center justify-between gap-3 rounded px-2 py-2 hover:bg-base-200"
                href=url target="_blank" rel="noopener noreferrer"
                aria-label=label
                title=change.revision>
                {show_author.then(|| view! { <span class="wrap-anywhere">{change.author}</span> })}
                <code class="text-xs text-base-content/75">{short}</code>
                <ExternalLinkIcon />
            </a>
        }
        .into_any()
    } else {
        view! { <code class="block px-2 py-1 text-xs text-base-content/75" title=change.revision>{short}</code> }.into_any()
    }
}

#[component]
pub fn DocumentContributors(changes: Vec<Option<ContributorChange>>) -> impl IntoView {
    let mut authors = BTreeMap::<String, Vec<ContributorChange>>::new();
    for change in changes.into_iter().flatten() {
        authors
            .entry(change.author.clone())
            .or_default()
            .push(change);
    }
    view! {
        <details class="dropdown dropdown-end">
            <summary aria-label="Contributors" class="btn btn-ghost btn-sm gap-1.5 text-base-content/75 hover:text-primary">
                <svg aria-hidden="true" class="size-4 shrink-0" fill="none" stroke="currentColor"
                    stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" viewBox="0 0 24 24">
                    <path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2m20 0v-2a4 4 0 0 0-3-3.9M16 4.1a4 4 0 0 1 0 7.8"/>
                    <circle cx="9" cy="8" r="4"/>
                </svg>
                <span class="hidden sm:inline">"Contributors"</span>
            </summary>
            <ul class="dropdown-content z-30 mt-1 flex max-h-72 w-60 max-w-[calc(100vw-2rem)] flex-col gap-2
                       overflow-y-auto rounded-box border border-base-300 bg-base-100 p-2 text-sm">
                {authors.into_iter().map(|(author, commits)| view! {
                    <li>
                        <div class="px-2 pt-1 font-semibold wrap-anywhere">{author}</div>
                        <ul>
                            {commits.into_iter().map(|change| view! {
                                <li><CommitLink change /></li>
                            }).collect_view()}
                        </ul>
                    </li>
                }).collect_view()}
            </ul>
        </details>
    }
}

#[derive(Clone, Debug, Deserialize)]
struct SourceSelection {
    indices: Vec<usize>,
    partial: bool,
}

#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen(module = "/public/js/document-attribution.js")]
extern "C" {
    fn watch_source_selection(
        root: &web_sys::Element,
        update: &js_sys::Function,
    ) -> js_sys::Function;
}

#[component]
pub fn AttributedMarkdown(html: String, changes: Vec<Option<ContributorChange>>) -> impl IntoView {
    let root = NodeRef::<leptos::html::Div>::new();
    let selection = RwSignal::new(None::<SourceSelection>);

    #[cfg(feature = "hydrate")]
    Effect::new(move |_| {
        use wasm_bindgen::{closure::Closure, JsCast, JsValue};

        if let Some(root) = root.get() {
            let update = Closure::<dyn FnMut(JsValue)>::new(move |value| {
                selection.set(serde_wasm_bindgen::from_value(value).unwrap_or(None));
            });
            let cleanup = watch_source_selection(&root, update.as_ref().unchecked_ref());
            let listeners = send_wrapper::SendWrapper::new((cleanup, update));
            on_cleanup(move || {
                let _ = listeners.0.call0(&JsValue::NULL);
            });
        }
    });

    view! {
        <div node_ref=root>
            <MarkdownContent html />
            <div data-source-action class="not-prose fixed z-20 [right:var(--source-right,1rem)]
                [bottom:max(var(--source-bottom,1rem),env(safe-area-inset-bottom))]">
                {move || selection.get().and_then(|selected| {
                    let links: Vec<_> = selected.indices.iter()
                        .filter_map(|index| changes.get(*index)?.as_ref())
                        .filter(|change| change.url.is_some())
                        .cloned()
                        .collect();
                    let partial = selected.partial || links.len() < selected.indices.len();
                    if links.is_empty() {
                        return None;
                    }
                    Some(view! { <SelectionSourceAction links partial /> })
                })}
            </div>
        </div>
    }
}

#[component]
fn SelectionSourceAction(links: Vec<ContributorChange>, partial: bool) -> impl IntoView {
    const ACTION: &str =
        "btn btn-sm min-h-10 gap-2 border border-base-300 bg-base-100 text-base-content
        hover:border-primary hover:bg-base-200 focus-visible:outline-primary";

    if links.len() == 1 && !partial {
        let change = &links[0];
        let href = change.url.clone();
        let short: String = change.revision.chars().take(7).collect();
        let title = format!("{} · {}", change.author, short);
        return view! {
            <a class=ACTION href=href target="_blank" rel="noopener noreferrer"
                aria-label="Go to source (opens in a new tab)" title=title>
                <ExternalLinkIcon />
                "Go to source"
                <code class="hidden text-xs text-base-content/70 sm:inline">{short}</code>
            </a>
        }
        .into_any();
    }

    let label = if links.len() == 1 {
        "View source".to_string()
    } else {
        format!("View {} commits", links.len())
    };
    view! {
        <details class="dropdown dropdown-end dropdown-top">
            <summary class=ACTION>
                <ExternalLinkIcon />
                {label}
            </summary>
            <div class="dropdown-content mb-1 w-64 max-w-[calc(100vw-2rem)]
                [max-height:var(--source-menu-max,18rem)] overflow-y-auto rounded-box
                border border-base-300 bg-base-100 p-2 text-sm">
                <ul>
                    {links.into_iter().map(|change| view! {
                        <li><CommitLink change show_author=true /></li>
                    }).collect_view()}
                </ul>
                {partial.then(|| view! {
                    <p class="px-2 py-1 text-xs text-base-content/75">"Part of the selection has no commit link."</p>
                })}
            </div>
        </details>
    }.into_any()
}
