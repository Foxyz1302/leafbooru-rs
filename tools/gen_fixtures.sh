#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$root/fixtures"
ffmpeg -y -loglevel error \
  -f lavfi -i "testsrc2=size=640x360:rate=24" \
  -t 3 -c:v libx264 -pix_fmt yuv420p -movflags +faststart \
  "$root/fixtures/clip.mp4"
echo "wrote $root/fixtures/clip.mp4"
