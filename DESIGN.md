---
name: Lekton
description: "The existing default portal identity, extended to the public website."
colors:
  light-primary: "oklch(50%    0.19  64)"
  light-primary-content: "oklch(98%    0.006 85)"
  light-secondary: "oklch(52%    0.14  248)"
  light-secondary-content: "oklch(97%    0.006 248)"
  light-accent: "oklch(60%    0.19  30)"
  light-accent-content: "oklch(98%    0.004 30)"
  light-base-100: "oklch(98.5%  0.003 85)"
  light-base-200: "oklch(95%    0.005 80)"
  light-base-300: "oklch(90%    0.009 72)"
  light-base-content: "oklch(21%    0.008 258)"
  dark-primary: "oklch(79%    0.155 72)"
  dark-primary-content: "oklch(14%    0.015 72)"
  dark-secondary: "oklch(65%    0.13  200)"
  dark-secondary-content: "oklch(10%    0.01  200)"
  dark-accent: "oklch(70%    0.17  35)"
  dark-accent-content: "oklch(10%    0.01  35)"
  dark-base-100: "oklch(11%    0.011 241)"
  dark-base-200: "oklch(15%    0.013 241)"
  dark-base-300: "oklch(22%    0.016 241)"
  dark-base-content: "oklch(91%    0.006 248)"
typography:
  body:
    fontFamily: "\"Plus Jakarta Sans\", \"Geist\", ui-sans-serif, system-ui, sans-serif"
  document-body:
    fontFamily: "\"Plus Jakarta Sans\", \"Geist\", ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.9375rem"
    lineHeight: 1.8
  website-display:
    fontFamily: "\"Plus Jakarta Sans\", \"Geist\", ui-sans-serif, system-ui, sans-serif"
    fontSize: "clamp(2.8rem, 6.65vw, 6rem)"
    fontWeight: 800
    lineHeight: 1.04
    letterSpacing: "-0.04em"
  website-headline:
    fontFamily: "\"Plus Jakarta Sans\", \"Geist\", ui-sans-serif, system-ui, sans-serif"
    fontSize: "clamp(1.875rem, 3.4vw, 2.95rem)"
    fontWeight: 800
    lineHeight: 1.14
    letterSpacing: "-0.04em"
  handbook-title:
    fontFamily: "\"Plus Jakarta Sans\", \"Geist\", ui-sans-serif, system-ui, sans-serif"
    fontSize: "clamp(2rem, 3.2vw, 3rem)"
    fontWeight: 700
    lineHeight: 1.22
    letterSpacing: "-0.04em"
  handbook-body:
    fontFamily: "\"Plus Jakarta Sans\", \"Geist\", ui-sans-serif, system-ui, sans-serif"
    fontSize: "1rem"
    lineHeight: 1.8
  menu-label:
    fontFamily: "\"Plus Jakarta Sans\", \"Geist\", ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.64rem"
    fontWeight: 700
    letterSpacing: "0.09em"
  code:
    fontFamily: "\"Fira Code\", \"JetBrains Mono\", ui-monospace, monospace"
rounded:
  selector: "0.4rem"
  field: "0.35rem"
  box: "0.5rem"
  badge: "0.3rem"
spacing:
  xs: "0.25rem"
  sm: "0.5rem"
  md: "1rem"
  lg: "1.5rem"
  xl: "2rem"
components:
  website-button-primary:
    backgroundColor: "{colors.light-primary}"
    textColor: "{colors.light-primary-content}"
    rounded: "{rounded.field}"
    padding: "0.8rem 1.25rem"
  website-button-primary-dark:
    backgroundColor: "{colors.dark-primary}"
    textColor: "{colors.dark-primary-content}"
    rounded: "{rounded.field}"
    padding: "0.8rem 1.25rem"
  website-text-link:
    textColor: "{colors.light-primary}"
  website-story:
    rounded: "{rounded.box}"
    padding: "1.5rem"
  app-menu-item:
    rounded: "{rounded.selector}"
    padding: "0.45rem 0.625rem"
  handbook-current-page:
    backgroundColor: "{colors.light-base-200}"
    textColor: "{colors.light-primary}"
    padding: "0.38rem 0.5rem 0.38rem 1rem"
  handbook-search-input:
    backgroundColor: "{colors.light-base-200}"
    textColor: "{colors.light-base-content}"
    rounded: "{rounded.field}"
    padding: "0.75rem"
  handbook-code-block:
    typography: "{typography.code}"
    rounded: "{rounded.box}"
    padding: "1rem"
---
# Design System: Lekton

## Overview

**Creative North Star: "Existing Lekton default identity"**

Lekton uses the existing portal identity: warm light surfaces, cool blue-slate dark surfaces, amber actions, and readable developer-oriented typography. The English showcase pairs an open book illustration with portal screenshots and an illustrative payments workflow. The Handbook carries the same identity into a searchable guide directory and step-by-step articles.

`style/tailwind.css` is the implementation authority for default colors, font stacks, spacing, and radii. `website/theme.mjs` extracts the shared font, surface, primary, and radius tokens at build time; this document records their current values rather than creating an independent palette. Application installations can override their styles through `public/custom.css`.

**Key Characteristics:**

- Shared application and website identity.
- Warm light / cool dark surfaces with amber emphasis.
- Compact controls, readable code, and small corners.

## Colors

### Primary

Amber identifies principal actions, links, the Lekton pages mark, and active navigation. Light uses the richer amber; dark uses the brighter amber with dark text on filled actions. The paired `primary-content` token owns contrast on filled controls.

### Secondary

The application retains slate-indigo in light and teal-blue in dark for secondary roles. These are incumbent tokens, not additional website accents.

### Tertiary

The application’s accent pair is warm terracotta in light and copper in dark. The showcase and Handbook use primary and neutral roles. Handbook code samples keep a dark slate surface and a warm copy control in both modes.

### Neutral

`base-100` is the page surface, `base-200` provides tonal grouping, `base-300` supplies borders and dividers, and `base-content` supplies text. Website muted text blends content with the current page surface using `color-mix(in oklch, …)`; it does not introduce separate fixed grays. Existing application success, warning, error, and info tokens retain their semantic meaning in the source stylesheet.

The frontmatter records both default modes in their source OKLCH notation. Component frontmatter shows light defaults and an explicit dark primary variant; actual implementations bind to theme-sensitive CSS variables.

## Typography

Plus Jakarta Sans is the shared interface and heading family; Fira Code distinguishes commands and code. Preserve the existing fallback stacks. Application body text enables `cv03`, `cv04`, and `cv11`; code enables contextual alternates and ligatures.

Application Markdown uses the `document-body` role, with headings in the same sans family and tighter tracking. Menu section labels are small, bold, spaced uppercase; interface badges follow a similar compact label treatment.

The showcase uses `website-display` for the opening line and `website-headline` for section titles. Both share the tracking of Handbook article titles and use a heavier weight. At 44rem and below, the opening size changes to `clamp(2.5rem, 13.2vw, 4.6rem)`. Introductory copy fits within 48ch.

Handbook articles use `handbook-title` and `handbook-body`, with paragraphs and lists limited to 70ch. Section headings step down to 1.55rem and 1.15rem. Code samples use 0.8rem Fira Code at 1.65 line height.

## Layout

The application’s established layout tokens are a sidebar width of (16rem), content maximum of (72rem), and header height of (3.75rem). Its shared spacing steps are captured in the frontmatter.

**Showcase.** The page takes 90% of the viewport up to 81rem. Opening copy and illustration occupy 46% and 52% with a 2% gap. The product tour pairs a 26% selector column with a 69% screenshot. Later sections split 44% and 50% with a 6% gap. Those later sections stack at 62rem. At 44rem the book moves below the opening copy and four horizontal choices sit above the screenshot. At 23rem header and action gaps shrink to 0.5rem.

**Handbook.** The page takes 94% of the viewport up to 92rem. A 15rem topic list and 12rem outline flank a reading column capped at 52rem. The directory uses the space beside the topic list for groups of links. At 75rem the outline becomes an inline disclosure and topics narrow to 13rem. At 60rem topics also collapse and the page takes 90% of the viewport. At 43rem the example follows its explanation in reading order, replacing the desktop 1:2 split.

## Elevation & Depth

The website is flat: borders, spacing, and tonal surfaces provide grouping without box shadows. The application retains its existing hover shadows on cards, dropdown shadows, subtle code-block shadows, and dark dot-grid background. The website’s restraint does not remove those incumbent treatments. Exact shadow and transition values are recorded in the sidecar.

## Shapes

Controls use the established field radius, selector items use the selector radius, and framed or grouped surfaces use the box radius. Badges have their own compact radius. Thin one-pixel borders distinguish adjoining surfaces. The Lekton mark combines an L with two turning pages. It uses a single solid fill inherited from the theme via `currentColor`. Interface icons retain their simple strokes.

## Components

- **Showcase actions.** The amber “Explore the product” link uses the field radius, a downward SVG arrow and a brighter hover. “Get started” uses a text link with a forward arrow and an underline on hover. Links and buttons show a 2px amber focus outline with a 3px offset.
- **Theme control:** a compact icon button cycles system → light → dark → system. Both surfaces use `lekton-theme` in local storage; system mode clears the saved override and follows the OS preference. The website switches the gallery screenshots with the page theme.
- **Navigation:** the public header links to Documentation and GitHub. Handbook topics and the page outline use an amber left rule for the current link. The current guide also has a tonal background. Application menu items use compact padding and an amber-tinted active background, with `aria-current="page"` identifying selection.
- **Fields:** application inputs, textareas, and selects retain the shared sans family and short border/shadow transitions. The Handbook search field sits in a bordered dialog with a status line and links to matching sections. Ctrl or Command plus K opens it. An unavailable index leaves the topic links accessible.
- **Chips and badges:** Application badges retain their compact uppercase typography and semantic variants.
- **Containers:** the product tour frames each screenshot with a thin border and box radius. The five-step payments example uses a lightly tinted panel with an amber rule above the selected step. Application cards retain their existing hover depth.
- **Product tour and walkthrough.** Native radio groups pair each label with its screenshot or scene. Keep the selected label amber and show keyboard focus on its visible text. The gallery can open a larger view in a dialog.
- **Handbook examples.** A filename or language and a Copy button sit above the code. Long standalone blocks scroll horizontally. Split examples wrap code alongside the explanation.
- **Static reading.** Topic groups use native disclosures. Article links, guide pagination and the tour choices work without scripts. The showcase scrolls smoothly unless reduced motion is requested. The Handbook uses immediate scrolling.

## Do's and Don'ts

### Do:

- **Do** inherit default theme tokens from `style/tailwind.css` and regenerate the website theme at build time.
- **Do** use the same Plus Jakarta Sans and Fira Code font stacks across application and public website.
- **Do** retain visible keyboard focus, responsive reading order, and reduced-motion support on the website.
- **Do** distinguish the portal screenshots and illustrative payments workflow from the running application.

### Don't:

- **Don’t** introduce an independently maintained website palette.
- **Don’t** restore the rejected loud blue marketing direction on the public website.
- **Don’t** apply the website’s split hero or flat depth treatment as a new rule for application screens.
