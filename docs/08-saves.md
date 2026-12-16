# Save sync

When you play a game from the Coffer client, its saves follow you: before the game starts, the client fetches the newest saves from the server; after it closes, changed saves are uploaded. Every version is kept on the server, per user, so nothing is overwritten for good.

There is no subscription and no cloud service involved: saves go to your own Coffer server.

## Where saves are found

Games keep their saves in many different places: in the game folder, in `AppData`, in `Documents\My Games`, and so on. Coffer uses the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest), which lists the save locations of over 20,000 games and is built from [PCGamingWiki](https://www.pcgamingwiki.com).

- The server downloads the manifest (about 18 MB) at startup and checks for a new version daily. Unchanged manifests aren't downloaded again. **Library admin → Save locations** shows its status.
- Each game is matched to a manifest entry by its title: the IGDB name if metadata is on, otherwise the name from the file. Case, punctuation, `2`/`II` and edition names such as "Definitive Edition" are taken into account.
- Only **save** files are synced. Files the manifest marks as settings only (resolution, controls) stay per computer.

The manifest's data is licensed CC BY-NC-SA; it is downloaded by your server, not shipped with Coffer.

## When a game isn't found, or the match is wrong

As an admin, open the game and expand **Save locations** under **Saves**. You can:

- choose a different manifest entry (search by name),
- turn the manifest off for this game,
- add save folders or files by hand, one per line.

A hand-added path starts with one of these placeholders, so it works on every computer:

| Placeholder | Folder on Windows |
|---|---|
| `<base>` | The game's install folder |
| `<root>` | The folder games are installed into |
| `<home>` | `C:\Users\<you>` |
| `<winAppData>` | `C:\Users\<you>\AppData\Roaming` |
| `<winLocalAppData>` | `C:\Users\<you>\AppData\Local` |
| `<winLocalAppDataLow>` | `C:\Users\<you>\AppData\LocalLow` |
| `<winDocuments>` | Your Documents folder (also when moved to OneDrive) |
| `<winPublic>`, `<winProgramData>` | `C:\Users\Public`, `C:\ProgramData` |

A folder is synced with everything in it; `*` matches any name, e.g. `<winAppData>/Studio/Game/profile_*.dat`.

## How syncing decides

| Since this PC last synced… | Before playing |
|---|---|
| nothing changed on the server | play straight away |
| the server got newer saves, this PC didn't change | download them, then play |
| both changed (e.g. you played on two PCs while one was offline) | you choose which to keep |

After the game closes, changed saves are uploaded as a new version. If another device uploaded while you played, you are asked again. Whatever you choose, the other saves are kept: the server keeps older versions, and this PC's saves are backed up locally (in the client's data folder, **Backups** on the game page) before they are ever replaced.

If the server can't be reached before playing, the client asks whether to play anyway. The saves are then uploaded the next time.

## Versions

The game page lists the stored versions with the device and time. In the browser you can **Download** a version as a zip; in the client you can **Restore** one onto this PC (this PC's saves are backed up first). **Delete** removes a version from the server.

Coffer keeps the newest 10 versions per user and game (`COFFER_SAVE_VERSIONS`). Saves identical to the newest version don't create a new one.

To stop syncing a game on one computer, untick **Sync on this PC** on its page in the client.

## Limits

- Saves are synced around games started with **Play** in the Coffer client. Games started from other launchers are not, on purpose, so Coffer doesn't fight their own cloud saves.
- Saves stored in the Windows registry aren't synced yet.
- A save file deleted on one PC is not deleted on the others.
- Uploads larger than `COFFER_SAVE_MAX_MB` (1024 MB by default) are refused. Behind Nginx Proxy Manager, set `client_max_body_size 0;` as described in [Reverse proxy](04-reverse-proxy.md).
