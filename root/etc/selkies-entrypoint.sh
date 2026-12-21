#!/bin/bash
# Selkies backend entrypoint for weixin-runtime:
# Binds Selkies strictly to loopback (127.0.0.1) so weixin-gateway fronts all external traffic
# (Web UI Basic Auth, /mcp Bearer Auth, /skill public doc, HTTP/HTTPS).
set -e

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp/runtime-ubuntu}"

[ -f "${XDG_RUNTIME_DIR}/container-env" ] && . "${XDG_RUNTIME_DIR}/container-env"

if [ -n "${LD_PRELOAD:-}" ]; then
  kept=""
  rest="${LD_PRELOAD}"
  while [ -n "${rest}" ]; do
    entry="${rest%%:*}"
    case "${rest}" in *:*) rest="${rest#*:}" ;; *) rest="" ;; esac
    case "${entry}" in
      "${SELKIES_INTERPOSER:-$}"|"${SELKIES_WEBCAM_INTERPOSER:-$}"|"${FAKE_UDEV_LIB:-$}") continue ;;
    esac
    kept="${kept:+${kept}:}${entry}"
  done
  export LD_PRELOAD="${kept}"
fi

wayland="${SELKIES_WAYLAND-${PIXELFLUX_WAYLAND-}}"
wayland="${wayland%%|*}"
wayland="${wayland#"${wayland%%[![:space:]]*}"}"
wayland="${wayland%"${wayland##*[![:space:]]}"}"
wayland="${wayland,,}"

selkies="selkies"
if [ "${wayland}" != "true" ] && [ "${wayland}" != "1" ]; then
  export DISPLAY="${DISPLAY:-:20}"
  echo 'Waiting for X Socket'
  until [ -S "/tmp/.X11-unix/X${DISPLAY#*:}" ]; do sleep 0.5; done
  echo 'X Server is ready'
  size="$("${selkies}" manual-size "$@" 2>/dev/null)" || size=""
  size="${size:-${DISPLAY_SIZEW:-1920}x${DISPLAY_SIZEH:-1080}}"
  if [ "$(xdpyinfo 2>/dev/null | awk '/dimensions:/ {print $2; exit}')" != "${size}" ]; then
    "${selkies}" resize "${size}"
  fi
fi

extra_args=()
if [ -n "${SELKIES_EXTRA_ARGS:-}" ]; then
  # shellcheck disable=SC2206
  extra_args=(${SELKIES_EXTRA_ARGS})
fi

# Bind to loopback only; weixin-gateway handles external HTTP/HTTPS, Basic Auth, /mcp, and /skill.
# Selkies reads SELKIES_FRAMERATE, SELKIES_VIDEO_BITRATE, SELKIES_MANUAL_WIDTH/HEIGHT, etc. directly from env.
exec "${selkies}" --addr=127.0.0.1 --port="${SELKIES_INTERNAL_PORT:-18080}" --https-port=0 --enable-basic-auth=false "${extra_args[@]}" "$@"
