# Configure sign-in

Use OpenID Connect (OIDC) when the provider publishes a discovery document. For a generic OAuth2 provider, configure the three endpoints and the fields that identify the user.

## Register the application

Register the portal as a confidential client. Allow the exact public callback URL, including HTTPS, host and path. Inject `LKN__AUTH__CLIENT_SECRET` and a strong, private `LKN__AUTH__JWT_SECRET` through your deployment’s secret store. Keep the JWT secret consistent across replicas.

## Connect an OIDC issuer

Replace the example host, issuer and client ID. Check the provider URLs before deploying. Lekton currently redirects the browser to `authorization_endpoint` and also appends `/.well-known/openid-configuration` to that same value for discovery. The provider or your proxy must support both paths. A provider with separate issuer and authorization URLs needs routing that accounts for this behavior. Supplying a token endpoint alone does not bypass discovery. The server must also reach the signing keys.

```dotenv
LKN__AUTH__DEMO_MODE=false
LKN__AUTH__PROVIDER_TYPE=oidc
LKN__AUTH__CLIENT_ID=lekton
LKN__AUTH__REDIRECT_URI=https://docs.example.com/auth/callback
LKN__AUTH__AUTHORIZATION_ENDPOINT=https://identity.example.com/lekton
LKN__AUTH__SCOPES="openid profile email"
```

## Connect a generic OAuth2 provider

Keep the client, callback and secrets. Change `LKN__AUTH__PROVIDER_TYPE` to `oauth2` and use the provider’s exact endpoints and scopes.

```dotenv
LKN__AUTH__AUTHORIZATION_ENDPOINT=https://identity.example.com/oauth/authorize
LKN__AUTH__TOKEN_ENDPOINT=https://identity.example.com/oauth/token
LKN__AUTH__USERINFO_ENDPOINT=https://identity.example.com/userinfo
LKN__AUTH__SCOPES="profile email"
```

If the user profile is nested, map the stable subject, email and display name using `LKN__AUTH__USERINFO_SUB_FIELD`, `LKN__AUTH__USERINFO_EMAIL_FIELD` and `LKN__AUTH__USERINFO_NAME_FIELD`. For example, use `data.userId` for a nested immutable ID.

## Check the first sign-in

Restart the portal. Sign in through `/auth/login` and inspect `/auth/me` in the same browser session. Sign out and back in. Verify the same user ID is returned. A new account starts without explicit levels or Super Admin privileges. Arrange administrative access separately before onboarding other teams.

If the callback fails, compare its URL with the provider registration and check proxy forwarding and secure cookies. Keep demo mode off. See [roles and access](access.md) for what to grant next.
