<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-white.png">
    <img src="docs/logo-black.png" width="96" alt="Starlite">
  </picture>
</p>

<h1 align="center">Starlite</h1>

<p align="center">
  A music player for your own music, your Navidrome or Jellyfin server, and YouTube.<br>
  <a href="https://github.com/Turtlemaxx/Starlite/releases/latest"><b>Download for Windows</b></a> · <a href="#linux"><b>Linux</b></a>
</p>

<p align="center">
  <img src="docs/screenshots/hub.png" width="820" alt="The Hub: listening statistics and your server's playlists">
</p>

<table>
  <tr>
    <td><img src="docs/screenshots/fullscreen.png" alt="Full screen Now Playing"></td>
    <td><img src="docs/screenshots/artist.png" alt="An artist's songs on the CD shelf"></td>
  </tr>
  <tr>
    <td align="center">Full screen, coloured by the cover</td>
    <td align="center">An artist's songs, as a CD shelf</td>
  </tr>
</table>

## Features

- **Hub:** your listening statistics (minutes, plays, artists, streak, top artists, a bar per day), Most Played, Recently Played and your server's playlists. Counted on your PC, or from Last.fm. Arrange it in Settings → Hub.
- **Your music:** local files with their tags and covers, Liked Music, your own playlists (also from `.m3u`), and **Navidrome** or **Jellyfin** playlists. Click any artist to see all their songs.
- **CD shelf:** playlists as CD cases; hover one and the disc slides out and plays its chorus.
- **Full screen** with lyrics from [lrclib.net](https://lrclib.net), lit up word by word.
- **Sound:** gapless or crossfade, a 10-band equalizer, effects (bass, clarity, surround, reverb…), speed, and the **audio output** right in the player bar.
- **Keys:** space plays and pauses; your keyboard's media keys work even when Starlite isn't in front.
- **Mini player** at the screen's edge while you're in another app.
- **Looks:** Dark, Light, Cherry Blossom, Stars, Bubbles or your own colours, picture and CSS, in Simple, Glass or Liquid glass. Save looks and switch with one click.
- **YouTube Music (Explore):** built-in pure-Rust YouTube Music discovery, live search with a Top Result showcase & hover music-video previews, mood/genre vibes, charts, artist/album/playlist pages, radio queues, and direct audio streaming through Starlite's own equalizer, effects, gapless & crossfade engine — no API key or embedded browser required.
- **Full-metadata downloads:** click the download button on any YouTube song (on hover, in the player bar, or in Full screen) to save it with embedded title, artist, album and cover art straight into Downloaded Music, Liked Music, a local playlist, or a Navidrome playlist. Auto-convert downloads to **MP3**, **FLAC**, **WAV**, or any custom format under Settings → YouTube.
- **Performance mode:** toggle under Settings → General to cut GPU and CPU usage on older PCs while keeping the same look.
- **Discord** status, **Last.fm** scrobbling, and updates with one click.

<p align="center"><img src="docs/screenshots/settings-hub.png" width="720" alt="Settings → Hub"></p>

## Install

### Windows

Download `Starlite-Setup-x.y.z.exe` from [Releases](https://github.com/Turtlemaxx/Starlite/releases/latest) and run it (no admin rights needed). Or unzip the `.zip` anywhere and run `Starlite.exe`. Needs 64-bit Windows 10 or 11.

### Linux

```
curl -fsSL https://raw.githubusercontent.com/Turtlemaxx/Starlite/main/install.sh | bash
```

Ubuntu/Debian, Fedora, Arch and openSUSE; x86_64 with glibc 2.35 or newer. Remove it with `... | bash -s -- --uninstall`.

## Setup

- **Your files:** put them in the `Downloaded songs` folder next to the app (Linux: `~/Music/Starlite`).
- **Navidrome / Jellyfin:** asked for on the first start, later Settings → Navidrome / Jellyfin. Only a login token is saved.
- **Last.fm:** paste your API key and shared secret in Settings → Last.fm and press Connect. Scrobbling works with any existing key; new keys, and the Hub's Last.fm statistics, need [Last.fm Pro](https://support.last.fm/t/api-keys-will-require-pro-from-1st-december/121030).
- **YouTube:** works out of the box with no API key. Optionally sign in with your YouTube account in Settings → YouTube (TV device-code flow) to browse your own YouTube playlists, or disable YouTube Explore completely.
- **Discord:** create an application named "Starlite" in the [Developer Portal](https://discord.com/developers/applications) and paste its Application ID in Settings → Discord.

Settings and playlists are kept in `%APPDATA%\Starlite` (Linux: `~/.local/share/Starlite`).
