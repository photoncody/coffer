# Windows client

The Coffer client is a desktop app for Windows. It shows the same library as the web UI, and installs, starts and removes games on your computer.

> **Status:** installing, playing, uninstalling, save sync, mods, Steam shortcuts and controller navigation work; see the [Roadmap](10-roadmap.md).

## Install the client

Each [release](https://github.com/photoncody/coffer/releases) has three downloads:

| File | What it is |
|---|---|
| `Coffer_x.y.z_x64-user-setup.exe` | The **User** installer, for your own Windows account only (recommended if nobody else uses Coffer on the PC). Needs no administrator. Installs into `%LOCALAPPDATA%\Coffer`. |
| `Coffer_x.y.z_x64-system-setup.msi` | The **System** installer, for everyone who uses the PC. Needs an administrator. Installs into `C:\Program Files\Coffer`. Also the one to deploy with group policy or similar tools. |
| `Coffer_x.y.z_x64-standalone.exe` | The client without an installer: put it anywhere and run it. It needs the Microsoft Edge WebView2 runtime, which Windows 10 and 11 already include. |

Both installers add Coffer to the Start menu and fetch the WebView2 runtime if it is missing.

All three are the same client. Settings, the connection to your server and the list of installed games belong to each Windows account, whichever one you use: with the System installer, everyone connects Coffer to their own account on the server.

Pick one installer per PC. If both are there, they don't disturb each other, but your Start menu shows Coffer twice. To switch, uninstall the one you have under Windows' **Settings → Apps** and install the other; your settings and games stay. The System one is listed there with the publisher **Coffer (all users)**.

### If Coffer 0.1.8 or older only starts for one user

The `.msi` of those versions installed Coffer for everyone, but into the folder of a user who already had the `setup.exe`, so nobody else could start it. Updating, or installing the new System installer, moves it to `C:\Program Files\Coffer`. For the user who had both, the older entry **Coffer** from publisher **Coffer** then no longer starts: uninstall it under **Settings → Apps**.

## Updates

When Coffer starts, and every few hours while it is open, it looks for a new version on GitHub. When there is one, it asks:

- **Update now**: Coffer closes, installs the update and starts again.
- **Update automatically**: from now on, new versions download in the background and are installed when you close Coffer. To install one sooner, choose **Restart to update** in the top bar.
- **Later**: Coffer doesn't ask about this version again. **Update available** stays in the top bar.

Change this at any time under **Settings → Updates**, where you can also look for a new version yourself and read what's new.

Good to know:

- Coffer never updates while a game is running, syncing its saves or being installed, including games started from Steam.
- Each kind of download updates itself the same way it was installed. For the System installer, Windows asks for an administrator each time, and the update is for everyone on the PC; the User installer never asks. The standalone `.exe` replaces itself, so it needs to be in a folder you can write to; its file name stays the same, with the old version number in it.
- Every update is signed, and Coffer refuses one that isn't signed with Coffer's own key.
- Only the client updates itself. Update your server as usual, by pulling the new Docker image.
- Version 0.1.7 and older can't update themselves: install a newer version by hand once.

## Connect to your server

1. Start Coffer, enter your server's address (`COFFER_BASE_URL`) and a name for this computer, and choose **Connect**.
2. Your browser opens a page on the server. Sign in if asked (single sign-on or the local admin both work).
3. Check that the code on the page matches the code in the client, and choose **Approve**.

The client keeps a device token in Windows Credential Manager, so you won't need to sign in again. If the browser doesn't open, open `<server>/pair` on any device where you're signed in and type the code.

## Browsing the library

If any games are installed on this computer, the library opens on **Installed**; otherwise it opens on **All games**, everything on the server that you can see. Switch between the two with the buttons above the games. Coffer keeps your choice until you close it.

The numbers on the buttons count the games in each view. While you search, they count the matches, so you can tell when a game you're looking for is on the server but not installed.

## Installing a game

Open a game and choose **Install**. The client then:

1. **Downloads** the archive. If the download is interrupted (or you cancel it), the next attempt continues where it stopped.
2. **Verifies** its SHA-256 checksum against the server. If the download is damaged, the bad archive is deleted immediately so the next attempt downloads a fresh copy. If the archive is good and the install later fails or is interrupted, the verified archive is kept so retrying skips downloading.
3. **Unpacks** it. `.zip`, `.7z` and `.rar` are supported.
4. **Installs** it:
   - An archive with an **installer** inside (GOG's `setup_*.exe`, other Inno Setup or NSIS installers, or an `.msi`) is installed silently into its own folder. Windows usually asks for permission when the installer starts; that prompt is Windows', not Coffer's.
   - An installer Coffer doesn't recognise opens normally; the client tells you which folder to choose.
   - **Patches, add-ons and mods** with their own installers in the same archive run after the game's, one at a time; the client shows which one is running. Windows may ask for permission for each. See [Several installers in one archive](06-library.md#several-installers-in-one-archive).
   - A **portable** game is moved into its folder.
5. **Finds the program** that starts the game, from the `goggame-*.info` file GOG installers leave behind, or by looking at the game's executables.

Games go into `Games` in your user folder by default, one folder per game. Change it under **Settings**; games already installed stay where they are. Under **Settings → Installer archives**, you can also choose to **keep installer archives after installing** (in the `Installers` subfolder), so reinstalling later reuses the verified archive without downloading it again. While installing, temporary files are kept in a `.coffer-temp` folder inside the install folder (on the same disk, so moving a portable game is instant) and removed afterwards. The client checks for free space first: about four times the archive size for installers (so the verified archive stays on disk until installation succeeds), twice for portable games.

Installs run one at a time; the top bar shows the current one.

### Games already installed outside Coffer

If you already installed a DRM-free game yourself, open its page in Coffer and choose **Already installed…** to point Coffer at the game's folder. Coffer detects how to start it (or lets you pick the program under **Launch options**) so you can play it, sync saves, manage mods and add it to Steam without downloading it again. Choosing **Remove from Coffer** later only unlinks the game from Coffer and never deletes its files.

## Playing

Choose **Play**. Before the game starts, the client brings its saves up to date from the server; when the game closes, it uploads changed saves and records when you last played and for how long. See [Save sync](08-saves.md).

The game's page shows which program starts the game and who chose it. If the wrong program starts, or none was found, open **Launch options** and pick the right one from the list, or choose **Browse…** to pick any program in the game's folder (for example a mod loader the list leaves out). You can also add command-line arguments there.

Your choice is saved on the server, so it follows you to every PC you play on and survives reinstalling the game. It comes before anything else: a program a mod brings, the one an admin set for the library, or the one Coffer detected. **Reset to default** forgets your choice.

Some games start through a small launcher that exits right away; for those, the play time is not accurate yet.

## Using a controller

You can browse, install and play from the couch with a game controller: an Xbox controller, or any other that Windows recognises. Press any button to start; the selected item gets an outline and a strip of hints appears at the bottom.

| Control | What it does |
|---|---|
| D-pad or left stick | Move to the nearest button, link or field in that direction. |
| A | Press it. On a list (such as **Sort by**), choose with up and down, then press A again. |
| B | Back: cancel a question, or go to the previous page. |
| LB / RB | Previous / next section of the top bar (Library, Devices, …). |
| Right stick | Scroll. |

Coming back to the library puts you on the game you opened. Questions such as **Uninstall?**, **Close Steam?** or which saves to keep appear inside the Coffer window, with the safe answer selected; B picks it.

Good to know:

- Coffer only listens to the controller while its window is in front, so a game you started has the controller to itself.
- Typing (searching, launch arguments) still needs a keyboard, and **Change…** under **Settings** opens Windows' own folder picker, which a controller can't work.
- Moving the mouse or typing hands control back to the mouse and keyboard.
- If buttons seem to act twice, Steam's desktop layout is probably also turning the controller into a mouse and keyboard: turn that off in Steam, or turn off **Use Coffer with a game controller** under **Settings**.

## Playing through Steam

To use a Steam Controller, Steam Input or Big Picture with a Coffer game, add it to Steam: choose **Add to Steam** on the game's page, or **Add all installed games to Steam** under **Settings**. The game then appears in your Steam library with its cover.

The Steam shortcut starts Coffer, not the game directly. Coffer shows a small window while it brings the saves up to date, starts the game and hides; when the game closes, it uploads the saves and exits. Saves sync exactly as with **Play**, and Steam counts the game as running the whole time, so Steam Input and the overlay work. If the saves changed in two places, the same question as with **Play** appears, in its own small window; with a controller, Steam Input's desktop layout works it like a mouse.

Good to know:

- **Steam closes for a moment.** Steam rewrites its list of games when it exits, so Coffer can only change it while Steam is closed. If Steam is open, Coffer asks, closes it, adds the games and starts Steam again.
- **The account.** Games are added for the Steam account that signed in most recently on this PC.
- **Uninstalling** a game removes its Steam shortcut too: right away if Steam is closed, otherwise the next time Coffer starts while Steam is closed. Coffer also points its shortcuts at the right program if Coffer moved. It never changes shortcuts it didn't create, and keeps a copy of Steam's original list as `shortcuts.vdf.coffer-backup` in the account's `userdata\<id>\config` folder.
- **While a game runs from Steam**, the Coffer window shows it as running, and it can't be started, uninstalled or synced from there until it closes.
- Games that need administrator rights to start get Steam Input but not the overlay.

## Uninstalling

Choose **Uninstall** on the game's page. The game's own uninstaller runs (silently) if it has one, after those that its patches or mods added, and then the rest of the folder is deleted. Saves stored inside the game folder are deleted with it.

As a safety measure, Coffer only deletes folders it installed itself: each one contains a `.coffer-install.json` file, and a folder without it is left alone.

## Remove a computer

In the client, choose **Disconnect**. Or, from any browser, open **Devices** and choose **Remove** next to the computer. Installed games stay on the disk.

## Troubleshooting

- **"Coffer couldn't look for updates"**: the PC can't reach github.com. Everything else keeps working; you can also download new versions from the [releases page](https://github.com/photoncody/coffer/releases) on another device.
- **"The installer stopped with error code …"**: the game's own installer failed. Common causes are a declined Windows permission prompt, an antivirus blocking the installer, or a damaged archive. Try installing again (an interrupted download resumes where it stopped). If the game was installed correctly anyway, an admin can [accept that code](06-library.md#an-installer-that-works-but-reports-an-error).
- **"… was not installed" on the game's page**: a patch, add-on or mod in the archive failed. The game itself is installed, but whatever came after the failed one was not run. Uninstall the game and install it again to retry; if it keeps failing, an admin can [change which installers run](06-library.md#correcting-how-a-game-installs-and-starts).
- **"Not enough disk space"**: free up space or choose another install folder under **Settings**.
- **The game doesn't start**: check **Launch options**. Some games need their redistributables (DirectX, Visual C++), which GOG installers usually include in a `__redist` folder.
