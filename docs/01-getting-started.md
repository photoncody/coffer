# Getting started

Coffer serves your DRM-free game library (from GOG and similar stores) to a web UI and to a Windows client. It runs as one Docker container and reads your existing archives where they are: nothing is moved, renamed or extracted on the server.

## What you need

- Docker with Docker Compose.
- A folder of game archives: `.zip`, `.rar` or `.7z`, one game per archive. Sub-folders are fine. An existing GameVault library works as it is; see [Your library](06-library.md).
- A way to sign in. Either or both of:
  - an OpenID Connect provider such as Authentik (recommended); see [Single sign-on with Authentik](03-authentik.md);
  - the built-in local admin account, set with `COFFER_ADMIN_PASSWORD`. It is meant as a fallback for when the identity provider is down.
- Optional: free Twitch developer credentials for covers and descriptions from IGDB; see [Covers and metadata (IGDB)](05-igdb.md).

## Run it

Create a folder for Coffer:

```sh
mkdir coffer && cd coffer
```

Save this as `docker-compose.yml` and adjust the marked lines:

```yaml
services:
  coffer:
    image: ghcr.io/photoncody/coffer:latest
    container_name: coffer
    restart: unless-stopped
    ports:
      - "8080:8080"
    environment:
      # The user and group Coffer runs as (Unraid: 99 and 100).
      PUID: 1000
      PGID: 1000
      # The address people use to reach Coffer.
      COFFER_BASE_URL: https://coffer.example.com
      # Fallback admin login (at least 12 characters).
      COFFER_ADMIN_PASSWORD: change-me-to-a-long-password
      # Single sign-on (optional, see the Authentik guide).
      # COFFER_OIDC_ISSUER: https://auth.example.com/application/o/coffer/
      # COFFER_OIDC_CLIENT_ID: ...
      # COFFER_OIDC_CLIENT_SECRET: ...
      # COFFER_OIDC_ADMIN_GROUP: coffer-admins
      # COFFER_OIDC_USER_GROUP: coffer-users
      # Covers and descriptions (optional, see the IGDB guide).
      # COFFER_IGDB_CLIENT_ID: ...
      # COFFER_IGDB_CLIENT_SECRET: ...
    volumes:
      - /path/to/your/games:/games:ro   # your library, read-only
      - ./data:/data                    # database and cover cache
```

Start it:

```sh
docker compose up -d
docker compose logs -f coffer
```

Open `COFFER_BASE_URL` in a browser and sign in. The library is scanned at startup and every hour after that.

The same with `docker run`:

```sh
docker run -d --name coffer --restart unless-stopped -p 8080:8080 \
  -e PUID=1000 -e PGID=1000 \
  -e COFFER_BASE_URL=http://192.168.1.10:8080 \
  -e COFFER_ADMIN_PASSWORD=change-me-to-a-long-password \
  -v /path/to/your/games:/games:ro -v "$PWD/data:/data" \
  ghcr.io/photoncody/coffer:latest
```

## User, group and permissions

Like linuxserver.io images, the container starts as root, gives the data folder to the user and group set by `PUID` and `PGID`, and then runs Coffer as that user. Pick the owner of your game files so Coffer can read them:

- Unraid: `PUID=99`, `PGID=100` (nobody/users).
- Most Linux systems: your own user, usually `1000`/`1000` (see `id` on the host).

`UMASK` (default `022`) sets the permissions of files Coffer creates. If you prefer Docker's own `user:` setting, that works too; then the data folder must already belong to that user.

## Image tags

| Tag | What it is |
|---|---|
| `latest` | The newest build of the main branch. |
| `0.2.0`, `0.2` | A released version, when you want to pin one. |
| `sha-<commit>` | One exact build. |

## Next steps

- Every setting: [Configuration](02-configuration.md).
- Put Coffer behind Nginx Proxy Manager or Traefik: [Reverse proxy](04-reverse-proxy.md).
- Connect a gaming PC: [Windows client](07-client.md).
- How saves follow you between PCs: [Save sync](08-saves.md).
- Add mods to a game: [Mods](09-mods.md).
- What is done and what is next: [Roadmap](10-roadmap.md).
