# Roadmap

Coffer is built in stages. Each stage is usable on its own.

## 1. Server and web UI (done)

- Library scanning with GameVault-compatible file names, metadata and covers from IGDB.
- Web UI: browse, search, download (resumable).
- Single sign-on with group-based admin and user roles; local admin fallback.
- Per-user library access, device pairing, Docker image.

## 2. Install and launch from the client (done)

- Download with resume and progress; check the size and free disk space.
- Extract `.zip`, `.rar` and `.7z`.
- Run GOG installers (Inno Setup) silently into a folder you choose; NSIS and MSI installers with their own silent options; fall back to the normal installer window for anything unknown.
- Run several installers from one archive in order: the game, then its add-ons, patches and mods.
- Find the game's executable from the `goggame-*.info` file GOG installers leave behind, or let you pick it.
- Uninstall with the game's own uninstaller.

## 3. Save sync (done)

- Save locations come from the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest), which is generated from [PCGamingWiki](https://www.pcgamingwiki.com). It is downloaded by the client at run time (its data is licensed CC BY-NC-SA) and can be overridden per game on the server.
- Before a game starts from the client, the newest save is pulled; after it exits, the saves are uploaded as a new version. The server keeps several versions per user and game.
- When both this computer and the server changed since the last sync, the client asks which to keep. Nothing is overwritten silently.
- Only games launched from the Coffer client are synced, so Coffer stays out of the way of other launchers' own save sync.
- Saves in the Windows registry follow later.
- See [Save sync](08-saves.md) for how it works.

## 4. Mods (done)

- Admins upload mod archives for a game in the web UI, with the folder they belong in.
- The client installs, updates and removes them, recording every file it writes and putting back game files a mod replaced.
- One mods folder per game, and details and downloads from Nexus Mods.
- See [Mods](09-mods.md) and [Nexus Mods](12-nexus-mods.md).

## 5. Steam (done)

- Add installed games to Steam as shortcuts that start them through Coffer, so saves still sync and Steam Input, the overlay and Big Picture work.
- Covers from IGDB in the Steam library; shortcuts are removed on uninstall and repaired when Coffer moves.
- See [Windows client](07-client.md#playing-through-steam).

## 6. Controller (done)

- Use the client with a game controller: move between buttons and links, open games, answer questions and switch sections without a mouse.
- See [Windows client](07-client.md#using-a-controller).

## Later

- Linux client. Everything Windows-specific (registry, installers, shortcuts) sits behind one layer in the client, so Linux is a second implementation of that layer.
- PostgreSQL as an alternative to the built-in SQLite database.
