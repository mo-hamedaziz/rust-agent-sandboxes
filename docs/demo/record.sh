#!/usr/bin/env bash
# Records the demo (task demo:record): the terminal part with VHS (demo.tape), the browser part with
# Playwright (ui-demo.py, through agent-cli ui), joined by ffmpeg into demo.mp4 and demo.gif.
# Needs the cluster up (task up), vhs, ffmpeg, and the Playwright venv (task ui:browser).
set -euo pipefail
VENV=${UI_TEST_VENV:-$HOME/.cache/rust-agent-sandboxes/ui-test-venv}
B=docs/demo/.build
rm -rf "$B" && mkdir -p "$B"

vhs docs/demo/demo.tape                        # -> $B/terminal.mp4
"$VENV/bin/python" docs/demo/ui-demo.py "$B"   # -> $B/ui.webm

# One video: both parts at the same size and frame rate.
ffmpeg -v error -y -i "$B/terminal.mp4" -i "$B/ui.webm" -filter_complex \
  "[0:v]fps=25,scale=1400:860,setsar=1[a];[1:v]fps=25,scale=1400:860,setsar=1[b];[a][b]concat=n=2:v=1:a=0[v]" \
  -map "[v]" -c:v libx264 -pix_fmt yuv420p -crf 30 -movflags +faststart docs/demo/demo.mp4
# The GIF for the README: smaller and at 10 frames per second, one shared palette.
ffmpeg -v error -y -i docs/demo/demo.mp4 -vf \
  "fps=10,scale=1120:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=96:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" \
  docs/demo/demo.gif
rm -rf "$B"
d=$(ffprobe -v error -show_entries format=duration -of csv=p=0 docs/demo/demo.mp4)
echo "docs/demo/demo.mp4 ($(du -h docs/demo/demo.mp4 | cut -f1)) and demo.gif ($(du -h docs/demo/demo.gif | cut -f1)), ${d%.*} s"
