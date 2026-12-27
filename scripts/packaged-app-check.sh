#!/usr/bin/env bash
# Uses the AppImage on a fresh Linux system, which has only what every desktop has: no
# Tesseract, no WebKitGTK and no GTK. Needs Docker, WebKitWebDriver, Xvfb and port 443.
# scripts/packaged-app-check.sh <AppImage> <container image>
set -euo pipefail
appimage="$(realpath "$1")"
image="$2"
name="packaged-app-check-$$"
work="$(mktemp -d)"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

case "$image" in
  archlinux*) install='pacman -Syu --noconfirm --needed dbus expat fontconfig freetype2 fribidi harfbuzz libdrm libglvnd libx11 libxcb mesa shared-mime-info ttf-dejavu wayland' ;;
  *) install='apt-get update && apt-get install -y --no-install-recommends dbus fonts-dejavu-core libcom-err2 libegl1 libfontconfig1 libfribidi0 libgbm1 libgl1 libgpg-error0 libharfbuzz0b libwayland-client0 libx11-6 libx11-xcb1 shared-mime-info' ;;
esac
docker build --quiet --tag "$name" - <<EOF
FROM $image
RUN $install && useradd --create-home someone
USER someone
EOF

chmod a+rx "$appimage"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -config scripts/packaged-app-check.cnf \
  -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
# WebKitWebDriver starts this and tells it in the environment where it listens.
cat > "$work/app" <<EOF
#!/bin/sh
exec docker run --rm --init --name "$name" --network host --ipc host \
  --add-host oneshot-free.www.deepl.com:127.0.0.1 \
  --env DISPLAY --env WEBKIT_INSPECTOR_SERVER --env TAURI_WEBVIEW_AUTOMATION=true \
  --env SSL_CERT_FILE=/cert.pem --env APPIMAGE_EXTRACT_AND_RUN=1 --env LANG=C.UTF-8 \
  --volume /tmp/.X11-unix:/tmp/.X11-unix --volume "$PWD/tests:$PWD/tests:ro" \
  --volume "$work/cert.pem:/cert.pem:ro" --volume "$appimage:/Open-Translate.AppImage:ro" \
  "$name" dbus-run-session /Open-Translate.AppImage > "$work/app.log" 2>&1
EOF
chmod +x "$work/app"
if ! xvfb-run -a -s '-screen 0 1200x920x24 -ac' node scripts/packaged-app-check.mjs WebKitWebDriver "$work/app" "$work"; then
  tail -30 "$work/app.log"
  exit 1
fi
