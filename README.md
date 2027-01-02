<p align="center">
  <img src="data/icons/hicolor/256x256/apps/io.github.tomaszbojanowski.Vumi.png" width="128" height="128" alt="">
</p>

<h1 align="center">Vumi</h1>

<p align="center">
  A fast GTK 4 music player for Navidrome and other Subsonic servers, written in Rust.
  With the AudioMuse-AI plugin on your Navidrome server, it also plays similar songs and
  radio from the Start page and album pages.
</p>

<p align="center">
  <a href="https://github.com/TomaszBojanowski/vumi/releases/latest"><img src="https://img.shields.io/github/v/release/TomaszBojanowski/vumi" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/TomaszBojanowski/vumi" alt="License"></a>
  <a href="https://flatpak.bojanowski.me/io.github.tomaszbojanowski.Vumi.flatpakref"><img src="https://img.shields.io/badge/Flatpak-install-4a86cf?logo=flatpak&amp;logoColor=white" alt="Install with Flatpak"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/start-dark.png">
    <img src="data/screenshots/start-light.png" alt="The Start page with Continue Listening and the Tuner">
  </picture>
  <br>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/large-dark.png">
    <img src="data/screenshots/large-light.png" alt="The Now Playing view with the album cover">
  </picture>
  <br>
  <sub><a href="data/screenshots/CREDITS.md">Credits and licenses for the album covers shown in the screenshots</a></sub>
</p>

<p align="center">
  <b>0.21&nbsp;s</b> from launch to the library on screen (0.31&nbsp;s on a cold start) · about <b>140&nbsp;MB</b> of memory while idle<br>
  <sub>Vumi 0.8.2, 651 albums and 11,333 songs from a Navidrome 0.66 server on the local network, medians of 3 runs on a PC with an AMD Ryzen 7 9700X; see <a href="#speed">Speed</a></sub>
</p>

Website: [vumi.bojanowski.me](https://vumi.bojanowski.me/)

> Vumi is in active development. I use it every day with my own library of more than 11,000
> songs, and every release goes through automated tests before it is published. If something
> doesn’t work for you, please open an issue.

## Features

### Library

- **Instant start:** after the first login, the library opens from a local SQLite cache
  without waiting for the server.
- **Local full-text search** (FTS5) for artists, albums and songs, with or without accents.
- **Albums, artists, genres, playlists and favorites**, with composers on album pages.
- **Genres:** see all albums with songs in a genre, or press Shuffle for a random mix of those songs.
- **Downloads:** save albums, playlists, single songs and your Favorites on this computer and
  play them without a connection. They are kept up to date with the server.
- **Offline browsing:** without a connection, you can still browse and search the library
  saved on this computer.
- **Playlist editing:** rename and delete your playlists, and remove or reorder their
  songs.

### Start page

- **Continue Listening:** pick up albums where you left off.
- **The Tuner:** browse your library by year, or press Play This Year for a random mix
  of that year's songs.
- **Play Random Songs:** 50 songs from your whole library, different every time.
- **Recently Added** albums, and albums with songs similar to what you last played.

### Playback

- **Gapless playback**, repeat (queue or song), optional ReplayGain normalization.
- **The queue comes back** after a restart, paused where you left it.
- **Lower quality**, about 1 MB per minute, for streaming or downloads. On metered connections
  streaming uses it by default; you can turn that off in Preferences. Seeking doesn't wait for
  the whole song if the server supports the `transcodeOffset` extension, as Navidrome does.
- **AudioMuse-AI through Navidrome:** similar songs, endless radio, album radio.
- **Scrobbling** and a live "now playing" status (OpenSubsonic, Navidrome 0.62+), both optional.

### GNOME integration

- **Search in GNOME** finds your artists, albums and songs, even while Vumi is closed. It is
  off by default: open GNOME Settings, choose Search and switch on Vumi.
- **Media controls** in GNOME Shell (MPRIS). Music can keep playing after the window is closed: turn it on in Preferences.
- **Light and dark style**, with colors taken from the album cover (optional).
- **Narrow and short windows:** down to 360 px wide, with a compact player bar.
- **Keyboard shortcuts:** Ctrl+? lists them all.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/album-narrow-dark.png">
    <img src="data/screenshots/album-narrow-light.png" alt="An album page in a narrow window" width="300">
  </picture>
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/start-narrow-dark.png">
    <img src="data/screenshots/start-narrow-light.png" alt="The Start page in a narrow window, with the compact player bar" width="300">
  </picture>
  <br>
  <sub>An album page and the Start page in a narrow window: the player becomes a bar at the bottom.</sub>
</p>

## Speed

Vumi is a native GTK 4 app written in Rust, with no web browser inside. Measured on a
library of 651 albums and 11,333 songs, from a Navidrome 0.66 server on the local network.

| Measurement | Vumi 0.8.2 |
|---|---|
| From launch to the library on screen (with a saved login) | 0.21 s (0.31 s on a cold start) |
| From first login to the albums on screen | 0.44 s |
| From first login to all 11,333 songs in the local library | 2.7 s |
| CPU while idle | 0.03% of one core |
| Memory while idle | About 140 MB (all of Vumi's processes, PSS) |
| From typing a phrase to search results | 0.14 s (0.1 s of that is the search field's typing delay) |
| CPU while music plays, window in the background | 0.75% of one core |
| CPU while music plays, album page on screen | 1.7% of one core |

Vumi 0.8.2, medians of 3 runs on a PC with an AMD Ryzen 7 9700X, in a test compositor at 120 Hz.
First login is timed from the last click, once Vumi has found the server.

## Install

Vumi is available as a Flatpak.

### From the bojanowski.me repository (recommended)

The repository is signed and shared with the author’s other apps. Updates come
with `flatpak update` or in GNOME Software; the GNOME runtime comes from Flathub.

```sh
flatpak install --user https://flatpak.bojanowski.me/io.github.tomaszbojanowski.Vumi.flatpakref
```

Or add the repository once and install from it:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak remote-add --user --if-not-exists bojanowski https://flatpak.bojanowski.me/bojanowski.flatpakrepo
flatpak install --user bojanowski io.github.tomaszbojanowski.Vumi
```

### From the release file

Download `vumi-X.Y.Z.flatpak` from the
[latest release on GitHub](https://github.com/TomaszBojanowski/vumi/releases/latest)
and install it with the command below. The GNOME runtime comes from Flathub. Vumi
won’t update itself if you install it this way; to update, download and install
the newer release.

```sh
flatpak install --user vumi-X.Y.Z.flatpak
```

### Server

You need a Navidrome server, or another server that speaks the Subsonic or
OpenSubsonic API. Vumi is developed with Navidrome and has been tested with these servers:

| Server | Version | What to enter as the password |
|---|---|---|
| Navidrome | 0.66.0 | Your password |
| Gonic | 0.23.0 | Your password |
| LMS (Lightweight Music Server) | 3.85.0 | The API key from the server’s Subsonic API settings |
| Ampache | 8.6.0 | Your Subsonic password; it is not the one for the website |
| Nextcloud Music | 3.3.1, on Nextcloud 35.0.4 | An API password from the Music settings; Vumi asks for it a second time, as an API key |

See [OpenSubsonic support](docs/opensubsonic.md) for what works differently on each of them.

**Self-signed certificates:** if your server uses a certificate you created yourself,
Vumi shows its fingerprint the first time you connect. Compare it with the one on the server:

```sh
openssl x509 -in /path/to/certificate.pem -noout -fingerprint -sha256
```

If they match, choose **Trust and Connect**. Vumi asks again if the certificate changes.

## Building

Vumi is built and run as a Flatpak. The `devel` branch lets a build from source
sit alongside a Vumi installed from the repository instead of replacing it:

```sh
flatpak-builder --user --install --install-deps-from=flathub --force-clean \
    --default-branch=devel flatpak-build io.github.tomaszbojanowski.Vumi.yml
flatpak run io.github.tomaszbojanowski.Vumi//devel
```

Once installed, the `devel` branch becomes the current one, so the app menu starts it.
To make the released version current again:

```sh
flatpak make-current --user io.github.tomaszbojanowski.Vumi master
```

## Architecture

- `subsonic/`: async Subsonic API client (tokio + reqwest), typed errors.
- `app/`: GTK 4/libadwaita GUI. The UI reads from a local SQLite database;
  a background sync keeps it up to date with the server.
- `cli/`: command-line test tool for the engine.

## Translations

The interface is translated with gettext; the files are in `po/`.
Polish is complete.

## How Vumi is made

Vumi is made with substantial help from AI.

## License

Vumi is free software, released under the GNU General Public License,
version 3 or later. See [LICENSE](LICENSE).
