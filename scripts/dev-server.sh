#!/bin/sh
# Run the server on ./dev-media (see dev-media.sh) with its state in ./data.
# Sign in as "admin" with the password "dev password". Extra arguments are passed on.
set -eu
cd "$(dirname "$0")/.."
mkdir -p data
[ -e data/admin.password ] || (umask 077 && echo "dev password" >data/admin.password)
web=crates/web/dist
[ -e "$web/index.html" ] && set -- --web "$web" "$@"
command -v ffmpeg >/dev/null && set -- --ffmpeg ffmpeg "$@"
exec cargo run -p selah-server -- --data data --admin-password-file data/admin.password \
    --library "movies=dev-media/Movies" --library "shows=dev-media/Shows" --library "music=dev-media/Music" \
    --library "home_videos=dev-media/Home Videos" --library "podcasts=dev-media/Podcasts" \
    --library "audiobooks=dev-media/Audiobooks" "$@"
