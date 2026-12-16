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

Create a folder for Coffer, and inside it a `data` folder owned by user 1000 (the user the container runs as):

```sh
mkdir -p coffer/data && sudo chown 1000:1000 coffer/data && cd coffer
```

Save this as `docker-compose.yml` and adjust the marked lines:

```yaml
services:
  coffer:
    image: ghcr.io/photoncody/coffer:latest
    container_name: coffer
    restart: unless-stopped
    user: "1000:1000"
    ports:
      - "8080:8080"
    environment:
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
docker run -d --name coffer --restart unless-stopped --user 1000:1000 -p 8080:8080 \
  -e COFFER_BASE_URL=http://192.168.1.10:8080 \
  -e COFFER_ADMIN_PASSWORD=change-me-to-a-long-password \
  -v /path/to/your/games:/games:ro -v "$PWD/data:/data" \
  ghcr.io/photoncody/coffer:latest
```

## Next steps

- Every setting: [Configuration](02-configuration.md).
- Put Coffer behind Nginx Proxy Manager or Traefik: [Reverse proxy](04-reverse-proxy.md).
- Connect a gaming PC: [Windows client](07-client.md).
- How saves follow you between PCs: [Save sync](08-saves.md).
- Add mods to a game: [Mods](09-mods.md).
- What is done and what is next: [Roadmap](10-roadmap.md).
