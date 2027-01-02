# OpenSubsonic support

This page describes Vumi 0.9.0. Vumi uses the Subsonic API 1.16.1 and the OpenSubsonic additions below. It
is developed with Navidrome and has also been tested with the servers listed here. Any other server needs to
return all songs for an empty `search3` query.

## Tested servers

On each of them: logging in, reading the library, covers, playing and seeking, search, favorites, playlists,
genres, downloads, a certificate created by the user, and playing downloaded music without a connection.

| Server | What to enter as the password | What works differently |
|---|---|---|
| Navidrome 0.66.0 | Your password. | |
| Gonic 0.23.0 | Your password. | An album with each disc in a folder of its own shows as several albums. Radio and similar songs are hidden; Gonic needs a Last.fm key for them, which has not been tested. |
| LMS 3.85.0 | The API key from Subsonic API in the server’s settings. | |
| Ampache 8.6.0 | Your Subsonic password. It is set in your account, separately from the one for the website. | By default the server makes no smaller files, so Lower Quality plays and downloads the originals. Radio and similar songs are hidden; Ampache needs a Last.fm key for them. Neither has been tested turned on. Playlists made in Vumi are public on the server. |
| Nextcloud Music 3.3.1, on Nextcloud 35.0.4 | An API password from the Music settings. Vumi asks for it a second time, as an API key. | The server cannot make smaller files, so Lower Quality plays and downloads the originals. Songs without a genre are in “(Unknown genre)”. |

## Logging in

Vumi sends a token made from your password and a random salt, never the password itself.

If the server answers that it does not accept tokens (error 41 or 42), Vumi does not try your password in any
other way. It asks the server whether it supports `apiKeyAuthentication`, and if it does, asks you for an API
key. A server with neither does not work with Vumi.

An API key is part of every address Vumi opens on the server. Over HTTPS nobody on the way can read it. Over
plain HTTP anyone on the network can, so Vumi asks before it sends the key. The key is kept in the keyring.

## What Vumi uses

| Feature or field | What Vumi uses it for |
|---|---|
| `getOpenSubsonicExtensions` | To find out whether the server supports the extensions below. |
| `playbackReport` extension | Tells the server with `reportPlayback` what is playing, whether it is paused and at what position. Always sent with `ignoreScrobble=true`; finished listens are sent with `scrobble`. Without the extension, Vumi sends a "now playing" `scrobble` instead. Off when Share Listening Activity is off in Preferences. |
| `apiKeyAuthentication` extension | Logs in with an API key when the server does not accept a token. `tokenInfo` tells whose key it is. |
| `formPost` extension | Sends the list of songs in a POST body when you create a playlist or change its order, so that long lists do not make the URL too long. |
| `transcodeOffset` extension | Asks for a stream that begins at the chosen position (`timeOffset`) when you seek in lower quality or continue a song from the middle. Without the extension, Vumi waits until the server has prepared the whole song. Navidrome has it since 0.51. |
| `sonicSimilarity` extension | Asks for similar songs with `getSonicSimilarTracks`, for radio, similar songs and similar albums. If the extension is missing, or the answer is an error or empty, Vumi uses `getSimilarSongs`. If the server gives no similar songs, or refuses, Vumi hides these features. |
| Empty query in `search3` | Reads all songs for the local library. Vumi needs this: without it, search and Favorites show no songs. |
| `type`, `serverVersion` | Shows the name and version of the server. |
| `displayComposer` | Shows composers on album pages and in Song Information, and finds songs by composer. |
| `bitDepth`, `samplingRate` | Shows the quality on album pages and in Song Information. |
| `genres` (songs) | Shows all genres of a song in Genres. If a server does not send it, Vumi uses the single `genre`. |
| `recordLabels` | Shows the first record label on album pages. |
| `discTitles` | Shows the names of discs on album pages. |
| `readonly` (playlists) | Turns off removing and reordering songs in playlists that you cannot edit. |

## What Vumi does not support

- **Plain passwords.** Vumi logs in only with a token and salt or with an API key.
- **Other extensions:** `getPodcastEpisode`, `indexBasedQueue`, `songLyrics`,
  `topSongsByArtistId` and `transcoding`.
- **The `replayGain` field.** Vumi reads ReplayGain from the tags in the music files.
- **The `openSubsonic` flag.** Vumi does not read it; it asks for the list of extensions instead.
