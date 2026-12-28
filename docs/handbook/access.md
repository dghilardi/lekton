# Assign roles and access levels

Use access levels to control what a reader can open. Use administrative roles to delegate a task. A Feedback Manager for Payments may need a separate developer access grant to read the page under review.

## Choose the smallest grant

| Built-in role | Scope | Delegated operations |
| --- | --- | --- |
| Access Administrator | One existing non-system access level | Delegate that level to users and other levels |
| Content Manager | Global or source | Edit, publish and archive documents |
| Source Maintainer | Global or source | Read and manage source metadata, promote releases and manage feedback |
| Feedback Manager | Global or source | Read, claim, resolve and reopen feedback |
| Platform Operator | Global | Reindex search, RAG and schemas, inspect and perform maintenance |
| Auditor | Global | Read audit events |

The scope must match the action. Hand-authored pages, for example, require a global Content Manager or Super Admin because they have no source. The `public` level is implicit and signed-in accounts also have `loggeduser`.

## Assign a role

In **User Management**, open **Roles** for another account. Choose a role
and its scope. For a single source, enter the exact source ID. Optionally
pick the last day the role stays valid; it expires at the end of that day,
UTC. **Add role**, **Remove** and **Undo** edit a local draft, with new and
removed roles highlighted and the number of unsaved changes beside
**Save roles**, which applies the whole draft. Remove expired entries before
saving.
If another administrator saved first, reload and reconcile the changes.

A Super Admin can also read `GET /api/v1/admin/users/{id}/roles` and send the
current revision with the full desired grant list using `PUT` on the same URL.
This example delegates reindex operations to a user with no prior assignments.

```json
{"revision": 0, "grants": [{"role": "platform_operator", "scope": {"type": "global"}}]}
```

A successful write returns 204. On 409, reload and reconcile the changed
assignments. To revoke all grants, send an empty array with the current
revision. An optional `expires_at` is an RFC 3339 timestamp in the future.
A source-specific grant uses `{"type": "source", "id": "device-service"}`.
For Access Administrator use one grant per access level, for example
`{"role":"access_administrator","scope":{"type":"access_level","id":"developer"}}`.
Only existing non-system levels are valid. Replace any previous global
Access Administrator grants with explicit levels. Global grants for that
role are inactive and must be removed before saving.

The [role matrix](https://github.com/dghilardi/lekton/blob/main/docs/REQUIREMENTS.md#administrative-permissions) describes
the intended permissions. Global Auditors can read the audit log and global
Platform Operators can reindex. In MCP, Feedback Managers and Source
Maintainers can list and claim feedback on their sources. A report with
no unique current owner requires a global grant. A feedback grant never
grants document access. See [feedback deliveries](https://github.com/dghilardi/lekton/blob/main/docs/adr/0001-feedback-deliveries.md).
Other grants become effective as their endpoints migrate.
Self-assignment and granting Super Admin are forbidden. This endpoint cannot
change the account's administrator flag or content visibility.

With documentation feedback enabled, Feedback Managers and Source
Maintainers can open **Documentation Feedback** from the account menu.
They can resolve reports in scope, choose another authorized report as a
duplicate target and complete an authorized delivery with a note.
The Audit Log remains limited to global Auditors and Super Admins.

## Delegate content access

Open **User Management** in the account menu to assign levels, or
**Access Levels** to create a level or change inheritance. To share
`infra-docs` with `cloud-developer`, open **Inheritance** on
`cloud-developer` (**Edit** for a Super Admin) and select `infra-docs` under
**Inherits from**. **Delete** appears on the levels you
control and succeeds only while nothing uses them.

An Access Administrator can replace an ordinary user's assigned levels
with `PUT /api/v1/admin/users/{id}/access-levels`. Send the full
`assigned_access_levels` array, retaining unrelated assignments. Omit
write and draft flags. Every added or removed level and all its inherited
levels require separate grants. Reload on HTTP 409.

An Access Administrator can also add or remove a controlled level from
another level's `inherits_from` list. Keep the receiving level's label,
description and unrelated parents unchanged. Recipients that confer access
to the caller and system levels are protected.

Access Administrators can create empty levels. Use a name of 1–64 ASCII
letters, digits, hyphens or underscores. A name that documents, prompts,
schemas, users, other levels, service tokens or role grants still refer to
is refused: only a Super Admin can create it. The creator receives an
explicit grant lasting at most as long as their longest active access
delegation. A Super Admin can remove or share it through **Roles**. This
grant alone gives no access to documents.

A level can be deleted only while nothing refers to it. Access
Administrators can delete the unused levels they control, for example one
created by mistake. Deleting a level removes every grant on it.
