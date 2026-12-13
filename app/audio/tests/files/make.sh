#!/usr/bin/env bash
# Make the encoded files the tests decode. They are committed, so this is only
# needed to add one. Wants python3 and ffmpeg.
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d -p "${XDG_CACHE_HOME:-$HOME/.cache}")
trap 'rm -r "$work"' EXIT

# The same noise as `noise()` in tests/playback.rs: every bit of depth is used.
python3 - "$work" <<'PY'
import sys, wave
for bits, rate in ((16, 44100), (24, 96000)):
    with wave.open(f"{sys.argv[1]}/{bits}.wav", "wb") as out:
        out.setnchannels(2); out.setsampwidth(bits // 8); out.setframerate(rate)
        data = bytearray()
        for n in range(20000 * 2):
            word = ((n + 1) * 2654435761) & 0xffffffff
            data += (word >> (32 - bits)).to_bytes(bits // 8, "little")
        out.writeframes(bytes(data))
PY
run() { ffmpeg -v error -y "$@"; }
run -i "$work/16.wav" noise-16-44.flac
run -i "$work/24.wav" -sample_fmt s32 -bits_per_raw_sample 24 noise-24-96.flac
run -i "$work/24.wav" -c:a alac -sample_fmt s32p noise-24-96.m4a

# A tone that goes silent for its second half, to find the place by ear.
tone="aevalsrc=0.5*sin(2*PI*1000*t)*lt(t\,1):d=2:s=48000:c=stereo"
run -f lavfi -i "$tone" -c:a libopus -b:a 64k tone.opus
run -f lavfi -i "$tone" -c:a libmp3lame -b:a 64k tone.mp3
run -f lavfi -i "$tone" -c:a libvorbis -q:a 2 tone.ogg
run -f lavfi -i "$tone" -c:a aac -b:a 64k tone.m4a
