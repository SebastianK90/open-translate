#!/usr/bin/env bash
# Uses the AppImage on a fresh Linux system, which has only what every desktop has: no
# Tesseract, no WebKitGTK and no GTK. First in an X11 session, then in a Wayland session.
# Needs Docker, WebKitWebDriver, port 443, Python with GObject, Xvfb, openbox, xdotool,
# xclip, sway and wl-clipboard.
# scripts/packaged-app-check.sh <AppImage> <container image>
set -euo pipefail
appimage="$(realpath "$1")"
image="$2"
tag="packaged-app-check-$$"
work="$(mktemp -d)"
stop() { docker ps --quiet --filter ancestor="$tag" | xargs --no-run-if-empty docker rm -f >/dev/null 2>&1 || true; }
trap 'stop; kill $(jobs -p) 2>/dev/null || true; rm -rf "$work"' EXIT

case "$image" in
  archlinux*) install='pacman -Syu --noconfirm --needed dbus expat fontconfig freetype2 fribidi harfbuzz libdrm libglvnd libx11 libxcb mesa shared-mime-info ttf-dejavu wayland xkeyboard-config' ;;
  *) install='apt-get update && apt-get install -y --no-install-recommends dbus fonts-dejavu-core libcom-err2 libegl1 libfontconfig1 libfribidi0 libgbm1 libgl1 libgles2 libgpg-error0 libharfbuzz0b libwayland-client0 libx11-6 libx11-xcb1 shared-mime-info xkb-data' ;;
esac
docker build --quiet --tag "$tag" - <<EOF
FROM $image
RUN $install && useradd --create-home --non-unique --uid $(id -u) someone
USER someone
EOF

chmod a+rx "$appimage"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -config scripts/packaged-app-check.cnf \
  -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
export DBUS_SESSION_BUS_ADDRESS="unix:path=$work/bus" XDG_RUNTIME_DIR="$work/run"
mkdir -m 700 "$XDG_RUNTIME_DIR"
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork --nopidfile &
# WebKitWebDriver starts this and tells it in the environment where it listens. The bus only
# talks to its own user, so the one in the container has the same number, and Docker's AppArmor
# profile would keep the app away from it.
cat > "$work/app" <<EOF
#!/bin/sh
exec docker run --rm --init --network host --ipc host --security-opt apparmor=unconfined \\
  --add-host oneshot-free.www.deepl.com:127.0.0.1 \\
  --env DISPLAY --env WAYLAND_DISPLAY --env XDG_RUNTIME_DIR --env DBUS_SESSION_BUS_ADDRESS \\
  --env WEBKIT_INSPECTOR_SERVER --env TAURI_WEBVIEW_AUTOMATION=true \\
  --env SSL_CERT_FILE="$work/cert.pem" --env APPIMAGE_EXTRACT_AND_RUN=1 --env LANG=C.UTF-8 --env LANGUAGE=de \\
  --volume /tmp/.X11-unix:/tmp/.X11-unix --volume "$work:$work" \\
  --volume "$PWD/tests:$PWD/tests:ro" --volume "$appimage:/Open-Translate.AppImage:ro" \\
  "$tag" /Open-Translate.AppImage > "$work/app.log" 2>&1
EOF
chmod +x "$work/app"
check() {
  echo "== $1"
  shift
  "$@" node scripts/packaged-app-check.mjs WebKitWebDriver "$work/app" "$work" || { tail -n 30 "$work"/*.log; exit 1; }
  stop
}

check X11 env -u WAYLAND_DISPLAY xvfb-run -a -s '-screen 0 1200x920x24 -ac' sh -c 'openbox & exec "$@"' sh

echo '== X11 without a session bus'
export app="$work/app"
DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent xvfb-run -a -s '-screen 0 1200x920x24 -ac' sh -c '
  "$app" & for _ in $(seq 60); do sleep 0.5; xdotool search --onlyvisible --name "^Open Translate$" >/dev/null 2>&1 && exit; done; exit 1
' || { tail -n 30 "$work/app.log"; exit 1; }
echo 'The main window is there.'
stop

printf 'xwayland disable\nfor_window [app_id=".*"] floating enable\n' > "$work/sway.conf"
WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 sway --config "$work/sway.conf" 2> "$work/sway.log" &
for _ in $(seq 50); do [[ -S "$XDG_RUNTIME_DIR/wayland-1" ]] && break; sleep 0.2; done
check Wayland env -u DISPLAY WAYLAND_DISPLAY=wayland-1
