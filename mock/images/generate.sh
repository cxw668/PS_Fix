#!/usr/bin/env bash
# 生成用于 davinci 多图层导入本地调试的 mock 图片。
# 每张图不同尺寸/颜色，模拟平台返回的多张生成图像。
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

ffmpeg -y -f lavfi -i color=c=red:s=200x150:d=1 -frames:v 1 davinci_import_01_red_200x150.png -loglevel error
ffmpeg -y -f lavfi -i color=c=green:s=300x200:d=1 -frames:v 1 davinci_import_02_green_300x200.png -loglevel error
ffmpeg -y -f lavfi -i color=c=blue:s=400x300:d=1 -frames:v 1 davinci_import_03_blue_400x300.png -loglevel error
ffmpeg -y -f lavfi -i color=c=yellow:s=250x250:d=1 -frames:v 1 davinci_import_04_yellow_250x250.png -loglevel error

echo "generated mock images in $DIR"
ls -lah "$DIR"/*.png
