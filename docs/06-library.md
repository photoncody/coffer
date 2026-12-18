# Your library

Coffer reads the folder mounted at `/games` (or `COFFER_LIBRARY_PATH`). It never writes to it, so mount it read-only.

## What counts as a game

Every `.zip`, `.rar` and `.7z` file is one game, anywhere in the folder tree. Sub-folders are only for your own organisation. Hidden folders (starting with `.`) and Synology `@eaDir` folders are skipped. Symbolic links are followed, so a library spread over several disks can be joined with links.

Inside the archive goes either:

- **an installer**: what GOG and similar stores give you, e.g. `setup_game_1.0.exe` with its `.bin` files; or
- **a portable game**: the game folder itself, ready to run.

Multi-part RAR archives (`Game.part1.rar`, `Game.part2.rar`) are not supported yet; the later parts are ignored.

## File names

Coffer takes the title from the file name and understands the GameVault naming convention, so a GameVault library needs no renaming. All tags are optional:

```text
Hollow Knight (v1.5.78) (W_S) (EA) (2017).zip
```

| Tag | Meaning |
|---|---|
| `(v1.5.78)` | Version |
| `(W_S)` | Windows installer (setup) inside |
| `(W_P)` | Windows portable game inside |
| `(L_S)`, `(L_P)` | The same for Linux |
| `(EA)` | Early access |
| `(NC)` | Don't keep the downloaded archive on the client after installing |
| `(2017)` | Release year; helps find the right metadata |

Text in square brackets, such as `[GOG]`, is dropped from the title. Other text in parentheses stays in the title, e.g. `Baldur's Gate (Enhanced Edition).zip`, but is ignored when looking up metadata.

Without a `W_S`/`W_P` tag the client will look inside the archive to decide how to install it.

## Correcting how a game installs and starts

When the client picks the wrong installer, or starts the wrong program, an admin can fix it for everyone. Open the game in the web UI and choose **Change** under **Install and launch**:

| Setting | What it does |
|---|---|
| Installer: **Detect automatically** | The default: an `.exe` named `setup*` or `install*`, a lone `.exe` next to `.bin` files (GOG), or an `.msi`. Games tagged `W_P` are copied as they are. |
| Installer: **No installer** | Never runs an installer; the archive's files are copied into place, even for a game tagged `W_S`. |
| Installer: **Run this file** | Runs the file at this path inside the archive, e.g. `Game/install_game.exe`. The archive's single top folder may be included in the path or left out. If the file isn't there, the install stops with a message saying so. |
| Installer type | Normally recognized from the file. Choose Inno Setup, NSIS or MSI to use Coffer's silent install for that kind, or **Other** to show the installer's window so the player follows it. |
| Arguments | Replace Coffer's silent-install arguments. `{dir}` is replaced by the game's install folder, e.g. `/S /D={dir}`. For an `.msi`, Coffer still passes `/i "<package>"` first. |
| Program that starts the game | A path inside the install folder, e.g. `bin/x64/game.exe`, with optional arguments and working folder (empty runs it from its own folder, `.` from the game's folder). Leave it empty to let each PC detect the program. |

Installer settings apply to the next install. The program applies to games already installed too: clients pick it up the next time the game's page is opened or the game is started.

Players can still choose their own program (see [Windows client](07-client.md#playing)), and a mod can bring one (see [Mods](09-mods.md)). The order is: the player's own choice, then a program from an installed mod, then the admin's, then the detected one. A choice whose program is missing on that PC is skipped, and the client says so.

## Scans

The library is scanned when Coffer starts, every `COFFER_SCAN_INTERVAL_MINUTES` (60 by default), and when an admin chooses **Scan now** on **Library admin**. A scan of a few thousand files takes about a second.

When a file disappears, its game is marked **missing** and hidden from players, but kept with its metadata so nothing is lost if a network share is briefly unavailable. When the file comes back at the same path, so does the game. If a scan finds no archives at all where there were games before, Coffer assumes the share isn't mounted and changes nothing.

Renaming or moving a file is seen as a new game (with fresh metadata), and the old entry is marked missing.

## Who sees what

By default every user sees every game. On **Users**, an admin can switch a user to **Selected games** and choose exactly which games they get, for example for children's accounts. Admins always see everything.
