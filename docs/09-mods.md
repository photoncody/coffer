# Mods

Coffer keeps mods for a game on the server, next to the game. On each computer you choose which mods to install, and the Coffer client puts their files in the game's folder. It can update or remove them later without leaving anything behind.

## The game's mods folder (admins)

Most games want all their mods in one place. Open the game in the web UI and choose **Mods folder** in the **Mods** section to set it once:

| Field | What to enter |
|---|---|
| Folder | The folder inside the game's folder, e.g. `extensions` for X4: Foundations, `Mods` for Stardew Valley or `Data` for many Bethesda games. |
| Every mod has its own folder in there | For games where each mod is a folder, e.g. `extensions/<mod name>`. |
| Name on Nexus Mods | Optional, see [Nexus Mods](12-nexus-mods.md). |

For some games Coffer suggests these; check them and save.

With a folder per mod, Coffer looks at how the archive is made:

- It holds the mod's folder, or several: they are used as they are. Text files and pictures lying next to them are left out.
- It starts with the mods folder itself (`extensions/<mod>`): that part is not repeated.
- It holds loose files: they get a folder named after the mod.

When you change these settings, clients are offered an **Update** of the mods that use the folder, which moves them.

## Adding a mod (admins)

In the web UI, open the game and choose **Add a mod** in the **Mods** section:

| Field | What to enter |
|---|---|
| Nexus Mods page | Optional, and only when [Nexus Mods](12-nexus-mods.md) is set up: fills in the details, and the archive with a Premium account. |
| Archive | The mod as a `.zip`, `.7z` or `.rar`. With Nexus Mods set up, Coffer tries to recognize it and fills in the details for you to check. |
| Name, version, description, author | Shown to players. |
| Goes into | The game's mods folder, or another folder for a mod that belongs elsewhere, such as a script extender. |
| Folder inside the game folder | For **Another folder**: the folder inside the game's folder the mod belongs in, e.g. `Data` for many Bethesda games or `BepInEx/plugins` for BepInEx mods. Leave it empty for the game folder itself. |
| Drop the archive's top folder | Many downloaded mods wrap everything in one folder named after the mod. Tick this to unpack what is *inside* that folder. It only applies when the archive has exactly one top-level folder. |
| Starts the game with | Optional. For script extenders and mod loaders (e.g. `skse64_loader.exe`): a program inside the game's folder, with its arguments, that starts the game while the mod is installed. When the mod is removed, the game starts as before. A player's own choice under **Launch options** still comes first. |

To publish a new version, choose **Edit** and pick the new archive. Clients that have the mod are offered an **Update**, also when you only change where it goes. **Delete** removes the mod from the server; computers that installed it keep it until it is removed there.

Archives are stored in `<COFFER_DATA_PATH>/mods`. Uploads are limited to `COFFER_MOD_MAX_MB` (8192 MB by default). Behind Nginx Proxy Manager, make sure large uploads are allowed (`client_max_body_size 0;`, see [Reverse proxy](04-reverse-proxy.md)).

Mods follow the game's visibility: a player who can't see a game can't see its mods. Managing mods is done in the web UI; the client only installs them.

## Installing mods (players)

In the Coffer client, open an installed game. The **Mods** section lists the mods for it:

- **Install** downloads the mod and copies its files into the game's folder.
- **Update** appears when an admin uploaded a newer archive. The old files are removed and the new ones copied.
- **Remove** deletes the mod's files. This also works for a mod that is no longer on the server.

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
