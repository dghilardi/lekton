# Review the audit log

Open **Audit Log** in the account menu as a Super Admin or global Auditor.
The timeline shows role changes, user access assignments, access level
operations, feedback, source metadata and credential changes in UTC. Search
by the email or exact ID of the actor or target user, or by exact request ID.
Users are shown by their current name and email; the ID is shown when the
account no longer exists. Select **Sources** to see
metadata saves and deletions, and tokens allowed or no longer allowed to
publish a source, without exposing repository URLs or contacts.
Select **Credentials** to see PAT and service token changes and refusals; the
target user finds the PATs of one owner. Events never show token values,
names or scopes.
Select **Access levels** to search the catalog by exact level name.

## Trace a publication

Select **CI publications** to see document imports, non-dry-run document
syncs, release finalizations and promotions, schema ingests and prompt
ingests. Release entries show the source ID and release. Schema entries show
the name and version, and prompt entries show the slug. Schema and prompt
outcomes distinguish saved content from unchanged content.

Select a request ID to clear the other filters and see all related events.
For example, creating a level as an Access Administrator also grants the
creator control of that level. Check the outcome of each change separately.

## Confirm the result

Expand **Requested** to compare the previous and proposed values. Catalog
events flag changes to labels and descriptions without storing the text.
Only **Applied** confirms success. If an outcome is missing or unknown,
check the current assignments or catalog before assuming a change took effect.
