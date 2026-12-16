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
- Find the game's executable from the `goggame-*.info` file GOG installers leave behind, or let you pick it.
- Uninstall with the game's own uninstaller.

## 3. Save sync (done)

- Save locations come from the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest), which is generated from [PCGamingWiki](https://www.pcgamingwiki.com). It is downloaded by the client at run time (its data is licensed CC BY-NC-SA) and can be overridden per game on the server.
- Before a game starts from the client, the newest save is pulled; after it exits, the saves are uploaded as a new version. The server keeps several versions per user and game.
- When both this computer and the server changed since the last sync, the client asks which to keep. Nothing is overwritten silently.
- Only games launched from the Coffer client are synced, so Coffer stays out of the way of other launchers' own save sync.
- Saves in the Windows registry follow later.
- See [Save sync](08-saves.md) for how it works.

## 4. Mods

- Mods are archives on the server tied to a game, with a target folder inside the install.
- The client records every file a mod writes, so it can remove the mod cleanly and update it.

## Later

- Linux client. Everything Windows-specific (registry, installers, shortcuts) sits behind one layer in the client, so Linux is a second implementation of that layer.
- PostgreSQL as an alternative to the built-in SQLite database.
