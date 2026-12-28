# Manage sources and service tokens

A pipeline needs a service token for ingestion. Keep it separate from the personal token an agent uses for MCP.

## Scope a pipeline

Create a writable token under **Service Tokens** in the admin panel. Use a path such as `payments/*` for children of that namespace. Include the exact landing slug `payments` if the repository publishes it too. New catch-all `*` grants are refused. Copy the secret once into the CI secret store as `LEKTON_TOKEN`.

Preview the complete checkout before publishing. If a different repository can write the same shared prompt, asset or schema name, separate their paths. See [token rotation](../operations.md#service-token-rotation) for the order to use with and without the registry.

## Assign a source maintainer

Enable the registry with `LKN__FEATURES__SOURCES=true`. Assign **Source
Maintainer** on an exact source ID, then open **Documentation Sources**
from the account menu. A global grant covers all sources. The web panel
and MCP `list_sources` include discovered sources and saved entries with
zero documents.

Source Maintainers can edit the display name, description and external
contacts. A contact is informational and grants no permissions. Super Admins
control linked users, repository URL, mainline branch, automated review and
metadata deletion. Removing metadata does not remove documents or grants.

Each source also lists its **Publishing tokens**. The first service token that
publishes a source and can write all its pages is added automatically; other
tokens are then refused. Source Maintainers can add or remove tokens, for
example when two pipelines share a source or a token is being replaced. The shared
`LKN__AUTH__SERVICE_TOKEN` is never added and can only publish sources without
a token.

## Check the handover

Publish with the replacement token. Check **CI publications** in the [audit log](audit.md) for the source ID and outcome. Deactivate the previous credential according to the rotation procedure.
