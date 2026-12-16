# Windows client

The Coffer client is a desktop app for Windows. It shows the same library as the web UI and will install games, launch them and sync their saves.

> **Status:** this release of the client connects to your server and browses your library. Installing, launching and save sync come in the next releases; see the [Roadmap](08-roadmap.md).

## Install

Download the installer (`Coffer_x.y.z_x64-setup.exe`, or the `.msi`) from the project's releases page and run it. The client needs the Microsoft Edge WebView2 runtime, which Windows 10 and 11 already include; the installer fetches it if it is missing.

## Connect to your server

1. Start Coffer, enter your server's address (`COFFER_BASE_URL`) and a name for this computer, and choose **Connect**.
2. Your browser opens a page on the server. Sign in if asked (single sign-on or the local admin both work).
3. Check that the code on the page matches the code in the client, and choose **Approve**.

The client is now connected to your account. It keeps a device token in Windows Credential Manager, so you won't need to sign in again.

## Remove a computer

In the client, choose **Disconnect**. Or, from any browser, open **Devices** and choose **Remove** next to the computer. The client then has to be connected again.

## Pairing without the browser opening

If the browser doesn't open (for example on a machine without a default browser), open `<server>/pair` on any device where you're signed in and type the code shown in the client.
