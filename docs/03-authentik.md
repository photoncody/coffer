# Single sign-on with Authentik

This guide connects Coffer to [Authentik](https://goauthentik.io). Any OpenID Connect provider works the same way: Coffer needs an issuer URL, a client ID and secret, and a claim that lists the user's groups.

In the examples Authentik runs at `https://auth.example.com` and Coffer at `https://coffer.example.com`.

## 1. Create the groups

In the Authentik admin interface, open **Directory → Groups** and create two groups:

- `coffer-users`: people who may use Coffer.
- `coffer-admins`: people who manage Coffer (users, library scans, metadata).

Add yourself to `coffer-admins`. Admins don't also need to be in `coffer-users`.

## 2. Create the provider

Open **Applications → Providers → Create** and choose **OAuth2/OpenID Provider**.

| Field | Value |
|---|---|
| Name | `Coffer` |
| Authorization flow | `default-provider-authorization-implicit-consent` (or the explicit-consent flow if you prefer a consent screen) |
| Client type | **Confidential** |
| Redirect URIs | `https://coffer.example.com/auth/oidc/callback` (matching mode **Strict**) |
| Signing key | Any certificate, e.g. `authentik Self-signed Certificate`. **Don't leave this empty.** |

Under **Advanced protocol settings**, keep the scopes `openid`, `email` and `profile`. Authentik's default `profile` scope already includes a `groups` claim with the names of the user's groups, which is what Coffer reads.

Save, then open the provider again and copy the **Client ID** and **Client Secret**.

## 3. Create the application

Open **Applications → Applications → Create**:

| Field | Value |
|---|---|
| Name | `Coffer` |
| Slug | `coffer` |
| Provider | `Coffer` |
| Launch URL | `https://coffer.example.com` |

Optionally restrict the application to the two groups under **Policy / Group / User Bindings**. Coffer also checks the groups itself, so this is a second line of defence rather than a requirement.

The issuer URL is shown on the provider page as **OpenID Configuration Issuer**. With the slug `coffer` it is `https://auth.example.com/application/o/coffer/`.

## 4. Configure Coffer

```yaml
    environment:
      COFFER_BASE_URL: https://coffer.example.com
      COFFER_OIDC_ISSUER: https://auth.example.com/application/o/coffer/
      COFFER_OIDC_CLIENT_ID: <client id>
      COFFER_OIDC_CLIENT_SECRET: <client secret>
      COFFER_OIDC_ADMIN_GROUP: coffer-admins
      COFFER_OIDC_USER_GROUP: coffer-users
      COFFER_OIDC_BUTTON_LABEL: Sign in with Authentik
      # Keep the local admin as a way in when Authentik is down.
      COFFER_ADMIN_PASSWORD: <a long password>
```

Restart Coffer. The login page now shows **Sign in with Authentik**, and the local admin login moves under *Use the local admin account*.

## Troubleshooting

- **"Your account is not in a group that may use Coffer."** The user is in neither group, or the `groups` claim is missing. Check **Directory → Users → (user) → Groups**. Coffer logs the groups it received at the `warn` level when it refuses a sign-in.
- **"Single sign-on failed. Check the server log."** Run `docker compose logs coffer`. Common causes: the issuer URL lacks the trailing slash, the redirect URI doesn't match exactly, or the provider has no signing key.
- **Redirect URI error on the Authentik page.** The address Coffer sends is `<COFFER_BASE_URL>/auth/oidc/callback`; it is printed in the log at startup. It must match the provider's redirect URI exactly, including `https`.
- **Authentik uses a certificate from your own CA.** See *Custom certificate authorities* in [Configuration](02-configuration.md).
