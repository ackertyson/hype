#!/bin/sh
# Render an SVG to a PNG that exactly fills a screen: scale to cover the target
# size, rendering the vectors at the final resolution, then center-crop the
# overflow (at most a few pixels when the aspect ratios nearly match).
#
# Usage: build/wallpaper.sh IN.svg WIDTHxHEIGHT [OUT.png]
# OUT defaults to IN with .png.
# Needs rsvg-convert (librsvg) and magick (ImageMagick).
set -eu

[ $# -ge 2 ] && [ $# -le 3 ] || {
	echo "usage: $0 IN.svg WIDTHxHEIGHT [OUT.png]" >&2
	exit 2
}
in=$1
size=$2
out=${3:-${in%.svg}.png}
w=${size%x*}
h=${size#*x}

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

# Fit the width; if that leaves the height short, fit the height instead.
rsvg-convert -a -w "$w" "$in" >"$tmp"
if [ "$(magick identify -format %h "$tmp")" -lt "$h" ]; then
	rsvg-convert -a -h "$h" "$in" >"$tmp"
fi
magick "$tmp" -gravity center -crop "${size}+0+0" +repage "$out"
magick identify "$out"
