# Configuration

Coffer is configured with environment variables. Any `COFFER_*` variable can instead be given as `<NAME>_FILE` holding the path of a file with the value, which works with Docker secrets (for example `COFFER_OIDC_CLIENT_SECRET_FILE=/run/secrets/oidc`).

Coffer refuses to start, with a message saying why, when the configuration is incomplete or invalid.

## Container

| Variable | Default | Description |
|---|---|---|
| `PUID` | `1000` | User the container runs Coffer as. It must be able to read the library; the data folder is given to it at startup. Unraid: `99`. |
| `PGID` | `1000` | Group the container runs Coffer as. Unraid: `100`. |
| `UMASK` | `022` | Permissions mask for files Coffer creates. |
| `TZ` | `UTC` | Time zone for log timestamps, e.g. `America/New_York`. |

`PUID`, `PGID` and `UMASK` work like in linuxserver.io images and are ignored when the container is started with Docker's `user:` setting. `TZ` applies regardless.

## General

| Variable | Default | Description |
|---|---|---|
| `COFFER_BASE_URL` | `http://localhost:8080` | The address users open, e.g. `https://coffer.example.com`. Required with single sign-on. May include a sub-path (`https://example.com/coffer`). Cookies are marked `Secure` when it starts with `https://`. |
| `COFFER_BIND` | `0.0.0.0:8080` | Address and port to listen on inside the container. |
| `COFFER_LIBRARY_PATH` | `/games` | Folder with the game archives. Coffer only reads it. |
| `COFFER_DATA_PATH` | `/data` | Folder for the database and the cover cache. Must be writable. |
| `COFFER_SCAN_INTERVAL_MINUTES` | `60` | How often the library is rescanned. `0` scans only at startup and on request. |
| `COFFER_SESSION_DAYS` | `30` | How long a browser stays signed in. |
| `COFFER_TRUSTED_PROXIES` | (none) | Comma-separated IPs or CIDR ranges of your reverse proxies. Only requests from these may set `X-Forwarded-For`; see [Reverse proxy](04-reverse-proxy.md). |
| `COFFER_LOG` | `info` | Log detail: `error`, `warn`, `info`, `debug`, or a filter such as `info,coffer_server=debug`. |

## Single sign-on (OpenID Connect)

Single sign-on is on when `COFFER_OIDC_ISSUER` is set. The redirect URI to register with your provider is `<COFFER_BASE_URL>/auth/oidc/callback`, and Coffer logs it at startup.

| Variable | Default | Description |
|---|---|---|
| `COFFER_OIDC_ISSUER` | | The issuer URL. For Authentik: `https://auth.example.com/application/o/<slug>/`. |
| `COFFER_OIDC_CLIENT_ID` | | Client ID from the provider. |
| `COFFER_OIDC_CLIENT_SECRET` | | Client secret (leave unset for a public client). |
| `COFFER_OIDC_SCOPES` | `openid profile email` | Scopes to request. Add `groups` if your provider puts groups in their own scope. |
| `COFFER_OIDC_GROUPS_CLAIM` | `groups` | Claim that lists the user's groups. Dots reach into nested claims, e.g. `realm_access.roles` for Keycloak. |
| `COFFER_OIDC_ADMIN_GROUP` | | Members of this group are Coffer administrators. |
| `COFFER_OIDC_USER_GROUP` | | Members of this group may sign in. **When unset, anyone your provider accepts can sign in**, so set it unless the provider already restricts access to the application. Admins may always sign in. |
| `COFFER_OIDC_USERNAME_CLAIM` | `preferred_username` | Claim used as the Coffer username. |
| `COFFER_OIDC_BUTTON_LABEL` | `Sign in with SSO` | Text of the sign-in button. |

Group membership is read at every sign-in, so adding someone to (or removing them from) the admin group takes effect the next time they sign in. To lock someone out at once, disable them on the **Users** page.

## Local admin account

| Variable | Default | Description |
|---|---|---|
| `COFFER_ADMIN_PASSWORD` | | Turns on the local admin login. At least 12 characters. Changing it changes the password at the next start; removing it disables the account. |
| `COFFER_ADMIN_USERNAME` | `admin` | Username of the local admin. |

Failed local logins are limited to 10 per address every 15 minutes.

## Metadata (IGDB)

| Variable | Default | Description |
|---|---|---|
| `COFFER_IGDB_CLIENT_ID` | | Twitch application client ID. |
| `COFFER_IGDB_CLIENT_SECRET` | | Twitch application client secret. |

See [Covers and metadata (IGDB)](05-igdb.md) for how to get them.

## Nexus Mods

| Variable | Default | Description |
|---|---|---|
| `COFFER_NEXUS_API_KEY` | | Your personal Nexus Mods API key, to look up and download mods. |

See [Nexus Mods](12-nexus-mods.md).

## Save sync

| Variable | Default | Description |
|---|---|---|
| `COFFER_SAVE_VERSIONS` | `10` | Save versions kept per user and game; older ones are deleted. |
| `COFFER_SAVE_MAX_MB` | `1024` | Largest save upload accepted, in MB. |
| `COFFER_LUDUSAVI_MANIFEST_URL` | the manifest on GitHub | Where the save-location manifest is downloaded from. `off` turns the download off; then only save folders added by hand are synced. |

Saves are stored in `<COFFER_DATA_PATH>/saves`. See [Save sync](08-saves.md).

## Mods

| Variable | Default | Description |
|---|---|---|
| `COFFER_MOD_MAX_MB` | `8192` | Largest mod archive an admin can upload, in MB. |

Mod archives are stored in `<COFFER_DATA_PATH>/mods`. See [Mods](09-mods.md).

## Custom certificate authorities

Coffer trusts the public certificate authorities in its container image. If your identity provider uses a certificate from a private CA, give Coffer a bundle that holds the public CAs **and** yours (`SSL_CERT_FILE` replaces the built-in list, and IGDB still needs the public ones):

```sh
docker run --rm --entrypoint cat ghcr.io/photoncody/coffer:latest /etc/ssl/certs/ca-certificates.crt > ca-bundle.pem
cat my-ca.pem >> ca-bundle.pem
```

```yaml
    environment:
      SSL_CERT_FILE: /certs/ca-bundle.pem
    volumes:
      - ./ca-bundle.pem:/certs/ca-bundle.pem:ro
```
