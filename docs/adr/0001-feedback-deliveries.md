# ADR-0001: Resolve documentation feedback through deliveries

- Status: Accepted
- Date: 2026-12-17
- Related: #125, supersedes the approach of #128

## Context

Agents report documentation gaps through MCP (`report_missing_documentation`,
`propose_documentation_improvement`). Someone, often another agent, takes an
item in charge, changes one or more documentation repositories through pull
requests, and a human reviewer approves them. `lekton-sync` then uploads the
updated documents from the mainline.

Today a claim records one `delivery_source_id`, an optional `delivery_ref` and
a `claim_nonce`. `POST /api/v1/feedback/resolve` closes claimed items when the
caller names the matching `source_id`. That `source_id` is declared by the
caller, so any writable service token can close any claimed item. Nothing
parses the trailer returned by the claim, and `lekton-sync` never calls the
endpoint.

Service tokens are scoped by document path, not by source. One token, such as
the one for `docs/microservices/*`, is shared by many sources, and document
ownership is pinned per source at ingest time. This keeps one token for the
whole publishing pipeline and avoids issuing a token per new service. #128
bound each token to a single feedback source. That breaks this contract: a
shared token could close feedback for one source only, and the scope overlap
check forbids issuing one token per source on a shared path.

A single item can also need changes in several repositories, for example the
general cloud guide and the authentication service's docs.

## Decision

Feedback is resolved through **deliveries**. A delivery is one planned change
in one repository, normally one pull request. Its identifier is the evidence
that a reviewed change was synced to Lekton.

### Lifecycle

Feedback: `open` → `in_progress` → `in_review` → `resolved`.

1. **Claim.** An MCP call moves the item from `open` to `in_progress`. Nobody
   else can claim it while it is in progress or in review. The caller needs
   `feedback.claim`, the permission introduced by #127: globally, or on the
   source of the item's target document when it has one.
2. **Create a delivery.** For each repository changed, the claimant asks for a
   delivery with the target `source_id`, and needs `feedback.claim` globally or
   on that source. Lekton returns a random identifier
   (`lkd_` + 32 hex characters) and the commit trailer
   `Lekton-Delivery: lkd_…`.
3. **Commit** with the trailer on its own line in the commit message.
4. **Open the pull request.**
5. **Attach the pull request URL** to the delivery. This is optional and used
   for display and audit only.
6. Repeat steps 2–5 for each repository.
7. **Submit for review.** The claimant moves the item to `in_review`. At least
   one pending or completed delivery is required.

A delivery is `pending`, `completed` or `cancelled`. The claimant or an
administrator cancels a delivery whose pull request was declined or abandoned.

The item becomes `resolved` when it is `in_review` and every delivery that is
not cancelled is `completed`. A delivery may complete while the item is still
`in_progress`: the completion is recorded, and the item is resolved only after
it is submitted for review. A partly delivered item shows which deliveries,
with their pull request links, are still pending.

### Completion by `lekton-sync`

- On a successful sync, `lekton-sync` asks its history provider for the change
  descriptions made since the last sync reference and collects every
  `Lekton-Delivery:` line. Lines are matched anywhere in a description, so a
  squash commit that keeps the branch messages in its body still works.
- It reports the identifiers with the source and the current sync reference.
  Lekton marks the matching pending deliveries `completed` and records the
  token name, source and reference. Unknown, cancelled or already completed
  identifiers are reported back as skipped, so retries are safe.
- The caller must be a writable service token, legacy or scoped, as for
  document upload. With the source registry on, the token must be allowed to
  publish the source, and a delivery for another source is skipped. With it
  off, the delivery's `source_id` is recorded but not enforced.
- Any branch the pipeline syncs counts. Which branch triggers `lekton-sync` is
  the pipeline's decision, as it already is for document uploads.

### History providers

`lekton-sync` must keep syncing documents from a folder that is not a git
repository, uses another version control system, or runs where `git` is not
installed. Everything it needs from history sits behind one interface with two
operations: the current reference, and the change descriptions since a given
reference, up to a limit.

- Lekton stores the last sync reference per source as an opaque value,
  `{"type": "git-commit", "value": "<sha>"}` for git. The server never
  interprets it.
- **`git`** is the default provider. The current reference is `HEAD`; the
  descriptions are the commit messages of `last..HEAD`. When there is no
  stored reference, its type is not `git-commit`, or the commit is not in the
  local history, it reads at most the last `max_scan` commits.
- **`none`** reads no history. Documents sync as usual, no delivery is
  completed and no reference is stored. Deliveries can still be completed by
  hand.
- The provider is set in the project's `.lekton.yml`:

  ```yaml
  history:
    provider: git   # git (default) or none
    max_scan: 100   # default
  ```

  When `provider` is omitted and the folder is not a git repository, or `git`
  is not available, `lekton-sync` warns and falls back to `none`. When `git`
  is set explicitly and cannot be used, the sync fails, so a misconfigured
  pipeline does not silently stop completing deliveries.
- Another version control system or history mechanism is a new provider with
  its own reference type.

### Manual completion

An administrator, or later a user with `feedback.resolve` on the item's source
under the role model introduced by #127, can complete a pending delivery by hand
with a note. This covers squash merges that dropped the trailer, uploads by an
older `lekton-sync`, and changes delivered by other means. The note and the
actor are recorded.

### Replaced behaviour

- `delivery_source_id`, `delivery_ref` and `claim_nonce` on the item are
  replaced by its deliveries. A migration turns each existing in-progress claim
  into one pending delivery with the same source and reference.
- `POST /api/v1/feedback/resolve` with a `source_id` is removed. Completion
  takes delivery identifiers. This closes the hole where any writable token
  could close any claimed item.
- The `Resolves-Lekton-Feedback` trailer is dropped. Nothing parses it today.
- Stale-claim handling covers `in_progress` and `in_review` items with pending
  deliveries older than the cutoff.

## Consequences

- One token per publishing pipeline keeps working. No token change is needed.
- A delivery identifier is a bearer value. It sits in commit messages, so it is
  not secret within the organisation. Anyone holding a writable token who
  knows the identifier can complete the delivery. This is accepted in a
  controlled environment, the same trust already given to shared tokens.
- Reviewers approve the trailer together with the change. Approval of the pull
  request remains the only validation of the resolution.
- CI checkouts must contain the scanned commits. With a shallow clone the
  stored commit is not found, so the `git` provider reads only the last
  `max_scan` commits the clone holds, and warns. Pipelines need a fetch depth
  that covers the commits between two syncs.
- The published `lekton-sync-ci` image installs `git`, and trusts the mounted
  workspace (`safe.directory`), because the workspace is usually owned by
  another user. The distroless `lekton-sync` image stays without `git`: there
  the default provider falls back to `none`, and its documentation points to
  `lekton-sync-ci` for delivery completion. A provider that reads git history
  in-process, without the `git` binary, can be added later behind the same
  interface.

## Alternatives considered

- **Bind each token to a source (#128).** Rejected: incompatible with tokens
  shared across sources.
- **Allow resolution when the token's path scopes cover the target document.**
  Rejected: missing-information items often have no target document yet, and a
  fix may land in a repository other than the one holding the document.
- **Check pull request state through the forge API.** Rejected for now: it
  needs a GitHub and Bitbucket integration with credentials. The pull request
  URL is still recorded for display.

## Implementation steps

1. Delivery model, migration and MCP tools: claim, create delivery, attach
   pull request, cancel delivery, submit for review.
2. Completion endpoint taking delivery identifiers, and the last sync
   reference per source. Remove the `source_id` resolution endpoint.
3. `lekton-sync`: history provider interface with `git` and `none`,
   `history` settings in `.lekton.yml`, delivery report, last sync reference.
   `git` in the `lekton-sync-ci` image, checked by the release image smoke
   test.
4. UI: delivery status, pending pull requests, manual completion.
