#!/bin/sh
# Generate a small library of every kind in ./dev-media, to develop against.
# The clips are synthetic, but the names are of real works so that metadata
# lookups can be tried. Needs ffmpeg with libx264, libx265, libopus and libmp3lame.
set -eu
cd "$(dirname "$0")/.."
out=dev-media
ff() { ffmpeg -hide_banner -loglevel error -nostdin -n "$@"; }
video() { # seconds, frequency, output and codec options
    secs=$1 freq=$2 file=$3
    shift 3
    mkdir -p "$(dirname "$file")"
    [ -e "$file" ] || ff -f lavfi -i "testsrc2=size=1280x720:rate=24:duration=$secs" \
        -f lavfi -i "sine=frequency=$freq:duration=$secs" -pix_fmt yuv420p -shortest "$@" "$file"
}
audio() { # seconds, frequency, output and codec options
    secs=$1 freq=$2 file=$3
    shift 3
    mkdir -p "$(dirname "$file")"
    [ -e "$file" ] || ff -f lavfi -i "sine=frequency=$freq:duration=$secs:sample_rate=96000" -ac 2 "$@" "$file"
}

video 60 220 "$out/Movies/Metropolis (1927)/Metropolis (1927).mp4" -c:v libx264 -c:a aac
video 60 330 "$out/Movies/Nosferatu (1922)/Nosferatu (1922).mkv" -c:v libx264 -c:a ac3
video 60 440 "$out/Movies/The General (1926).mkv" -c:v libx265 -x265-params log-level=none -c:a libopus

for s in 1 2; do
    for e in 1 2 3; do
        video 30 "$((200 * s + 50 * e))" "$out/Shows/The Wire (2002)/Season 0$s/The Wire S0${s}E0$e.mp4" -c:v libx264 -c:a aac
    done
done

n=0
for title in "So What" "Freddie Freeloader" "Blue in Green"; do
    n=$((n + 1))
    audio 20 "$((220 * n))" "$out/Music/Miles Davis/Kind of Blue (1959)/0$n - $title.flac" \
        -ar 96000 -sample_fmt s32 -bits_per_raw_sample 24 \
        -metadata title="$title" -metadata artist="Miles Davis" -metadata album_artist="Miles Davis" \
        -metadata album="Kind of Blue" -metadata track="$n/3" -metadata date=1959 -metadata genre=Jazz \
        -metadata REPLAYGAIN_TRACK_GAIN="-3.20 dB" -metadata REPLAYGAIN_TRACK_PEAK="0.5" \
        -metadata REPLAYGAIN_ALBUM_GAIN="-3.50 dB" -metadata REPLAYGAIN_ALBUM_PEAK="0.5"
done
n=0
for title in "Airbag" "Paranoid Android"; do
    n=$((n + 1))
    audio 20 "$((300 * n))" "$out/Music/Radiohead/OK Computer (1997)/0$n - $title.mp3" -ar 44100 -b:a 320k
done

video 20 500 "$out/Home Videos/2024/2024-07-01 - Canoe trip.mp4" -c:v libx264 -c:a aac
audio 120 180 "$out/Podcasts/In Our Time/2024-02-01 - Hypatia.mp3" -ar 44100 -b:a 128k
audio 120 160 "$out/Podcasts/In Our Time/2024-02-08 - The Nibelungenlied.opus" -ar 48000 -c:a libopus

audio 90 140 "$out/Audiobooks/Mary Shelley/Frankenstein (1818)/01 - Letters.mp3" -ar 44100 -b:a 64k
audio 90 150 "$out/Audiobooks/Mary Shelley/Frankenstein (1818)/02 - Chapter 1.mp3" -ar 44100 -b:a 64k
book="$out/Audiobooks/H. G. Wells/The Time Machine (1895).m4b"
if [ ! -e "$book" ]; then
    mkdir -p "$(dirname "$book")"
    printf ';FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=60000\ntitle=The Inventor\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=60000\nEND=120000\ntitle=The Machine\n' >"$out/chapters.txt"
    ff -f lavfi -i "sine=frequency=170:duration=120" -i "$out/chapters.txt" -map_metadata 1 -map 0:a -c:a aac -f mp4 "$book"
    rm "$out/chapters.txt"
fi
echo "Wrote $out"
