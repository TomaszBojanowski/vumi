# OpenSubsonic support

This page describes Vumi 0.7. Vumi uses the Subsonic API 1.16.1 and the OpenSubsonic additions below. It
also works with servers that have none of them, except where noted.

## What Vumi uses

| Feature or field | What Vumi uses it for |
|---|---|
| `getOpenSubsonicExtensions` | To find out whether the server supports the extensions below. |
| `playbackReport` extension | Tells the server with `reportPlayback` what is playing, whether it is paused and at what position. Always sent with `ignoreScrobble=true`; finished listens are sent with `scrobble`. Without the extension, Vumi sends a "now playing" `scrobble` instead. Off when Share Listening Activity is off in Preferences. |
| `formPost` extension | Sends the list of songs in a POST body when you create a playlist or change its order, so that long lists do not make the URL too long. |
| `transcodeOffset` extension | When you seek in lower quality, or continue a song from the middle, asks for a `stream` that begins there (`timeOffset`). Without the extension, Vumi waits until the server has the whole song in lower quality. |
| `sonicSimilarity` extension | Asks for similar songs with `getSonicSimilarTracks`, for radio, similar songs and similar albums. Without the extension, or if the answer is an error or has no songs, Vumi uses `getSimilarSongs`. |
| Empty query in `search3` | Reads all songs for the local library. Vumi needs this: without it, search and Favorites show no songs. |
| `type`, `serverVersion` | Shows the name and version of the server. |
| `displayComposer` | Shows composers on album pages and in Song Information, and finds songs by composer. |
| `bitDepth`, `samplingRate` | Shows the quality on album pages and in Song Information. |
| `recordLabels` | Shows the first record label on album pages. |
| `discTitles` | Shows the names of discs on album pages. |
| `readonly` (playlists) | Turns off removing and reordering songs in playlists that you cannot edit. |

## What Vumi does not support

- **API keys (`apiKeyAuthentication`) and plain passwords.** Vumi logs in only with a token and salt, so
  servers that do not accept them do not work.
- **Other extensions:** `getPodcastEpisode`, `indexBasedQueue`, `songLyrics`,
  `topSongsByArtistId` and `transcoding`.
- **The `replayGain` field.** Vumi reads ReplayGain from the tags in the music files.
- **The `openSubsonic` flag.** Vumi does not read it; it asks for the list of extensions instead.
