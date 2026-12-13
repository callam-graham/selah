# How to lay out a library

selah uses the same layout as [Jellyfin](https://jellyfin.org/docs/general/server/media/movies):
files are identified by their names and folders. It never writes to a library,
so the directories can be read-only.

Each library has one kind and one directory:

```sh
selah-server --library movies=/srv/media/Movies --library "movies:Kids' Films=/srv/media/Kids" ...
```

Other disks may be mounted, or linked to, inside it. While one is away its items
stay, and the settings page offers to forget it.

In any name, `[tmdbid-438631]`, `[imdbid-tt1160419]`, `[tvdbid-79126]` or `[tvmazeid-179]`
says exactly which work is meant, for when the title and year are not enough.

## Films (`movies`)

```
Movies/
  Alien (1979)/
    Alien (1979).mkv
    poster.jpg                 optional: also folder, cover
    backdrop.jpg               optional: also fanart, background
    trailers/                  ignored, like extras, featurettes, behind the scenes...
  Solaris (1972).mp4           a file by itself is fine too
```

Give the year: it is what tells `Dune (1984)` from `Dune (2021)`. If there are
several versions of a film, the largest file is used and the settings page
lists the others.

## Shows (`shows`)

```
Shows/
  The Wire (2002)/
    Season 01/
      The Wire S01E01 - The Target.mkv
      The Wire 1x02.mkv        also understood
      03 - The Buys.mkv        also, inside a season's folder
    Specials/                  season 0
```

## Music (`music`)

```
Music/
  Miles Davis/
    Kind of Blue (1959)/
      01 - So What.flac
      cover.jpg
    Bitches Brew (1970)/
      CD1/01 - Pharaoh's Dance.flac
      CD2/01 - Spanish Key.flac
```

Tags come first, and the names fill in what they lack. Set the *album artist*
on compilations. ReplayGain tags are read.

## Home videos (`home_videos`)

Any folders. A date at the start of a name is used: `2024-07-01 - Canoe trip.mp4`.

## Podcasts (`podcasts`)

```
Podcasts/
  In Our Time/
    2024-02-01 - Hypatia.mp3
```

An administrator can also subscribe to feeds in the settings. Those episodes
are streamed from the publisher through the server, and not stored.

## Audiobooks (`audiobooks`)

```
Audiobooks/
  Iain M. Banks/
    Excession (1996).m4b                      one file, with chapters
  Ursula K. Le Guin/
    The Dispossessed (1974)/                  several files
      01 - Anarres.mp3
      02 - Urras.mp3
```

## Formats

| | Recognised | Described in full |
|---|---|---|
| Video | mkv, mp4, m4v, webm, mov, avi, ts, m2ts, mpg, wmv, flv, ogv, 3gp | Matroska, WebM, MP4, MOV, Ogg |
| Audio | flac, alac, wav, aiff, caf, mp3, m4a, m4b, aac, ogg, opus, mka, ape, wv, dsf, wma | all but wma |

A file that is recognised but not described still plays, if the client can
play it or the server has ffmpeg, but its length and codecs are not known.
