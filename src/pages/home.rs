use leptos::prelude::*;

use crate::app::{NavItem, RecentUpdate};
use crate::components::MarkdownContent;

fn first_doc_href(items: &[NavItem]) -> Option<String> {
    for item in items {
        if !item.slug.is_empty() {
            return Some(format!("/docs/{}", item.slug));
        }
        if let Some(child_href) = first_doc_href(&item.children) {
            return Some(child_href);
        }
    }
    None
}

/// Whether a navigation entry is an onboarding page, by slug or title.
fn is_getting_started(item: &NavItem) -> bool {
    let segment = item.slug.rsplit('/').next().unwrap_or_default();
    let title = item.title.to_ascii_lowercase();
    [
        "getting-started",
        "get-started",
        "quickstart",
        "quick-start",
    ]
    .iter()
    .any(|name| segment.starts_with(name))
        || title.starts_with("getting started")
        || title.starts_with("get started")
        || title.starts_with("quick start")
        || title.starts_with("quickstart")
}

/// Where "Get Started" leads: an onboarding page when the portal has one
/// (shallowest first), otherwise the first section's landing, otherwise the
/// first document. Navigation order alone can put a policy page first.
fn get_started_href(items: &[NavItem]) -> Option<String> {
    let mut level: Vec<&NavItem> = items.iter().collect();
    while !level.is_empty() {
        if let Some(item) = level
            .iter()
            .find(|item| !item.slug.is_empty() && is_getting_started(item))
        {
            return Some(format!("/docs/{}", item.slug));
        }
        level = level.iter().flat_map(|item| item.children.iter()).collect();
    }
    items
        .iter()
        .find(|item| !item.children.is_empty())
        .and_then(|section| {
            if section.slug.is_empty() {
                first_doc_href(&section.children)
            } else {
                Some(format!("/docs/{}", section.slug))
            }
        })
        .or_else(|| first_doc_href(items))
}

fn doc_href(slug: &str) -> String {
    crate::components::pinned_doc_href(&format!("/docs/{slug}"))
}

/// How many pages a section card lists.
const MAX_SECTION_LINKS: usize = 6;

/// The pages a section card lists, subsections first, and how many are left
/// for its "+N more" link, which takes the place of the last one.
fn section_links(children: Vec<NavItem>) -> (Vec<NavItem>, usize) {
    let mut links = crate::components::sections_first(children);
    let more = if links.len() > MAX_SECTION_LINKS {
        links.split_off(MAX_SECTION_LINKS - 1).len()
    } else {
        0
    };
    (links, more)
}

/// Home page: the portal's own `home` document when the reader can open it, a
/// standard welcome otherwise, above the sections they can browse and what
/// changed in them.
#[component]
pub fn HomePage() -> impl IntoView {
    let home_page =
        crate::components::reader_resource(crate::components::active_release_pin_values, |pins| {
            crate::app::get_home_page(Some(pins))
        });
    let recent_updates =
        crate::components::reader_resource(crate::components::active_release_pin_values, |pins| {
            crate::app::get_recent_updates(Some(pins))
        });
    // Follows the URL's release pins like the rest of the shell, through the
    // layout's shared navigation.
    let navigation = crate::components::use_navigation();
    let auth_resolved = expect_context::<crate::app::AuthResolved>().0;
    let loading = || {
        view! {
            <div class="flex justify-center py-12">
                <span class="loading loading-spinner loading-lg"></span>
            </div>
        }
    };

    view! {
        <Suspense fallback=loading>
            {move || home_page.get().map(|page| match page {
                Ok(Some(html)) => view! {
                    <article class="prose prose-lg max-w-4xl">
                        <MarkdownContent html=html />
                    </article>
                }.into_any(),
                // An expired session is being renewed: a welcome shown now would
                // be replaced by the portal's own page a moment later.
                Err(_) if !auth_resolved.get() => loading().into_any(),
                _ => view! { <Welcome /> }.into_any(),
            })}
            <div class="mt-10 grid grid-cols-1 gap-10 lg:grid-cols-3 lg:gap-6">
                {move || navigation.get().and_then(Result::ok).map(|items| view! { <Sections items=items /> })}
                {move || recent_updates.get().and_then(Result::ok).map(|updates| {
                    let items = navigation.get().and_then(Result::ok).unwrap_or_default();
                    view! { <RecentUpdates updates=updates items=items /> }
                })}
            </div>
        </Suspense>
    }
}

/// The standard header, for portals without a `home` document and for readers
/// who cannot open it.
#[component]
fn Welcome() -> impl IntoView {
    let navigation_resource = crate::components::use_navigation();
    let current_user = expect_context::<Signal<Option<crate::auth::models::AuthenticatedUser>>>();
    let schema_registry_enabled = crate::app::use_feature(|f| f.schema_registry);

    let auth_resolved = expect_context::<crate::app::AuthResolved>().0;
    let get_started_action = Signal::derive(move || {
        let navigation = navigation_resource.get().and_then(Result::ok);
        if !auth_resolved.get() || navigation.is_none() {
            return (None, "Get Started");
        }
        if let Some(href) = navigation.as_deref().and_then(get_started_href) {
            return (
                Some(crate::components::pinned_doc_href(&href)),
                "Get Started",
            );
        }
        if current_user.get().is_none() {
            (Some("/login".to_string()), "Log in to explore")
        } else if schema_registry_enabled.get() {
            (Some("/schemas".to_string()), "Get Started")
        } else {
            (Some("/profile".to_string()), "View your profile")
        }
    });

    view! {
        <div class="hero py-4 md:py-6">
            <div class="hero-content text-center">
                <div class="max-w-2xl">
                    <h1 class="text-5xl font-bold text-balance">"Welcome to Lekton"</h1>
                    <p class="py-6 text-lg text-base-content/70 text-pretty">
                        "Your dynamic Internal Developer Portal. Search documentation, explore API schemas, and collaborate — all in one place."
                    </p>
                    <div class="flex flex-wrap gap-4 justify-center">
                        <a href=move || get_started_action.get().0 aria-disabled=move || get_started_action.get().0.is_none().to_string() class="btn btn-primary btn-lg">
                            {move || get_started_action.get().1}
                        </a>
                        <Show when=move || schema_registry_enabled.get() && get_started_action.get().0.as_deref() != Some("/schemas")>
                            <a href="/schemas" class="btn btn-outline btn-lg">
                                "API Schemas"
                            </a>
                        </Show>
                    </div>
                </div>
            </div>
        </div>
    }
}

/// The sections the reader can open, each with its first pages.
#[component]
fn Sections(items: Vec<NavItem>) -> impl IntoView {
    let sections: Vec<_> = items
        .into_iter()
        .filter(|item| !item.children.is_empty())
        .collect();
    (!sections.is_empty()).then(|| view! {
        <section class="lg:col-span-2">
            <h2 class="mb-4 text-xl font-semibold">"Browse by section"</h2>
            <ul role="list" class="grid grid-cols-1 gap-6 md:grid-cols-2">
                {sections.into_iter().map(|section| view! { <SectionCard section=section /> }).collect::<Vec<_>>()}
            </ul>
        </section>
    })
}

#[component]
fn SectionCard(section: NavItem) -> impl IntoView {
    let href = doc_href(&section.slug);
    let title = section.title;
    let (links, more) = section_links(section.children);
    let link_class = "block py-2 md:py-1 text-base-content/80 hover:text-primary transition-colors";
    view! {
        <li class="card bg-base-100 shadow-sm border border-base-200">
            <div class="card-body gap-2 p-5 wrap-anywhere">
                <h3 class="text-lg font-semibold leading-snug">
                    <a href=href.clone() class="hover:text-primary transition-colors">{title.clone()}</a>
                </h3>
                <ul role="list" class="text-sm">
                    {links.into_iter().map(|link| view! {
                        <li><a href=doc_href(&link.slug) class=link_class>{link.title}</a></li>
                    }).collect::<Vec<_>>()}
                    {(more > 0).then(|| view! {
                        <li>
                            <a href=href class=link_class>
                                {format!("+{more} more")}
                                <span class="sr-only">{format!(" in {title}")}</span>
                            </a>
                        </li>
                    })}
                </ul>
            </div>
        </li>
    }
}

/// The latest changes among the pages the reader can open, a row per source.
/// Beside the sections on wide screens, above their long list on small ones.
#[component]
fn RecentUpdates(updates: Vec<RecentUpdate>, items: Vec<NavItem>) -> impl IntoView {
    let mut titles = std::collections::HashMap::new();
    crate::components::nav_titles(&items, &mut titles);
    let row = move |update: RecentUpdate| {
        let place = crate::components::hit_path(&update.section, &titles).join(" \u{203a} ");
        view! {
            <li class="py-3 first:pt-0 text-base-content/70">
                {update.pages.into_iter().map(|(slug, title)| view! {
                    <a href=doc_href(&slug) class="block py-2 md:py-1 font-medium text-base-content hover:text-primary transition-colors">{title}</a>
                }).collect::<Vec<_>>()}
                {(update.more > 0).then(|| view! { <p class="py-1">{format!("+{} more", update.more)}</p> })}
                <p>{update.date}{(!place.is_empty()).then(|| format!(" · {place}"))}</p>
            </li>
        }
    };
    (!updates.is_empty()).then(|| {
        view! {
            <section class="max-lg:order-first">
                <h2 class="mb-4 text-xl font-semibold">"Recently updated"</h2>
                <ul role="list" class="divide-y divide-base-300 text-sm wrap-anywhere">
                    {updates.into_iter().map(row).collect::<Vec<_>>()}
                </ul>
            </section>
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{first_doc_href, get_started_href, section_links};
    use crate::app::NavItem;

    fn item(slug: &str, title: &str, children: Vec<NavItem>) -> NavItem {
        NavItem {
            slug: slug.into(),
            title: title.into(),
            parent_slug: slug.rsplit_once('/').map(|(parent, _)| parent.into()),
            order: 0,
            children,
        }
    }

    #[test]
    fn get_started_prefers_an_onboarding_page_over_the_first_entry() {
        let items = vec![
            item("data-retention-policy", "Data Retention Policy", vec![]),
            item(
                "handbook",
                "Handbook",
                vec![item("handbook/getting-started", "Getting started", vec![])],
            ),
        ];
        assert_eq!(
            get_started_href(&items).as_deref(),
            Some("/docs/handbook/getting-started")
        );

        let items = vec![
            item(
                "handbook",
                "Handbook",
                vec![item("handbook/faq", "FAQ", vec![])],
            ),
            item("lekton", "Get started with Lekton", vec![]),
        ];
        assert_eq!(get_started_href(&items).as_deref(), Some("/docs/lekton"));
    }

    #[test]
    fn get_started_falls_back_to_the_first_section_then_the_first_document() {
        let items = vec![
            item("data-retention-policy", "Data Retention Policy", vec![]),
            item(
                "handbook",
                "Handbook",
                vec![item("handbook/faq", "FAQ", vec![])],
            ),
        ];
        assert_eq!(get_started_href(&items).as_deref(), Some("/docs/handbook"));

        let items = vec![item("policy", "Policy", vec![]), item("faq", "FAQ", vec![])];
        assert_eq!(get_started_href(&items).as_deref(), Some("/docs/policy"));
    }

    #[test]
    fn a_section_card_lists_subsections_first_and_counts_the_rest() {
        let page = |n: usize| item(&format!("api/page-{n}"), "Page", vec![]);
        let slugs = |links: &[NavItem]| links.iter().map(|l| l.slug.clone()).collect::<Vec<_>>();

        let guides = item("api/guides", "Guides", vec![page(9)]);
        let (links, more) = section_links(vec![page(1), guides, page(2)]);
        assert_eq!(slugs(&links), ["api/guides", "api/page-1", "api/page-2"]);
        assert_eq!(more, 0);

        // "+N more" takes a row of its own, so it never stands for one page.
        for (total, shown, left) in [(6, 6, 0), (7, 5, 2), (30, 5, 25)] {
            let (links, more) = section_links((0..total).map(page).collect());
            assert_eq!((links.len(), more), (shown, left), "{total} pages");
        }
    }

    #[test]
    fn first_doc_href_returns_first_top_level_item() {
        let items = vec![NavItem {
            slug: "getting-started".into(),
            title: "Getting Started".into(),
            parent_slug: None,
            order: 0,
            children: vec![],
        }];

        assert_eq!(
            first_doc_href(&items).as_deref(),
            Some("/docs/getting-started")
        );
    }

    #[test]
    fn first_doc_href_descends_into_children() {
        let items = vec![NavItem {
            slug: String::new(),
            title: "Section".into(),
            parent_slug: None,
            order: 0,
            children: vec![NavItem {
                slug: "guides/intro".into(),
                title: "Intro".into(),
                parent_slug: Some("guides".into()),
                order: 0,
                children: vec![],
            }],
        }];

        assert_eq!(
            first_doc_href(&items).as_deref(),
            Some("/docs/guides/intro")
        );
    }
}
