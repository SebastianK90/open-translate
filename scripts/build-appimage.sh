#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Linux ]]; then
  echo 'AppImages müssen auf Linux gebaut werden.' >&2
  exit 1
fi
# Ubuntu 22.04 build packages are listed in .github/workflows/build.yml.
# Tauri's linuxdeploy scans existing AppDir ELF files and collects their native
# dependencies. Its GTK and GStreamer plugins supply WebKitGTK/media integration.
# https://github.com/linuxdeploy/linuxdeploy/blob/master/src/main.cpp
# https://v2.tauri.app/reference/config/#appimageconfig
command -v node >/dev/null
mkdir -p .tools
export APPIMAGE_EXTRACT_AND_RUN=1
export NO_STRIP=1
# These programs from GitHub pack the AppImage or, like AppRun and the runtime, become part of
# it. Tauri takes them from its cache, so fixed versions are put there and checked first. A new
# version needs its checksum here.
tools="${XDG_CACHE_HOME:-$HOME/.cache}/tauri"
fetch() {
  local file="$tools/$1"
  mkdir -p "$(dirname "$file")"
  echo "$2  $file" | sha256sum --check --status 2>/dev/null || curl -fsSL --retry 3 -o "$file" "https://github.com/$3"
  echo "$2  $file" | sha256sum --check --quiet
  chmod +x "$file"
}
fetch AppRun-x86_64 f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f \
  tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64
fetch linuxdeploy-07333c6-x86_64/linuxdeploy-07333c6-x86_64.AppImage \
  36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62 \
  tauri-apps/binary-releases/releases/download/linuxdeploy-07333c6/linuxdeploy-x86_64.AppImage
fetch linuxdeploy-plugin-appimage-x86_64/linuxdeploy-plugin-appimage.AppImage \
  992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3 \
  linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage
fetch runtime-x86_64 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
  AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
export LDAI_RUNTIME_FILE="$tools/runtime-x86_64"
# Only what playing an MP3 needs; all plugins together bring in FFmpeg with its video codecs,
# a third of the AppImage. WebKit streams MP3 only if there is a decoder for AAC (faad), too.
plugins=/usr/lib/$(uname -m)-linux-gnu/gstreamer-1.0
[[ -d "$plugins" ]] || plugins=/usr/lib/gstreamer-1.0
export GSTREAMER_PLUGINS_DIR="$PWD/.tools/gstreamer-plugins"
rm -rf -- "$GSTREAMER_PLUGINS_DIR"
mkdir -p "$GSTREAMER_PLUGINS_DIR"
for name in app audioconvert audioparsers audioresample autodetect coreelements faad id3demux mpg123 pbtypes playback pulseaudio typefindfunctions volume; do
  cp "$plugins/libgst$name.so" "$GSTREAMER_PLUGINS_DIR/"
done
node <<'NODE'
const fs = require('node:fs');
const {execFileSync, spawnSync} = require('node:child_process');
const files = {};
const debian = spawnSync('dpkg-query', ['--version']).status === 0;
const arch = !debian && spawnSync('pacman', ['--version']).status === 0;
if (!debian && !arch) throw new Error('Packaging requires dpkg-query or pacman.');
const languages = ['eng', 'deu', 'fra', 'ces', 'ita', 'jpn'];
const languagePackage = lang => (debian ? 'tesseract-ocr-' : 'tesseract-data-') + lang;
const packageFiles = pkg => execFileSync(debian ? 'dpkg-query' : 'pacman',
  debian ? ['-L', pkg] : ['-Qlq', pkg], {encoding: 'utf8'}).split('\n');
// The program of the package: the first one in PATH can be a wrapper that runs another one.
const binary = packageFiles(debian ? 'tesseract-ocr' : 'tesseract').find(p => p.endsWith('/bin/tesseract'));
if (!binary) throw new Error('Missing tesseract.');
files['/usr/bin/tesseract'] = fs.realpathSync(binary);
for (const lang of languages) {
  const candidates = packageFiles(languagePackage(lang))
    .filter(p => p.endsWith('/' + lang + '.traineddata') && fs.existsSync(p));
  if (candidates.length !== 1) throw new Error('Missing/ambiguous traineddata for ' + lang);
  files['/usr/share/open-translate/tessdata/' + lang + '.traineddata'] = candidates[0];
}
for (const pkg of [debian ? 'tesseract-ocr' : 'tesseract', ...languages.map(languagePackage)]) {
  const license = '/usr/share/doc/' + pkg + '/copyright';
  if (fs.existsSync(license)) files['/usr/share/doc/open-translate/ocr/' + pkg + '-copyright'] = license;
  for (const notice of packageFiles(pkg).filter(p => p.startsWith('/usr/share/licenses/') && fs.existsSync(p) && fs.statSync(p).isFile())) {
    files['/usr/share/doc/open-translate/ocr/' + pkg + '-' + require('node:path').basename(notice)] = notice;
  }
}
for (const pkg of ['base', 'good', 'bad'].map(set => 'gstreamer1.0-plugins-' + set)) {
  const license = '/usr/share/doc/' + pkg + '/copyright';
  if (fs.existsSync(license)) files['/usr/share/doc/open-translate/media/' + pkg + '-copyright'] = license;
}
for (const name of ['DejaVuSans.ttf', 'DejaVuSans-Bold.ttf', 'DejaVuSans-Oblique.ttf', 'DejaVuSans-BoldOblique.ttf']) {
  const font = (debian ? '/usr/share/fonts/truetype/dejavu/' : '/usr/share/fonts/TTF/') + name;
  if (!fs.existsSync(font)) throw new Error('Missing PDF font: ' + font);
  files['/usr/share/fonts/truetype/dejavu/' + name] = font;
}
files['/usr/share/doc/open-translate/fonts/copyright'] = debian
  ? '/usr/share/doc/fonts-dejavu-core/copyright' : '/usr/share/licenses/ttf-dejavu/LICENSE';
fs.writeFileSync('.tools/appimage-ocr.conf.json', JSON.stringify({bundle: {linux: {appimage: {files}}}}, null, 2));
NODE
cargo tauri build --bundles appimage --config .tools/appimage-ocr.conf.json -- --locked
# A Tauri version that looks for its tools under other names would have fetched them unchecked.
for tool in AppRun-x86_64 linuxdeploy-07333c6-x86_64.AppImage linuxdeploy-plugin-appimage.AppImage; do
  test -f "target/release/bundle/appimage/tools/$tool"
done

# Test actual packaged files; extraction is verification, users get one AppImage.
verify_dir="$(mktemp -d "$PWD/.tools/appimage-check.XXXXXX")"
trap 'rm -rf -- "$verify_dir"' EXIT
mapfile -t images < <(find "$PWD/target/release/bundle/appimage" -maxdepth 1 -name '*.AppImage' -type f)
if [[ "${#images[@]}" -ne 1 ]]; then
  echo 'Exactly one AppImage is required; clean old bundle outputs first.' >&2
  exit 1
fi
# Pack again with larger blocks and the highest level, which saves another 7 MB. The Tauri
# packager has no setting for that, so this calls the tool that it brings along.
mkdir "$verify_dir/packer"
(cd "$verify_dir/packer" && "$tools/linuxdeploy-plugin-appimage-x86_64/linuxdeploy-plugin-appimage.AppImage" --appimage-extract >/dev/null)
ARCH=x86_64 "$verify_dir/packer/squashfs-root/appimagetool-prefix/AppRun" --runtime-file "$LDAI_RUNTIME_FILE" \
  --mksquashfs-opt=-b --mksquashfs-opt=1M --mksquashfs-opt=-Xcompression-level --mksquashfs-opt=22 "${images[0]%/*}"/*.AppDir "${images[0]}"
(cd "$verify_dir" && "${images[0]}" --appimage-extract >/dev/null)
appdir="$verify_dir/squashfs-root"
bin="$appdir/usr/bin"
tessdata="$appdir/usr/share/open-translate/tessdata"
# linuxdeploy rewrites RPATH, so checks do not use host LD_LIBRARY_PATH.
env -u APPDIR -u LD_LIBRARY_PATH "$bin/open-translate" --verify-pdf-engine
env -u APPDIR -u LD_LIBRARY_PATH "$bin/open-translate" --verify-pdf-worker
env -u APPDIR -u LD_LIBRARY_PATH "$bin/tesseract" --version
# It has to read pictures on a system without Tesseract, so its library is in the package.
compgen -G "$appdir/usr/lib/libtesseract.so*" >/dev/null
for lang in eng deu fra ces ita jpn; do test -s "$tessdata/$lang.traineddata"; done
for font in DejaVuSans.ttf DejaVuSans-Bold.ttf DejaVuSans-Oblique.ttf DejaVuSans-BoldOblique.ttf; do test -s "$appdir/usr/share/fonts/truetype/dejavu/$font"; done
# Every model has to load, and the packaged program has to read a picture as the app does.
packed_ocr() {
  env -u APPDIR -u LD_LIBRARY_PATH OMP_THREAD_LIMIT=1 "$bin/tesseract" --tessdata-dir "$tessdata" stdin stdout -l "$1" < tests/fixtures/ocr-german.png
}
for lang in eng deu fra ces ita jpn; do packed_ocr "$lang" >/dev/null; done
text="$(packed_ocr eng+deu+fra+ces+ita+jpn)"
if [[ "$text" != *'Schöne Grüße aus Köln'* ]]; then
  printf 'The packaged text recognition read this instead of the test picture:\n%s\n' "$text" >&2
  exit 1
fi
for executable in "$bin/open-translate" "$bin/tesseract"; do
  if env -u LD_LIBRARY_PATH ldd "$executable" | grep -q 'not found'; then
    echo "Missing bundled native dependency: $executable" >&2
    exit 1
  fi
done
cc scripts/speech-package-check.c -o "$bin/open-translate" $(pkg-config --cflags --libs webkit2gtk-4.1) -Wl,-rpath,'$ORIGIN/../lib'
APPDIR="$appdir" xvfb-run -a "$appdir/AppRun"
printf 'Verified AppImage: %s\n' "${images[0]}"
