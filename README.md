# Coffer

A self-hosted game library and sync platform for your DRM-free games.

Point Coffer at the folder where you keep your GOG (and similar) game archives. It serves them through a web UI where you can browse and download them, and through a Windows client that connects to your account. No subscription, no telemetry, no cloud.

> **Status: early.** The server, web UI, single sign-on and Docker image work, and the Windows client installs, starts and uninstalls games, syncs their saves, manages mods, adds games to Steam and works with a game controller. See the [roadmap](docs/10-roadmap.md).

## Features

- **Your library as it is.** Reads `.zip`, `.rar` and `.7z` archives in place, read-only. Understands GameVault's file name tags (`(W_S)`, `(v1.2)`, `(2017)`, …), so a GameVault library works without renaming.
- **Web UI.** Browse, search and download from any browser. Downloads resume after interruptions.
- **Steam.** Add installed games to Steam with one click, for Steam Input, the overlay and Big Picture. They still start through Coffer, so saves keep syncing.
- **Mods.** Admins upload mods for a game, or look them up on Nexus Mods; the client installs, updates and removes them cleanly, putting back any game files they replaced.
- **Covers and descriptions** from IGDB, with a manual fix when the automatic match is wrong.
- **Save sync, free.** Saves follow you between PCs when you play from the client, with every version kept on your server and a choice when two PCs disagree. Save locations for 20,000+ games come from the Ludusavi manifest (PCGamingWiki).
- **Single sign-on** with any OpenID Connect provider (Authentik, Keycloak, Authelia, Pocket ID, …). Admin and user groups come from your identity provider. A local admin account is the fallback for when SSO is down.
- **Separate users from day one.** Each user has their own devices, and (soon) their own saves. Admins can limit which games a user sees.
- **Reverse-proxy friendly.** Works behind Nginx Proxy Manager, Traefik and others, on its own subdomain or a sub-path, or with no proxy at all.
- **One small container.** A single ~35 MB image with an embedded database. Configured entirely with environment variables.
- **Windows client** (Tauri) that pairs with your account through the browser, then installs games for you: resumable downloads, `.zip`/`.7z`/`.rar` unpacking, silent GOG (Inno Setup), NSIS and MSI installs, one-click Play and Uninstall, navigation with a game controller, and signed updates that install themselves if you want. Built so a Linux client can follow.

## Quick start

```sh
mkdir coffer && cd coffer
curl -o docker-compose.yml https://raw.githubusercontent.com/photoncody/coffer/main/docker-compose.example.yml
# edit docker-compose.yml: your games folder, PUID/PGID, COFFER_BASE_URL, passwords
docker compose up -d
```

Then open the address you set as `COFFER_BASE_URL`. Full instructions: [Getting started](docs/01-getting-started.md).

## Documentation

The same pages are available inside Coffer under **Docs**.

1. [Getting started](docs/01-getting-started.md)
2. [Configuration](docs/02-configuration.md)
3. [Single sign-on with Authentik](docs/03-authentik.md)
4. [Reverse proxy (Nginx Proxy Manager, Traefik)](docs/04-reverse-proxy.md)
5. [Covers and metadata (IGDB)](docs/05-igdb.md): how to get the free Twitch credentials
6. [Your library](docs/06-library.md): folder layout and file names
7. [Windows client](docs/07-client.md)
8. [Save sync](docs/08-saves.md)
9. [Mods](docs/09-mods.md)
10. [Roadmap](docs/10-roadmap.md)
11. [Development](docs/11-development.md)
12. [Nexus Mods](docs/12-nexus-mods.md): look up and download mods

## Credits

- Game metadata and covers: [IGDB](https://www.igdb.com).
- Save locations: the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest), built from [PCGamingWiki](https://www.pcgamingwiki.com).
- File name conventions: [GameVault](https://gamevau.lt), for compatibility with existing libraries.

## License

[AGPL-3.0](LICENSE). If you run a modified Coffer for others, you must share your changes.
