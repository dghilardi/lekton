# Product Requirements Document: Lekton

| **Project Name** | Lekton |
| --- | --- |
| **Status** | Living document — reflects the shipped product (v0.24.x). The original phases 1–4 are delivered; see `IMPLEMENTATION_ROADMAP.md` for current state. |
| **Target Stack** | Rust (Leptos, Axum), MongoDB, S3, Meilisearch |
| **Primary Goal** | Replace the static Nextra fork with a dynamic, high-performance, RBAC-aware portal. |

---

## 1. Executive Summary

**Problem:** The current documentation portal (Nextra fork) suffers from high maintenance overhead, requires full site rebuilds for content updates, forces a monolithic repository structure, and lacks granular access control for sensitive documentation.

**Solution:** Build Lekton, a custom Server-Side Rendered (SSR) portal using Rust. This platform will decouple content from code, allowing microservices to inject their own documentation via CI/CD, enforce strict Role-Based Access Control (RBAC) at the server level, and provide a unified interface for API Schemas (OpenAPI/AsyncAPI).

---

## 2. User Personas

1. **The Viewer (Junior/Public):** Can only access public guides and onboarding docs. Needs fast search.
2. **The Developer (Internal):** Can access architecture decision records (ADRs), internal API schemas, and deployment guides.
3. **The Contributor:** Uses the Web UI or CI pipelines to update documentation. Needs confidence that their links aren't broken.
4. **The Admin:** Manages user roles and integration keys for microservices.

---

## 3. High-Level Architecture

The system follows a **Headless CMS** architecture where the Rust backend acts as the orchestrator between storage, search, and the frontend.

### Core Components

*   **Frontend:** **Leptos** (Rust). Handles SSR, hydration, and client-side interactivity.
*   **Backend API:** **Axum** (Rust). Handles auth, ingestion logic, and schema validation.
*   **Metadata Store:** **MongoDB**. Stores document hierarchy, permissions, versioning, and link graphs.
*   **Blob Store:** **S3**. Stores raw Markdown/MDX files and schema artifacts (JSON/YAML).
*   **Search Engine:** **Meilisearch**. Stores indexed content with protected tenant tokens.

### Public Project Website

The static English website introduces Lekton through real portal views and
a self-paced feedback example. A separate handbook under `/docs/` covers Git
publication, agents, access, operation and reference material. It shares the
portal's theme tokens, supports light, dark and system themes, and provides
static navigation and readable examples without JavaScript. Search uses a
local index. The former Italian entry point redirects to the English site.
GitHub Pages publishes the site independently of the portal backend.
See [website.md](website.md).

---

## 4. Functional Requirements

### 4.1. Authentication & Authorization (RBAC)

*   **Auth Provider:** Integration with company OIDC/OAuth provider (e.g., Keycloak, Okta, Google Workspace).
*   **Access Levels:** Rather than a fixed role enum, Lekton uses a **dynamic `access_levels` collection** (e.g. `public`, `internal`, `developer`, `architect`) with per-user read, write and draft grants stored on each user. `public` and `loggeduser` are implicit. Admins are a boolean flag on the user. (See §5 data models.)
*   **Granularity:**
*   Every document and schema version must have a `min_access_level` field in MongoDB.
*   The Axum middleware must reject requests to restricted paths before fetching content from S3.
*   **Requirement:** Users must never see a link in the sidebar or search result for a document they cannot access.

#### Administrative permissions

Content access levels continue to govern visibility. Administrative actions
also require a functional permission for the target. For each action, one
unexpired grant must cover both the permission and the target. Global grants
cover every source. Source grants match an exact, case-sensitive source ID
and never authorize a global action. Source names are independent of slug
prefixes. Missing grants deny access.

| Built-in role | Scope | Delegated operations |
| --- | --- | --- |
| Access Administrator | One existing non-system access level | Delegate that level to users and other levels |
| Content Manager | Global or source | Edit, publish and archive documents |
| Source Maintainer | Global or source | Read and manage source metadata, promote releases and manage feedback |
| Feedback Manager | Global or source | Read, claim, resolve and reopen feedback |
| Platform Operator | Global | Reindex search, RAG and schemas, inspect and perform maintenance |
| Auditor | Global | Read audit events |

Access Administrator grants require an exact `access_level` scope. Existing
global grants for this role confer no authority. A Super Admin must replace
them with explicit grants. Managing a level does not grant content access.

Auditor grants are only global, because an audit event can span several
sources. Refuse new grants on a source, in roles and in PAT limits. Existing
ones confer no authority and the role editor shows them as inactive, like the
old global Access Administrator grants. Such a grant may be sent back exactly
as stored, even after it expires, so other roles of the same user can still be
saved, but never added, altered or restored after its removal.

Super Admin remains the existing account flag. Role assignment, document
reclassification and instance settings stay reserved to Super Admin during
rollout. This policy defines the delegation rules. Until an endpoint loads
grants and enforces the policy, its existing admin requirement stays in effect.
Web and REST administrative requests verify the current Super Admin flag, so
demotion takes effect on the next request even with an existing session.

Search, RAG and schema reindex operations accept a global Platform Operator
grant on both REST and Leptos. They reload the account and grants on each
request. Portal navigation shows **Admin** (pointing to the first allowed
`/admin/*` section) and filters the administration sidebar to the sections the
reader's live grants and enabled features permit (including **Indexes** for
Platform Operators when at least one index is enabled). Pure global Content
Managers keep **Create Page** in the account menu without an **Admin** link.
Other admin sections stay restricted. Render the signed-in menu from the
session alone. After hydration, load delegated navigation separately for the
current reader. A slow or failed grant lookup must leave the account menu
usable and keep delegated navigation hidden.
Navigation hints never authorize a server operation.
MongoDB stores a versioned set of grants per user in `role_assignments`,
keyed by `user:<id>`. Replacements must match the current revision, starting
at zero for a missing record. Report a stale revision as a conflict before
validating the grants. Revoking the final grant retains the revision.

The Users panel lets Super Admins edit another user's grants
independently of access levels. Save the whole set through the audited REST
API. On revision conflict, keep the draft visible until explicit reload and
never retry it against a newer revision.

#### Delegated user access

Reload the current account and active grants on each REST or Leptos request.
An Access Administrator may list non-admin users and the level catalog.
Exclude provider identifiers, spending plans and login times. Forbid changes
to self, Super Admins, writing and draft privileges. Require explicit grants
for each added or removed direct level and all of its transitive parents.
Preserve unrelated assignments. Compare the observed account state at write
time and report concurrent edits as conflicts. Audit `users.manage_access`
with assigned levels and flags before and after each requested change.
Refusals omit the submitted changes.

After hydration, show **Access Levels** and **Users** in the filtered
administration sidebar (reachable via **Admin**) for scoped Access
Administrators. Disable unsupported levels. Keep
role controls, spending plans and writing flags exclusive to Super Admin.
Offer deletion only on non-system levels the account controls. Never call
the budget endpoints for delegates.

For inheritance edits, check the changed parents and their full ancestry.
A grant on `infra-docs` permits adding it to `cloud-developer` even without
a grant on `cloud-developer`. Protect system levels and the actor's current
direct and indirect levels. Reject metadata changes and conflicting updates.
Ownership of the receiving level alone never suffices.

A current Access Administrator may create an empty non-system level under
the requested name. Refuse a delegated creation while documents, prompts,
schema versions, users, other levels, service tokens or role grants still
name it, so a delegate never reclaims old records. Give the creator a separate management grant
bounded by the longest active access delegation. The caller never supplies
the grant or the expiry. Record creation and the role update under one
request ID. Use the observed role revision and never retry a conflict.
Standalone MongoDB can leave an empty level without a confirmed grant.
A Super Admin must reconcile that case in the role editor.

Delete a level only while no document, prompt, schema version, user, other
level or service token refers to it, whoever asks. An Access Administrator
may delete such a level if they control it. Deletion first removes every
grant on the level, recording each role change under the deletion's request
ID. The check and the deletion are not atomic: a concurrent write can still
leave a dangling reference, which only a Super Admin can reclaim.

#### Administrative audit history

Only Super Admins and Auditors may read this history. Check the current
grants on each page, including requests using filters or cursors.

The `list_audit` server function returns role changes, user access
assignments, access level catalog operations, administrative feedback
events, source metadata operations, credential changes and CI
publications in a single timeline.
Decode only explicitly supported actions. Exclude
other actions until they have an explicit disclosure policy. Support
exact filters by action type, actor ID, target user ID, target level name
and request ID. The actor and target user filters also accept the email of an
account, in any case. `list_audit` returns the current name and email of the
users on the page next to the events: the stored events keep only their IDs,
and an ID without an account is shown as it is. A level name matches the catalog target, not a value
inside a user assignment. Return up to 25 records ordered by descending
timestamp and MongoDB document ID. Keep `list_role_audit` restricted to
role changes for existing clients.

The filtered administration sidebar links to **Audit Log** at `/admin/audit`
for eligible sessions. The panel shows UTC timestamps, actor, target, channel and
outcome. Readers can compare previous and proposed values. Selecting a
request ID resets pagination and clears all other filters to include
related actions such as the automatic grant on a newly created level.

Authenticated role changes append typed records to `audit_events`. Records
identify the actor, target user, action, channel, UTC time and request ID.
Refusals omit the supplied grants. Before replacing roles, persist a requested
event with the expected and proposed revisions and grants. Failure to append
the request prevents the write. Append the outcome under the same request ID.
Standalone MongoDB cannot commit both collections atomically. An unmatched
request or unknown outcome requires reconciliation against the stored
revision and grants. A missing outcome is never proof of success.
A refused request may name a user or level that does not exist. Store the
name as received only if it has 1 to 256 bytes and no control characters.
Otherwise record the event with the target `(invalid)`.
The same applies to an old level that has such a name: its request ID still
links the events of one change.
An access level create or update that names an unknown parent level is refused
before the requested change, which lists the parents, is recorded.
The application exposes no update or deletion operations for audit events.
There is no automatic expiration in this first release.

The **CI publications** filter includes document imports, non-dry-run document
syncs, release finalization and promotion, schema ingestion and prompt ingestion,
and schema and prompt syncs that archive something.
Use the stable database token ID as the actor, or `legacy` for the environment
token. Keep the existing authentication and authorization checks. Record
authenticated refusals of releases, schemas and prompts as denied or rejected.
Document imports and syncs record only the refusals of a token not bound to
the source, so a missing event does not prove that nobody tried. Persist a
request before writing and block the write if the request cannot be recorded. Append the outcome
under the same request ID. A failure to log the outcome must not turn a saved
publication into a failed request. Reconcile unknown or missing outcomes
against the stored job, document, release, schema or prompt.

Finalizing the first release of a source also promotes it and archives its
unversioned pages. Only the finalization is recorded.

Record the source ID and release for documents and releases. Identify a schema
by name and version and a prompt by slug. Omit empty identifiers, identifiers
over 256 bytes and those containing control characters. Omit raw credentials,
content, hashes, request payloads and error messages.

An import records whether the document, schema or prompt was saved or unchanged.
Document imports also report whether indexing completed. A queued import
records the job ID and attempt. A document sync records pending uploads,
unchanged documents, archive candidates and confirmed archive operations.
Schema and prompt syncs (`sync_schemas`, `sync_prompts`) record the same. They
have no source ID. Record them only when archiving was requested and either there
is something to archive or the token is refused: otherwise they write nothing.
A dry run never archives and leaves no event. The outcome of every sync lists the
first 100 archived pages, prompts or schema versions by name, next to the total,
including when it fails halfway.
Pending uploads stay distinct from successful imports. Chunk and embedding
activity belongs to indexing telemetry.

#### Audit of access levels

Super Admins manage the access level catalog, and Access Administrators the
parts described above. REST and Leptos check the
current account before creating, updating or deleting a level. Both record
`access_levels.manage` in `audit_events` with the operation and level name.
The required intent includes observed and proposed parent lists and indicates
whether the label or description changed. Free text is excluded. The outcome
uses the same request ID. Check the current graph if the outcome is missing
or unknown. The panel distinguishes an absent level from a level with
no parents.

#### Documentation feedback scope

Use the exact source ID of the document named by the feedback target URI.
All releases of its slug must have the same owner. A missing target, an
unknown URI, an orphan or conflicting owners require a global grant.
Related resources, slug prefixes and delivery repositories cannot confer
access. Read current grants on each request and combine only live grants
covering the requested permission.

Apply ownership and search filters before counting and paging in MongoDB.
A scoped cleanup skips the whole claim if reopening it would cancel a
pending delivery outside the caller's grants. Check the feedback revision
again on write. Changes to documents and feedback in different collections
are not atomic.

#### Feedback audit events

Record the actor, channel, typed action, request ID, UTC timestamp and
outcome. Use stored feedback and delivery IDs when available. Group the events
from one sync under a single request ID. Include a count for applied
batch operations. Exclude report text, notes, PR URLs, raw arguments and
credentials. The sync actor is the token name. A retry of an already
completed delivery must not produce another applied event.

Persist intent before a write. If recording intent fails, skip the write.
Record conflicts separately from rejected input and denied access. An
unknown or missing outcome requires checking the current feedback state.
Keep audit access global even when feedback management is delegated.

#### MCP feedback reads

List reports with `feedback.read` on their current target. Restrict
delivery filters and returned deliveries to granted sources. Show document
metadata to delegates only for readable, current, unarchived documents
within scope.

Search always covers the caller's own reports. `feedback.read` adds the
reports it covers, within the bounds of the PAT. For delegates, exclude
reference fields from the match and hide related documents they cannot see;
a source delegate does not receive related report IDs.
Revocation and expiry affect the next tool call with the same PAT.

#### MCP feedback writes

Require `feedback.claim` on the current target for each workflow step.
Adding, linking and cancelling a delivery also require permission on
its source. Preserve claimant checks and reserve the cancellation override
for Super Admins. Return only deliveries the caller can manage.

Require `feedback.reopen` on the target and all pending delivery sources
for stale cleanup. Preserve the existing cleanup exception for unbounded
machine PATs. Only a bounded machine PAT (see below) holds role grants.

#### Web feedback management

Apply `feedback.read` to lists and duplicate choices. For delegates,
exclude reference fields from search and show a target link only for a
readable current document. Hide unchecked related links and out-of-scope
deliveries. A source delegate must not receive arbitrary related report IDs.

Resolve with `feedback.resolve` on the stored target. Marking a duplicate
also needs the same permission on the chosen report. Manual completion
requires permission on the delivery source and a non-empty note. Recheck
on every submission. Return the same error for unknown and inaccessible
reports. Require audit intent and save at the observed revision.

#### Delegated feedback navigation

Show **Documentation Feedback** to Feedback Managers and Source Maintainers
with a live read grant while the feature is enabled. Keep the signed-in menu
usable during lookup. Do not mount the panel until the grant is known.
A disabled feature returns the not-found page. The navigation hint never
authorizes a server function.

#### Source registry reads

When the registry is enabled, require live `sources.read` permission.
Filter both document counts and stored metadata by exact source ID before
merging the results. Include metadata-only sources and discovered sources
without metadata. Delegates see external contacts. Linked user records
remain available to administrators, including legacy unbounded machine
PATs on MCP. This grants no additional document or user directory access.

#### Source metadata audit

Record `sources.manage` with save or delete, actor, time, channel, request ID,
outcome and the verified source ID when available. Exclude metadata values,
URLs and contacts. Require a persisted intent before writing. A missing or
unknown outcome needs reconciliation. Only Super Admins and global Auditors
can read these events.

#### Credential audit

Route every PAT and service token write, from REST and the web UI, through one
audited writer. Record `credentials.manage` with create, activate, deactivate
or delete, actor, time, channel, request ID, outcome, the token ID, its kind
(`pat`, `machine`, `service`) and, for a PAT, its owner as `target_user_id`.
Never record the raw token, its hash, its name or its scopes. Record refusals,
including non-admin calls to admin operations, before request validation.
Record a PAT request that fails validation as rejected, with the kind and the
owner only, never what the caller sent.
Require a persisted intent before writing; a failed intent blocks the write.
A missing or unknown outcome needs reconciliation. Only Super Admins and
global Auditors can read these events.

#### Bounded PATs

A PAT created with `limits` is bounded; one without keeps the legacy
behaviour (the owner's full current rights, or full admin for a user-less
PAT without access levels). `limits` holds role grants, optional access
levels and a write flag. On MCP, a bounded PAT:

- holds a permission on a target only if its own grants allow it and, for a
  user PAT, its owner's current grants allow it too. A current Super Admin
  owner allows any grant. Source lists are the intersection of both;
- never acts as an administrator, even for a Super Admin owner;
- reads the listed levels its owner can read now (any level for a Super
  Admin owner), or the owner's levels when none are listed;
- writes only when both the token and its owner may write.

Owner checks run on every call, so revoking a role, a level or Super Admin
status limits the token at its next call. A user-less bounded PAT holds only
its grants. Grants must target a supported scope, not be expired and not
repeat. Grants on a scope the owner does not hold are accepted but grant
nothing. Bounds are fixed at creation; existing PATs are unchanged.

The profile and the machine token form create limited tokens by default.
They offer only what can take effect: a Super Admin sees every global role
except Access Administrator and every non-system level; other users see
their current, unexpired grants except Access Administrator, and their
levels. Writing is offered only to owners who may write. Token lists show
each token's limits, or that it has none.

Tokens without limits are migrated by configuration.
`mcp.allow_unlimited_pats` defaults to `true`, so upgrades change nothing.
When a Super Admin sets it to `false`, Lekton gives every PAT without limits,
active or not, the limits that keep it working at the next start:

- a user's token: the owner's current grants (except Access Administrator),
  reading the owner's levels and writing as the owner;
- an administrator's token, and a full-admin machine token: the five global
  roles a Super Admin can put in a token and the explicit list of non-system
  levels at that moment, because a token never acts as an administrator;
- a scoped machine token: its own levels and write flag, with no roles.

A bounded machine token never reads drafts, so a converted full-admin machine
token loses them. An integration that needs drafts must use the PAT of a user
who may read them.

Each conversion records a `limit` credential event on the `system` channel.
Only tokens still without limits are changed, so later starts change
nothing; a token whose conversion fails stays rejected and is retried at the
next start. Grants and levels added to the owner later are not added to a
converted token. REST and the web forms refuse to create tokens without
limits and stop offering them. MCP still rejects any PAT without limits with
401, and token lists mark it **Blocked**.

#### Source metadata writes

Resolve each delegated target from the current registry or an exact document source ID.
A grant alone cannot register a new ID. Require the registry feature and a
live `sources.manage` grant for every delegated save. Source Maintainers
may change the display name, description and external contacts. Apply the
change in one database update that preserves current linked accounts,
repository settings, automation and creation time. Linked accounts precede
external contacts after a delegated edit. Update existing metadata without
upsert so a concurrent deletion stays effective. Concurrent edits of the
same descriptive fields use the last saved values.

Super Admins may also register metadata before the first ingestion.
Only Super Admins can save repository URLs, mainline branches, linked users
and automated review settings or delete metadata. Deletion leaves documents,
grants and releases intact. A maintainer contact confers no permissions.

#### Source publishing tokens

With the source registry on, a source accepts CI writes only from the service
tokens bound to it. This adds to the token's document scopes, and applies to
imports (also when a queued job starts), syncs including previews, release
finalization and promotion, and delivery calls. Record refusals for imports,
syncs, release finalization and promotion in the Audit Log.
With the registry off, only scopes apply.

A source with no active token accepts any token its scopes allow. It is bound
to the first scoped token that publishes successfully and covers all its
current pages. A sync binds only if it is not a preview, lists documents and
the source already has pages. A token covering part of the source publishes
without being bound. The environment token is never bound: it can publish
unbound sources only. Binding compares the stored tokens atomically, so
concurrent first publications bind one token. An import already running when
another token is bound may still complete.

Deactivated tokens hold nothing: once a source has no active token, the next
one that covers it takes over at its next publication.

A new service token names at least the first level of every scope; `*` is
refused, and existing `*` tokens keep working. Active tokens may overlap only
with the registry on. A page belongs to one source across all its releases, so
an import for another source is refused whatever release it names.

`sources.manage` on the source allows listing, adding and removing its tokens.
Offer only active, writable service tokens whose scopes match at least one of
its pages; show their names but not their scopes. A Super Admin may also bind
a source without pages. Record each change, automatic ones included, with the
source and token IDs and the intent before the write. Deleting source metadata
keeps its tokens.

A delivery completes only through its own source.

#### Source registry navigation

Gate the **Sources** sidebar entry, the **Admin** landing target and the direct
route on the sources feature.
Mount the source panel only after a live navigation hint or administrator
check. Do not fetch the user directory or render privileged controls for
delegates. Server functions independently enforce permissions.

### 4.2. Ingestion Pipeline (The "write" path)

The system supports two methods of ingestion:

**A. CI/CD Injection (API)**

* Microservices utilize a dedicated endpoint: `POST /api/v1/ingest`.
* **Payload:** Service Token, Markdown content, Metadata (Category, Version).
* **Behavior:** Atomic update. If the document body changes, preserve the outgoing body as a new editorial revision before replacing it; if the document does not exist, create it. Ingesting an archived document, prompt or schema version publishes it again, even if nothing else changed.

Document API imports use a persistent MongoDB queue and S3 staging. One worker
across all replicas processes jobs sequentially, recovering abandoned work after
a renewable lease expires. Identical active requests share a job; credentials
are never persisted with the job or staged content.

`POST /api/v1/ingest` waits up to `ingest.wait_seconds` (default 20). Completed
imports retain the synchronous response. Pending imports return `202` only when
`Lekton-Long-Polling: true` is supplied; legacy clients receive `409` with
`ingest_pending`. The job continues after HTTP disconnect. Authenticated,
scoped `POST /api/v1/ingest/jobs/{id}/poll` waits for completion using the same
bound and reports queued, processing, succeeded or failed state. New CLI clients
wait for success before finalizing/promoting releases and fail the build on job
failure or the CLI's overall deadline. Sources with pending imports cannot start
an archiving sync, finalize or promote a release.

**Source attribution.** On each document, `POST /api/v1/sync` accepts
`provenance: {"mode":"replace","digest":"…"}` or `{"mode":"clear"}`.
`POST /api/v1/ingest` takes the same operation, with an `attribution`
object in place of the digest for `replace`. The object carries the source
(`{"type":"git","revision":"…"}`), author display names, changes
(`{"revision":"…","author":0}`), and line spans
(`{"from":1,"to":4,"change":0}`). Author and change references are zero-based
array indices. Spans use one-based Markdown body lines and an exclusive end.
The digest is unpadded base64url SHA-256 of the UTF-8 compact JSON array
`["git", authors, changes, spans]`, using the field order above.

The map is stored per source ID, source path, and release, and is tied to
the ingested Markdown hash. An omitted operation leaves matching attribution
in place. Replacing only the map does not create an editorial revision or
reindex the document.

The reader checks the resolved release's visibility and the served Markdown
hash before showing **Contributors**. Selecting mapped text offers **Go to
source** for one commit or lists the available commits for a mixed selection.
Commit links use the registered GitHub, GitLab, or Bitbucket repository.
Contributors remain visible when the source has no supported commit link.
Selections in unmarked content, such as a fenced code block or raw HTML,
offer no commit link on their own.

**B. Web Editor (GUI)**

* **Technology:** **Tiptap** (via `leptos-tiptap`) or **Milkdown**.
* **Features:** WYSIWYG editing, Markdown shortcut support, Image upload (to S3).
* **Validation:** BEFORE saving, the backend parses the AST (Abstract Syntax Tree) to validate internal links.
* **Page content:** a page is stored as Markdown until a change made in the
  visual editor is saved, then as HTML. The reader, its table of contents,
  backlinks and asset references accept both. Before a page opens, the browser
  runs it through Tiptap and compares the result: a page Tiptap would not give
  back whole (tables, task lists, diagrams, callouts, other HTML) opens as
  Markdown source instead. A save that does not touch the content stores it as
  it was.
* **History:** a save that changes the content first archives the previous one as
  a revision, and is refused if that fails: a hand-authored page has no other copy.
* **Assets:** the list below the editor shows every asset with its path and the
  pages recorded as using it, can be filtered, and asks before deleting.
* **Who may edit:** a Super Admin or a global Content Manager (`documents.edit`
  on the global scope), checked against current grants on every call. The
  editor writes only hand-authored pages: synced and upload-form pages stay
  read-only there. A Content Manager opens and saves only pages they can read
  (draft pages need draft access), picks a new page's level among those they
  read, and cannot change an existing page's level: reclassification stays with
  Super Admins. Source-scoped Content Manager grants do not cover hand-authored
  pages, which belong to no source. Editor image and file uploads need the same
  permission. Browsing and deleting every asset stays with Super Admins.
* **Audit:** every save attempt records an intent before the write and then its
  outcome (`documents.edit`), with the slug and resulting level only, never the
  title or body. A refusal before the page is resolved records no slug.
* **PDF upload form** (`document_upload` feature): the same people, under the
  same level rules, create and edit documents from a PDF, generate their summary
  and upload the file. A Content Manager links or summarizes only a PDF they
  uploaded that no page links yet, or one whose linking pages they can all
  read, so a PDF never reaches readers its pages keep it from. Saves are
  audited like editor saves (`documents.edit`).
* **Archiving:** upload-form documents can be archived by a Super Admin or a
  global Content Manager (`documents.archive`) who can read them. Each attempt
  is audited as `documents.archive` with the slug and level. Archiving
  hand-authored pages is not offered yet.

### 4.3. Documentation Rendering

* **Format:** Support for GitHub Flavored Markdown (GFM) and MDX-lite (custom Rust components injected into the stream).
* **Performance:** Time to First Byte (TTFB) < 50ms.
* **Navigation:** Dynamic sidebar generation based on the user's role and the MongoDB hierarchy tree.
  The sidebar lists the top-level section that holds the page in that tree,
  whatever the page's URL says. It opens at the current page with only the
  groups around it unfolded, then leaves them as the reader sets them until the
  section changes. A group with a document of its own lists it as its first
  entry. On small screens the drawer also lists the other sections, folded on
  documentation pages.
* **Breadcrumb:** Home, the folders that hold the page in the navigation tree
  and, except on phones, the page's title. A page the tree leaves out, such as a
  hidden one, counts as filed in its closest listed folder.
* **Section pages:** The URL of a folder shows its entries as the sidebar lists
  them, subsections marked and counted apart from pages, when it has no document
  the reader can open.
* **Page title:** A page whose text has no H1 shows the document's title above
  it, unless its first heading already repeats the title.
* **On This Page:** On wide screens, the page's H2 and H3 headings, with the one
  being read marked and kept in view.
* **Home page:** `/` shows the document with the slug `home` to the readers who
  can open it, under the same rules as any other page (access level, drafts,
  archiving, release pins), and a standard welcome to everyone else. Below it,
  the top-level sections of the reader's navigation tree, each with up to six of
  its pages, subsections first. The `home` document is left out of the
  navigation tree. Beside the sections, the five sources with the most recent
  changes among the pages the reader can open: one row per source, with the
  pages written on its last day of changes as up to three links and a count.
  Pages without an import source are grouped by top-level section.

### 4.3.1. Documentation Release Versioning

* Release versioning is source-scoped and feature-gated. A document identity is
  `(slug, release)`, while a slug remains owned by exactly one source.
* `lekton-sync --version` stages the complete expected manifest. The CLI
  finalizes it only after every requested upload succeeds and the server verifies
  source paths plus content and metadata hashes. Only finalized releases are
  selectable or promotable.
* Finalizing a source's **first** release archives the unversioned set that
  release supersedes, then aliases it as `latest`. A release nothing
  aliases resolves for nobody, so publishing without promoting must not leave a
  source unreachable — and a run whose uploads fail must leave the previously
  live documents in place. If finalization fails after moving the alias,
  finalizing the same release again completes the promotion and its re-index.
* A source that has published a release must name one in every later sync and CI
  import. Refuse the others: an unversioned page would compete with the page of
  the `latest` release.
* Finalizations and promotions run one at a time in each server process, so two
  at once cannot undo each other or leave a source without a `latest` page.
* `--latest` moves a source alias after finalization. The service token must have
  write scope for every active document affected by the promotion. The recorded
  re-index backlog covers exactly the slugs whose `latest` membership changed,
  including pages a first release superseded and archived.
* Unpinned reads, full-text search, and RAG resolve one `latest` copy per slug.
  Promotion reconciliation is persisted on the alias and acknowledged slug by
  slug only after search/RAG succeeds, so failed deletes remain retryable across
  restarts. The server resumes the remaining slugs at startup, unless an enabled
  index is unavailable. A promotion that stopped before its pages became `latest`
  is left to a retry of the same release.
* Older releases remain readable through repeated `v=source:release` query
  parameters. All internal documentation navigation preserves the complete pin
  set and URL fragments.
* Asset references store both slug and release. Asset serving and attachment ACL
  derivation must resolve that exact document copy, never an arbitrary slug
  match from another release.
* Editorial change history uses the term **revision** and is independent from
  source releases.

### 4.4. Schema Registry

* **Supported Formats:** OpenAPI (v3.0, v3.1), AsyncAPI (v2+), JSON Schema.
* **Versioning:**
* Store multiple versions of a schema (e.g., `1.0.0`, `1.1.0`, `2.0.0-beta`).
* UI allows switching between versions via a dropdown.


* **Visualization:** Embed **Scalar** or **Redoc** for OpenAPI; **AsyncAPI-React** for event driven architectures.

### 4.5. Intelligent Search

* **Engine:** Meilisearch.
* **Full text:** One entry per document, searchable by title, preview, slug, tags and the full plain-text body (Markdown or editor HTML; code kept verbatim). Attribute order favours metadata over body-only matches after Meilisearch's word, typo and proximity rules. Results carry the preview, or a cropped snippet around a body match, never the body itself. Meilisearch stores every indexed body, so direct (tenant-token) clients would need their own attribute restrictions.
* **Attachment backfill:** Search reindex fills missing full-page text from original S3 attachments through native extraction only, verifies stored previews and serializes updates with ACL writes. It never automatically re-transcribes scanned pages or embeds chunks.
* **Attachment text:** Extracted attachment text (PDF pages, plain-text files) lives in a separate `attachment_chunks` index, one entry per page, searchable by preview, filename, linking document title and the page's full text. Hits link to the first linking document and show a snippet around the match, never the whole page.
* **Scoped Search:** When a user logs in, generate a temporary Meilisearch Tenant Token containing the filter: `filter = "role IN ['public', 'user_role']"`.
* **Vector Readiness:** Ingestion pipeline must be extensible to generate embeddings (via `rust-bert` or OpenAI API) and store them for future RAG (Chat with Docs) features.

---

### 4.6. Data Maintenance

* Administrators can list embedding-cache namespaces with counts and estimated
  sizes, and confirm deletion of unused namespaces. Every namespace produced by
  the running configuration is protected on the server.
* A read-only consistency report compares MongoDB ownership and live content
  with paginated S3 listings, Meilisearch and Qdrant. It provides counts and at
  most 20 examples per category, and identifies disabled or unavailable stores.
* Historical revisions are retained per slug: keep the newest 10 by default,
  with `LKN__STORAGE__REVISION_KEEP_LAST=0` meaning unlimited. Missing configuration
  uses the default. Pruning deletes Mongo metadata before S3, preserves objects
  shared by surviving revisions, and never fails ingestion. A revision is recorded
  and retention runs only after its outgoing body is successfully archived to S3;
  archive failures are logged while ingestion continues, and refuse a save from
  the web editor. Administrators can preview the count and confirm a sweep of
  existing history. Revision numbering remains monotonic because the latest
  revision is always retained.

## 5. Data Models (MongoDB Draft)

### Collection: `documents`

```json
{
  "_id": "ObjectId(...)",
  "slug": "engineering/deployment-guide",
  "title": "Deployment Guide",
  "summary": "How to deploy services to Kubernetes.",
  "s3_key": "docs/eng/deploy_v4.md",
  "access_level": "developer",
  "is_draft": false,
  "service_owner": "devops-team",
  "last_updated": "ISO8601",
  "tags": ["k8s", "cicd"],
  "links_out": ["/docs/setup", "/schemas/api-v1"],
  "backlinks": [],
  "parent_slug": "engineering",
  "order": 10,
  "is_hidden": false,
  "source_id": "payments/docs",
  "source_path": "docs/deployment.md",
  "release": "2.0.0",
  "is_latest": true,
  "needs_reindex": false
}
```

`needs_reindex` is one flag for all derived indexes: it is set when a write
failed to bring the document into search or RAG, and cleared only by a pass that
brought it into every enabled index — a later ingest, or a search or RAG
reindex, which index flagged documents into both.

A hidden document (`is_hidden: true`) is reachable by its slug only: it is kept
out of navigation, search and RAG. Every write path removes its index entries
instead of indexing it, and both reindexes do the same.

### Collection: `schemas`

```json
{
  "_id": "ObjectId(...)",
  "name": "payment-service-api",
  "type": "openapi",
  "service_owner": "payments",
  "tags": ["payments", "api"],
  "versions": [
    {
      "version": "1.0.0",
      "s3_key": "schemas/payment/1.0.0.json",
      "status": "deprecated",
      "access_level": "public"
    },
    {
      "version": "2.0.0",
      "s3_key": "schemas/payment/2.0.0.json",
      "status": "stable",
      "access_level": "internal"
    }
  ]
}
```

### Collection: `users`

```json
{
  "_id": "ObjectId(...)",
  "id": "uuid-v4",
  "email": "user@example.com",
  "name": "Jane Doe",
  "provider_sub": "google-oauth2|12345",
  "provider_type": "oidc",
  "is_admin": false,
  "created_at": "ISO8601",
  "last_login_at": "ISO8601"
}
```

### Collection: `access_levels`

```json
{
  "_id": "ObjectId(...)",
  "name": "internal",
  "label": "Internal",
  "description": "Internal company documentation",
  "sort_order": 10,
  "is_system": false,
  "created_at": "ISO8601"
}
```

Default levels seeded on first startup: `public` (system), `internal`,
`developer`, `architect`.

### Collection: `refresh_tokens`

```json
{
  "_id": "ObjectId(...)",
  "id": "uuid-v4",
  "user_id": "references users.id",
  "token_hash": "sha256-base64url",
  "expires_at": "ISO8601",
  "revoked_at": null,
  "created_at": "ISO8601"
}
```

### Collection: `assets`

```json
{
  "_id": "ObjectId(...)",
  "key": "project-a/configs/nginx.conf",
  "content_type": "application/octet-stream",
  "size_bytes": 2048,
  "s3_key": "assets/project-a/configs/nginx.conf",
  "uploaded_at": "ISO8601",
  "uploaded_by": "devops-bot",
  "referenced_by": [
    {
      "slug": "engineering/deployment-guide",
      "release": "2.0.0"
    }
  ]
}
```

### Collection: `source_releases`

Stores a source/release catalogue row, the staged expected-document manifest,
and `finalized_at`. Rows without `finalized_at` are incomplete and excluded from
reader-facing release lists.

### Collection: `source_release_aliases`

Stores one `latest_release` per source plus the durable `reindex_pending` slug
backlog for search/RAG reconciliation.

### Collection: `settings`

```json
{
  "_id": "ObjectId(...)",
  "key": "global",
  "custom_css": ":root { --lekton-font-family: monospace; }"
}
```

---

## 6. Non-Functional Requirements

* **Performance:** The Rust binary should consume <100MB RAM under normal load.
* **Availability:** Stateless backend allows for horizontal scaling (Kubernetes ReplicaSet).
* **Maintainability:** Codebase must be a standard Cargo workspace. No forked frameworks.
* **Style Customizability:** The application MUST allow users to inject custom CSS styles at runtime (e.g., via a settings UI or a specific CSS file) to override the default theme without requiring a project recompilation. Theming is a documented interface of CSS custom properties (`--lekton-*` plus the DaisyUI palette, see `docs/theming.md`): components read their colours, fonts and radii from these variables, so a theme assigns variables rather than overriding component selectors. Defaults reproduce the stock look, and `data-lekton-*` attributes are stable hooks for what variables do not cover.
* **Observability:** Integrated `tracing` (OpenTelemetry) for all requests. Errors logged to stdout/Sentry.

---

## 7. Development Phases

### Phase 1: The Core (MVP)

* Setup Axum + Leptos boilerplate with Tailwind CSS and DaisyUI.
* Implement OIDC Authentication.
* Create MongoDB Schema + S3 connection.
* Build the `POST /ingest` API.
* Basic Markdown rendering (Read-only).

### Phase 2: The Editor & Search

* Implement Tiptap editor in Leptos.
* Implement Link Validator logic (AST parsing).
* Setup Meilisearch container and ingestion hooks.
* Implement Tenant Token generation for secure search.

### Phase 3: The Registry & Polish

* Add Schema Registry (OpenAPI/AsyncAPI viewing).
* Add Version Selector.
* Migrate existing content from Nextra (write a one-off migration script).
* Decommission Nextra.

### Phase 4: Future Tech (AI) — ✅ Delivered & Extended

* ✅ Vector database (Qdrant) with token-aware chunking and access-scoped retrieval.
* ✅ "Ask the Docs" streamed chat, with optional hybrid search, HyDE, query rewriting, and cross-encoder reranking. Hybrid retrieval includes independently discovered lexical documents with bounded, visibility-filtered passage selection; HyDE affects embedding inputs only. Reranking uses separate validated candidate/context budgets (50/5 by default, up to 100 candidates). Google Ranking API reranking can opt in with existing service account/ADC authentication; provider failures preserve retrieval order (see [setup and IAM](google-reranking.md)). The final context collapses duplicate passages and caps chunks per document. Answers cite context documents as `[n]` (instruction appended in code, independent of the configured template); the cited numbers are stored on the message, the UI links each `[n]` to its source and lists only cited sources, folding the rest away as related reading when nothing is cited. Messages saved before citations keep listing every source.
* ✅ MCP server exposing docs/schemas/prompts as tools; versioned Prompt Library; documentation feedback loop.

See `IMPLEMENTATION_ROADMAP.md` Phase 7 for the full breakdown and candidate next steps.

### Reader delivery and progressive enhancement

- Documentation and schema metadata/content are resolved on the server using the
  requesting reader's existing access checks. The initial authorized HTML includes
  the reading content; hydration reuses the serialized result instead of repeating
  those reads. Responses containing reader HTML use `Cache-Control: private, no-store`.
- Navigation and the schema list are shared within one layout/request, never in
  a process-global cache that could cross user or release boundaries.
- Client navigation retains the centralized auth retry contract. If an SSR read
  encounters an expired session, client bootstrap refreshes it and retries only
  unauthorized reads; successfully hydrated reads are not fetched again.
- Authenticated client reads retry at most once after a successful refresh. A
  rejected refresh redirects to sign in and returns the original error without
  repeating the protected request. SSR session errors offer a sign-in action
  while client bootstrap can restore the session.
- Sign-in returns to the page that asked for it: links and redirects carry
  `?next=<path>` to `/login`, which passes it to `/auth/login` for OAuth/OIDC
  (kept in the signed flow-state cookie until the callback). Only same-origin
  paths are accepted (no scheme, host, `//`, backslash or control character, and
  never a sign-in or API path); anything else returns to `/`.
- Pages that cannot show what was asked for use one state presentation: not
  found (404; restricted documents read as not found so their existence does not
  leak, with sign-in as the first action for anonymous readers), sign-in
  required, not permitted (403), failed to load, and managed outside the portal.
  Messages are plain text, never framework errors. Administration navigation is
  shown only to administrators.
- HTML and JSON responses are compressed with gzip for the clients that accept
  it. Static files are served from compressed copies. Everything else, such as
  event streams and PDFs, is sent as it is.
- A schema opens on its newest stable version (else the newest non-deprecated
  one). JSON Schemas are outlined on the server (properties, types, required,
  constraints, local `$ref` links) above their collapsed source.
- Interactive schema viewers and the editor's heavy bundle load on demand and
  share in-flight library requests. The untouched schema source is available in
  SSR and remains accessible when parsing or loading a viewer fails.
- The browser bundle stays light for readers: it carries no HTML sanitizer
  (chat Markdown uses an escaping renderer: raw HTML is shown as text and only
  web, mail and in-page link targets survive; the server keeps the sanitizer for
  documents and lessons), and component views are type-erased in release builds
  (`always-erase-components`). New browser-side code should not pull in heavy
  parsers; CI fails above its WASM size threshold.
