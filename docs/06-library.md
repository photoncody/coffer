# Your library

Coffer reads the folder mounted at `/games` (or `COFFER_LIBRARY_PATH`). It never writes to it, so mount it read-only.

## What counts as a game

Every `.zip`, `.rar` and `.7z` file is one game, anywhere in the folder tree. Sub-folders are only for your own organisation. Hidden folders (starting with `.`) and Synology `@eaDir` folders are skipped. Symbolic links are followed, so a library spread over several disks can be joined with links.

Inside the archive goes either:

- **an installer**: what GOG and similar stores give you, e.g. `setup_game_1.0.exe` with its `.bin` files; or
- **a portable game**: the game folder itself, ready to run.

An archive with an installer can also hold patches, add-ons and mods with installers of their own; see [Several installers in one archive](06-library.md#several-installers-in-one-archive).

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

## Several installers in one archive

The client runs the game's installer first, then the ones that come after it, one at a time:

```text
Some Game (W_S).zip
├── setup_some_game_1.0.exe          1. the game
├── DLC/setup_extra_quests.exe       2. add-ons
├── patch_some_game_1.0_to_1.1.exe   3. patches, lowest version first
├── patch_some_game_1.1_to_1.2.exe   4.
└── Mods/Better Trees/setup.exe      5. mods
```

It recognizes them by the name of the file or of the folder it is in:

| Kind | Words it looks for |
|---|---|
| Add-ons | `dlc`, `addon`, `add-on`, `expansion`; also GOG add-ons named after the game, such as `setup_some_game_extra_quests_1.0.exe` next to `setup_some_game_1.0.exe` |
| Patches | `patch`, `update`, `upgrade`, `hotfix`, `fix` |
| Mods | `mod`, `mods`, `modpack` |

To give the order yourself, number the files or folders, starting with the game: `1. Game/setup.exe`, `2. Textures/setup.exe`, `3. Patch/patch.exe`. Numbered installers run in that order whatever they are called.

The game can be in a folder of its own, as in that example. If the archive also holds other programs outside those folders, tag it `(W_S)` so it isn't taken for a portable game.

Coffer doesn't run what it isn't sure about: another edition of the same installer (32-bit next to 64-bit, another language), redistributables such as DirectX, or a second `setup.exe` whose name says nothing. The game's page in the client lists what ran and which installers were left out. To run those too, or in another order, list the files by hand as described below.

## Correcting how a game installs and starts

When the client picks the wrong installer, or starts the wrong program, an admin can fix it for everyone. Open the game in the web UI and choose **Change** under **Install and launch**:

| Setting | What it does |
|---|---|
| Installer: **Detect automatically** | The default: an `.exe` named `setup*` or `install*`, a lone `.exe` next to `.bin` files (GOG), or an `.msi`, and then the [patches, add-ons and mods](06-library.md#several-installers-in-one-archive) that come with it. The type, arguments and exit codes below apply to the game's own installer. Games tagged `W_P` are copied as they are. |
| Installer: **No installer** | Never runs an installer; the archive's files are copied into place, even for a game tagged `W_S`. |
| Installer: **Run these files, in order** | Runs exactly the files you list, from top to bottom, and no others. Each is a path inside the archive, e.g. `Game/install_game.exe`, with its own type, arguments and exit codes; **Add another file** adds a patch or mod after the game. The archive's single top folder may be included in the paths or left out. If one of the files isn't there, the install stops before running anything. |
| Installer type | Normally recognized from the file. Choose Inno Setup, NSIS or MSI to use Coffer's silent install for that kind, or **Other** to show the installer's window so the player follows it. |
| Arguments | Replace Coffer's silent-install arguments. `{dir}` is replaced by the game's install folder, e.g. `/S /D={dir}`. For an `.msi`, Coffer still passes `/i "<package>"` first. |
| Exit codes that also mean success | Codes that Coffer should not take for a failure, separated by commas, as a number (`3221226525`) or in hexadecimal (`0xC000041D`). 0 and 3010 (restart needed) are always accepted. See [An installer that works but reports an error](06-library.md#an-installer-that-works-but-reports-an-error). |
| Program that starts the game | A path inside the install folder, e.g. `bin/x64/game.exe`, with optional arguments and working folder (empty runs it from its own folder, `.` from the game's folder). Leave it empty to let each PC detect the program. |

Coffer clients older than this feature run only the first file of a list, so update the client on each PC first. The same goes for exit codes: older clients ignore them and still report the error, also for GOG installers that crash as they close.

Installer settings apply to the next install. The program applies to games already installed too: clients pick it up the next time the game's page is opened or the game is started.

Players can still choose their own program (see [Windows client](07-client.md#playing)), and a mod can bring one (see [Mods](09-mods.md)). The order is: the player's own choice, then a program from an installed mod, then the admin's, then the detected one. A choice whose program is missing on that PC is skipped, and the client says so.

### An installer that works but reports an error

Some installers install everything and then crash as they close, or end with a code of their own. Long codes such as `3221226525` (`0xC000041D`) are Windows' codes for a crash.

GOG's installers commonly do this with `3221226525`, and you don't have to set anything for them. Coffer has Inno Setup installers, which GOG uses, write a log, and accepts a crash when that log says the installation succeeded. A crash before that point is still a failure. If you set your own arguments with a `/LOG` in them, Coffer leaves that log alone and doesn't check it.

With other installers Coffer can't tell this from a real failure, so the install fails with **"The installer stopped with error code …"**. If the game runs fine from the folder the installer left behind, enter that code under **Exit codes that also mean success**, delete that folder, and install the game again. Coffer still checks that the installer put files in the game's folder, but not that they are complete, so only accept a code after trying the game.

## Scans

The library is scanned when Coffer starts, every `COFFER_SCAN_INTERVAL_MINUTES` (60 by default), and when an admin chooses **Scan now** on **Library admin**. A scan of a few thousand files takes about a second.

When a file disappears, its game is marked **missing** and hidden from players, but kept with its metadata so nothing is lost if a network share is briefly unavailable. When the file comes back at the same path, so does the game. If a scan finds no archives at all where there were games before, Coffer assumes the share isn't mounted and changes nothing.

Renaming or moving a file is seen as a new game (with fresh metadata), and the old entry is marked missing.

## Who sees what

By default every user sees every game. On **Users**, an admin can switch a user to **Selected games** and choose exactly which games they get, for example for children's accounts. Admins always see everything.
