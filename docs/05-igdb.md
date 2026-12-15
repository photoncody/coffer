# Covers and metadata (IGDB)

Coffer gets covers, descriptions, genres and developers from [IGDB](https://www.igdb.com), which belongs to Twitch. IGDB is free for non-commercial use but needs a Twitch developer application. Without it Coffer works normally, just with titles from the file names and no covers.

## Get the credentials

The official steps are in IGDB's [account creation guide](https://api-docs.igdb.com/#account-creation). In short:

1. Sign in at [dev.twitch.tv/console](https://dev.twitch.tv/console) with a Twitch account (create one if needed).
2. Twitch requires **two-factor authentication** before you can register applications. If asked, turn it on under *Settings → Security and Privacy*.
3. Choose **Register Your Application** and fill in:
   - **Name**: anything unique, e.g. `coffer-yourname`.
   - **OAuth Redirect URLs**: `http://localhost` (required by the form, not used by Coffer).
   - **Category**: `Application Integration`.
   - **Client Type**: `Confidential`.
4. Choose **Create**, then **Manage** next to the new application.
5. Copy the **Client ID**. Choose **New Secret** and copy the **Client Secret** (it is shown only once).

## Configure Coffer

```yaml
    environment:
      COFFER_IGDB_CLIENT_ID: <client id>
      COFFER_IGDB_CLIENT_SECRET: <client secret>
```

Restart Coffer. After each scan it looks up every game it has no metadata for yet, at most 4 requests per second as IGDB requires. Covers are downloaded once into the data folder; browsers and clients never contact IGDB.

## When a match is wrong or missing

Coffer searches IGDB for the title from the file name and prefers an exact name match with the same release year. When it picks the wrong game or finds nothing:

1. Open the game in Coffer (as an admin).
2. In the **Metadata** box choose **Fix match**, search, and choose **Use this** on the right result.

A match chosen by hand is never replaced automatically. **Match automatically** goes back to automatic matching. On **Library admin**, **Retry unmatched** searches again for every game that has no match, for example after you renamed files.

Tip: a release year in the file name, e.g. `Doom (1993).zip`, helps Coffer tell apart games with the same name.
