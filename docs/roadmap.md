# Roadmap

What is missing, roughly in the order it would be missed. Nothing here is
started unless it says so.

## Watching

- Subtitles: the ones beside a film and inside a file, as WebVTT.
- The next episode, offered at the end of one and on the first page.
- Seeking in converted video without starting a new stream (HLS), and a choice
  of quality for use away from home.
- Choosing the audio track.
- Several versions of one film, and films in several parts.
- Video in the desktop app with libmpv or the like, and in the Android app with
  Media3. The system's web view plays it now, and on Linux that needs
  GStreamer's plugins.

## Listening

- Playlists and favourites.
- DSD, WavPack and Monkey's Audio; HE-AAC in full; AAC without gaps.
- Packed 24-bit output on ALSA (see [audio.md](audio.md)), and exclusive output
  on Windows and macOS.
- Measuring loudness for files without ReplayGain tags.
- Sleep timer and speed, for podcasts and audiobooks.
- Media keys on the desktop (MPRIS).

## The library

- Correcting a wrong match by hand, and choosing artwork.
- Reading Jellyfin's and Kodi's `.nfo` files.
- Sorting and filtering a library.
- Artwork in the size the screen needs.
- Downloading podcast episodes to the server on a schedule.
- Watching the disk for changes, rather than scanning on a timer.

## The server

- A limit on failed sign-ins. Until then, keep it off the open internet.
- Which libraries a person sees.
- Signing in through something else (OpenID Connect).

## The apps

- Keeping files on the phone, to play without a connection.
- Trying the Android app on real phones, then signed releases.
- Android 17's permission for the local network, after which the app can target it.
- Certificates from a private authority, for music on Android.
- Android TV.

## ruix

- The package recipe and the service in a ruix channel: see [ruix.md](ruix.md).
