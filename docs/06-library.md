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

## Scans

The library is scanned when Coffer starts, every `COFFER_SCAN_INTERVAL_MINUTES` (60 by default), and when an admin chooses **Scan now** on **Library admin**. A scan of a few thousand files takes about a second.

When a file disappears, its game is marked **missing** and hidden from players, but kept with its metadata so nothing is lost if a network share is briefly unavailable. When the file comes back at the same path, so does the game. If a scan finds no archives at all where there were games before, Coffer assumes the share isn't mounted and changes nothing.

Renaming or moving a file is seen as a new game (with fresh metadata), and the old entry is marked missing.

## Who sees what

By default every user sees every game. On **Users**, an admin can switch a user to **Selected games** and choose exactly which games they get, for example for children's accounts. Admins always see everything.
