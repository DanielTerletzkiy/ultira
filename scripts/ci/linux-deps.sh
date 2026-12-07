#!/usr/bin/env bash
# System libraries GPUI needs to build and run on Linux (X11 + Wayland, Vulkan, fonts, audio).
set -euo pipefail
apt-get update
apt-get install -y --no-install-recommends \
  pkg-config libssl-dev libfontconfig-dev libfreetype-dev libasound2-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev \
  libx11-dev libx11-xcb-dev libxcb1-dev libzstd-dev \
  libdbus-1-dev librsvg2-bin file
