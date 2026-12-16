# Windows client

The Coffer client is a desktop app for Windows. It shows the same library as the web UI, and installs, starts and removes games on your computer.

> **Status:** installing, playing, uninstalling, save sync and mods work; see the [Roadmap](10-roadmap.md).

## Install the client

Each [release](https://github.com/photoncody/coffer/releases) has three downloads:

| File | What it is |
|---|---|
| `Coffer_x.y.z_x64-setup.exe` | The installer (recommended). Adds Coffer to the Start menu and fetches the WebView2 runtime if it is missing. |
| `Coffer_x.y.z_x64_en-US.msi` | The same as a Windows Installer package, for deploying with group policy or similar tools. |
| `Coffer_x.y.z_x64-standalone.exe` | The client without an installer: put it anywhere and run it. It needs the Microsoft Edge WebView2 runtime, which Windows 10 and 11 already include. |

All three are the same client; its settings live in your user profile either way.

## Connect to your server

1. Start Coffer, enter your server's address (`COFFER_BASE_URL`) and a name for this computer, and choose **Connect**.
2. Your browser opens a page on the server. Sign in if asked (single sign-on or the local admin both work).
3. Check that the code on the page matches the code in the client, and choose **Approve**.

The client keeps a device token in Windows Credential Manager, so you won't need to sign in again. If the browser doesn't open, open `<server>/pair` on any device where you're signed in and type the code.

## Installing a game

Open a game and choose **Install**. The client then:

1. **Downloads** the archive. If the download is interrupted (or you cancel it), the next attempt continues where it stopped.
2. **Unpacks** it. `.zip`, `.7z` and `.rar` are supported.
3. **Installs** it:
   - An archive with an **installer** inside (GOG's `setup_*.exe`, other Inno Setup or NSIS installers, or an `.msi`) is installed silently into its own folder. Windows usually asks for permission when the installer starts; that prompt is Windows', not Coffer's.
   - An installer Coffer doesn't recognise opens normally; the client tells you which folder to choose.
   - A **portable** game is moved into its folder.
4. **Finds the program** that starts the game, from the `goggame-*.info` file GOG installers leave behind, or by looking at the game's executables.

Games go into `Games` in your user folder by default, one folder per game. Change it under **Settings**; games already installed stay where they are. While installing, temporary files are kept in a `.coffer-temp` folder inside the install folder (on the same disk, so moving a portable game is instant) and removed afterwards. The client checks for free space first: about three times the archive size for installers, twice for portable games.

Installs run one at a time; the top bar shows the current one.

## Playing

Choose **Play**. Before the game starts, the client brings its saves up to date from the server; when the game closes, it uploads changed saves and records when you last played and for how long. See [Save sync](08-saves.md).

If the wrong program starts, or none was found, open **Launch options** on the game's page and pick the right executable. You can also add command-line arguments there.

Some games start through a small launcher that exits right away; for those, the play time is not accurate yet.

## Uninstalling

Choose **Uninstall** on the game's page. The game's own uninstaller runs (silently) if it has one, and then the rest of the folder is deleted. Saves stored inside the game folder are deleted with it.

As a safety measure, Coffer only deletes folders it installed itself: each one contains a `.coffer-install.json` file, and a folder without it is left alone.

## Remove a computer

In the client, choose **Disconnect**. Or, from any browser, open **Devices** and choose **Remove** next to the computer. Installed games stay on the disk.

## Troubleshooting

- **"The installer stopped with error code …"**: the game's own installer failed. Common causes are a declined Windows permission prompt, an antivirus blocking the installer, or a damaged archive. Try installing again (an interrupted download resumes where it stopped).
- **"Not enough disk space"**: free up space or choose another install folder under **Settings**.
- **The game doesn't start**: check **Launch options**. Some games need their redistributables (DirectX, Visual C++), which GOG installers usually include in a `__redist` folder.
