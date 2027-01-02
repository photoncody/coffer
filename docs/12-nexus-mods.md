# Nexus Mods

Coffer can look up mods on [Nexus Mods](https://www.nexusmods.com) while an admin adds them: it fills in the name, version, description and author, recognizes archives you downloaded earlier, and can download the archive itself. Without it you enter these by hand.

## Get an API key

1. Sign in at Nexus Mods and open [Site preferences → API keys](https://next.nexusmods.com/settings/api-keys).
2. At the bottom, under **Personal API key**, request a key and copy it.

```yaml
    environment:
      COFFER_NEXUS_API_KEY: <your key>
```

Restart Coffer. The key stays on your server, is only sent to Nexus Mods' API, and is used only when an admin looks up or downloads a mod. It belongs to your account: every admin of this Coffer server uses it.

Nexus Mods allows personal keys for personal use and testing. If you run Coffer as a public service, read their [API acceptable use policy](https://help.nexusmods.com/article/114-api-acceptable-use-policy) first.

## Adding a mod from its page

In **Add a mod**, paste the address of the mod's page, for example `https://www.nexusmods.com/x4foundations/mods/503`, and choose **Look up**. What you typed yourself is not replaced.

- **With a Premium account** choose the file, and the server downloads it when you save.
- **Without Premium**, Nexus Mods doesn't let other programs start downloads. Download the file on the website and choose it in the form. If you can copy the `nxm://` link of a file's **Mod manager download** button, paste that instead of the address: it allows Coffer to download that one file for a short time.

## Recognizing an archive

When you choose an archive, Coffer looks for it on Nexus Mods, first by the mod number in its file name, then by its contents (an MD5 hash, calculated in your browser). It only accepts exact matches, so an archive that was repacked, or that comes from somewhere else, is not found.

For this Coffer must know the game's name on Nexus Mods: the part after `nexusmods.com/` in its address. Set it under **Mods folder**, or look up one mod by its address and it is remembered.

## Other people's work

Many authors don't allow others to distribute their mods. Check a mod's **Permissions** on its page before you offer it to other people from your server.
