#[cfg(feature = "hydrate")]
use crate::components::diagnostics::internal::{record_audit_event, render_integrity_overlay};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogoConfig {
    /// Effective logo URL for light theme (None = use inline SVG fallback)
    pub light_url: Option<String>,
    /// Effective logo URL for dark theme (None = use inline SVG fallback)
    pub dark_url: Option<String>,
}

/// Server-side check: resolves which logo files are present in public/ and
/// returns the effective URL for each theme with the following priority:
///   logo-{theme}.svg  >  logo.svg  >  None (inline SVG)
#[server]
pub async fn check_logo_availability() -> Result<LogoConfig, ServerFnError> {
    let base = std::path::Path::new("public/logo.svg").exists();
    let light_file = std::path::Path::new("public/logo-light.svg").exists();
    let dark_file = std::path::Path::new("public/logo-dark.svg").exists();

    let light_url = if light_file {
        Some("/logo-light.svg".to_string())
    } else if base {
        Some("/logo.svg".to_string())
    } else {
        None
    };

    let dark_url = if dark_file {
        Some("/logo-dark.svg".to_string())
    } else if base {
        Some("/logo.svg".to_string())
    } else {
        None
    };

    Ok(LogoConfig {
        light_url,
        dark_url,
    })
}

const MARK_PATH: &str =
    "M12 19 34 8v62h57L79 91H12z M43 22 64 12 51 61h-8z M60 61l12-30 20-7-21 37z";

#[component]
pub fn LektonMark(class: &'static str) -> impl IntoView {
    view! {
        <svg class=class viewBox="0 0 100 100" fill="currentColor" aria-hidden="true">
            <path d=MARK_PATH/>
        </svg>
    }
}

#[component]
pub fn BrandedLogo() -> impl IntoView {
    let logo_config = Resource::new(|| (), |_| check_logo_availability());

    // Diagnostics audit state — tracks rapid-click sequences on the brand mark
    #[cfg(feature = "hydrate")]
    let audit_counter = StoredValue::new(0u32);
    #[cfg(feature = "hydrate")]
    let audit_ts = StoredValue::new(0f64);

    #[cfg(feature = "hydrate")]
    let on_logo_click = move |_ev: leptos::ev::MouseEvent| {
        let mut counter = audit_counter.get_value();
        let mut ts = audit_ts.get_value();
        let triggered = record_audit_event(&mut counter, &mut ts);
        audit_counter.set_value(counter);
        audit_ts.set_value(ts);
        if triggered {
            if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                render_integrity_overlay(&doc);
            }
        }
    };

    #[cfg(not(feature = "hydrate"))]
    let on_logo_click = move |_ev: leptos::ev::MouseEvent| {};

    view! {
        <a aria-label="Lekton home" class="flex items-center gap-3 text-xl font-bold tracking-tight hover:opacity-80 transition-opacity" href="/" on:click=on_logo_click>

            <div class="relative w-8 h-8 flex items-center justify-center">
                <Suspense fallback=move || view! {
                    <LektonMark class="w-7 h-7 text-primary"/>
                }>
                    {move || {
                        if let Some(Ok(config)) = logo_config.get() {
                            let light_url = config.light_url;
                            let dark_url = config.dark_url;

                            if light_url == dark_url {
                                // Same source for both themes (or both absent): single element, no theme classes needed
                                match light_url {
                                    Some(url) => view! {
                                        <img src=url alt="Logo" class="w-full h-full object-contain" />
                                    }.into_any(),
                                    None => view! {
                                        <LektonMark class="w-7 h-7 text-primary"/>
                                    }.into_any(),
                                }
                            } else {
                                // Different source per theme: render both overlaid, CSS controls visibility
                                view! {
                                    {match light_url {
                                        Some(url) => view! {
                                            <img src=url alt="Logo" class="absolute inset-0 w-full h-full object-contain lekton-logo-light" />
                                        }.into_any(),
                                        None => view! {
                                            <LektonMark class="absolute inset-0 w-7 h-7 m-auto text-primary lekton-logo-light"/>
                                        }.into_any(),
                                    }}
                                    {match dark_url {
                                        Some(url) => view! {
                                            <img src=url alt="Logo" class="absolute inset-0 w-full h-full object-contain lekton-logo-dark" />
                                        }.into_any(),
                                        None => view! {
                                            <LektonMark class="absolute inset-0 w-7 h-7 m-auto text-primary lekton-logo-dark"/>
                                        }.into_any(),
                                    }}
                                }.into_any()
                            }
                        } else {
                            // Resource not yet resolved or server error — show inline SVG
                            view! {
                                <LektonMark class="w-7 h-7 text-primary"/>
                            }.into_any()
                        }
                    }}
                </Suspense>
            </div>

            // Brand name
            <span class="hidden sm:inline truncate max-w-[150px] text-base-content">
                "Lekton"
            </span>
        </a>
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    #[test]
    fn built_in_mark_inherits_color_and_matches_the_favicon() {
        let html = view! { <LektonMark class="text-primary"/> }.to_html();
        assert!(html.contains(r#"fill="currentColor""#));
        assert!(html.contains(MARK_PATH));
        assert!(include_str!("../../public/favicon.svg").contains(MARK_PATH));
    }
}
