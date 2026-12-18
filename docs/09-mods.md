# Mods

Coffer keeps mods for a game on the server, next to the game. On each computer you choose which mods to install, and the Coffer client puts their files in the game's folder. It can update or remove them later without leaving anything behind.

## Adding a mod (admins)

In the web UI, open the game and choose **Add a mod** in the **Mods** section:

| Field | What to enter |
|---|---|
| Name, version, description | Shown to players. |
| Unpack into | The folder inside the game's folder the mod belongs in, e.g. `Data` for many Bethesda games or `BepInEx/plugins` for BepInEx mods. Leave it empty for the game folder itself. |
| Drop the archive's top folder | Many downloaded mods wrap everything in one folder named after the mod. Tick this to unpack what is *inside* that folder. It only applies when the archive has exactly one top-level folder. |
| Starts the game with | Optional. For script extenders and mod loaders (e.g. `skse64_loader.exe`): a program inside the game's folder, with its arguments, that starts the game while the mod is installed. When the mod is removed, the game starts as before. A player's own choice under **Launch options** still comes first. |
| Archive | The mod as a `.zip`, `.7z` or `.rar`. |

To publish a new version, choose **Edit** and pick the new archive. Clients that have the mod are offered an **Update**. **Delete** removes the mod from the server; computers that installed it keep it until it is removed there.

Archives are stored in `<COFFER_DATA_PATH>/mods`. Uploads are limited to `COFFER_MOD_MAX_MB` (8192 MB by default). Behind Nginx Proxy Manager, make sure large uploads are allowed (`client_max_body_size 0;`, see [Reverse proxy](04-reverse-proxy.md)).

Mods follow the game's visibility: a player who can't see a game can't see its mods. Managing mods is done in the web UI; the client only installs them.

## Installing mods (players)

In the Coffer client, open an installed game. The **Mods** section lists the mods for it:

- **Install** downloads the mod and copies its files into the game's folder.
- **Update** appears when an admin uploaded a newer archive. The old files are removed and the new ones copied.
- **Remove** deletes the mod's files.

Close the game before changing its mods.

In the browser, mods can be downloaded by hand instead.

## How removing stays clean

- The client records every file a mod writes.
- When a mod replaces one of the game's own files, the original is first copied to `.coffer-mods/<mod>` inside the game folder, and put back when the mod is removed.
- Folders a mod created are deleted again when they are empty.
- If a mod would overwrite a file that another installed mod owns, the install is refused with the name of that mod. Remove the other mod first. Coffer doesn't guess which mod should win, so removing one never breaks another.

Uninstalling the game removes its mods with it.

## Limits

- There is no load order or mod manager integration: mods that must be merged, patched or enabled in a launcher (for example plugin lists of Bethesda games) still need that step.
- Mods aren't installed automatically on new computers; install them on each PC.
