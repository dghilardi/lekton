# Connect an MCP client

Give an agent access to the same guides and contracts you can read. A direct document read uses the portal’s MCP server and needs no hosted chat model.

## Create a limited token

With `features.mcp` enabled, open your profile and create a personal access token (PAT). Select only the access levels the client needs. For the [payment guide](publish-from-git.md), include `developer` if your account has it. Leave write access off for a reading client. Store the token in the client’s secret store.

A limited user token cannot exceed either its limits or its owner’s current rights. It never acts as an administrator. A CI service token is a different credential. See [personal access tokens](api.md#personal-access-tokens-authenticated-user) for the limits payload.

## Configure the connection

| Client setting | Value |
| --- | --- |
| Transport | Streamable HTTP |
| URL | `https://docs.example.com/mcp` or `http://localhost:3000/mcp` for a local demo |
| Header | `Authorization: Bearer <personal-access-token>` |

Replace the example host with yours. For a remote deployment, list the host accepted by the proxy in `config/lekton.toml`, then restart Lekton.

```toml
[mcp]
allowed_hosts = ["docs.example.com"]
```

Ask the client to initialize a session and list tools and resources. Keep the session ID returned by a stateful server. Check [protocol versions](../operations.md#mcp-protocol-versions) if initialization fails.

## Read the guide

Ask the client to read `lekton://docs/payment-retries` or call `read_document` with the following arguments.

```json
{"slug":"payment-retries"}
```

Look for the policy you published. Try the same resource with a token limited to public pages. It should be unavailable. If both clients fail, check the slug, the owner’s current access and the PAT limits before expanding permissions.

## Maintain the integration

Revoke the token when retiring the client. Before disabling unlimited tokens with `LKN__MCP__ALLOW_UNLIMITED_PATS=false`, review existing automation. The next startup converts unlimited tokens to limited ones. A bounded machine token cannot read drafts. See [MCP tools and resources](mcp-tools.md) for the available calls.
