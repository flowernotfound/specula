#!/bin/sh
# Installs the latest Specula.app into /Applications (or SPECULA_INSTALL_DIR).
set -eu

install_dir="${SPECULA_INSTALL_DIR:-/Applications}"
manifest_url="${SPECULA_MANIFEST_URL:-https://github.com/flowernotfound/specula/releases/latest/download/latest.json}"

work_dir=""
mount_point=""
staging=""
old=""
target=""

fail() {
  echo "install.sh: $*" >&2
  exit 1
}

cleanup() {
  if [ -n "${old}" ] && [ -e "${old}" ] && [ ! -e "${target}" ]; then
    mv "${old}" "${target}" || true
  fi
  if [ -n "${mount_point}" ]; then
    hdiutil detach -quiet "${mount_point}" >/dev/null 2>&1 ||
      hdiutil detach -quiet -force "${mount_point}" >/dev/null 2>&1 || true
  fi
  if [ -n "${staging}" ]; then
    rm -rf "${staging}"
  fi
  if [ -n "${work_dir}" ]; then
    rm -rf "${work_dir}"
  fi
}

# Succeeds when a process runs the executable of the given app. A failing pgrep or lsof counts as not running.
app_is_running() {
  exe_dir="$(cd -P "$1/Contents/MacOS" 2>/dev/null && pwd)" || return 1
  for pid in $(pgrep -x specula 2>/dev/null); do
    if lsof -a -p "${pid}" -d txt -Fn 2>/dev/null | grep -qxF "n${exe_dir}/specula"; then
      return 0
    fi
  done
  return 1
}

trap cleanup EXIT
trap 'exit 1' HUP INT TERM

[ "$(uname -s)" = Darwin ] || fail "Specula runs on macOS only."
[ "$(uname -m)" = arm64 ] || fail "Specula supports Apple Silicon (arm64) only."

if [ -n "${SPECULA_INSTALL_DIR:-}" ]; then
  mkdir -p "${install_dir}" || fail "Could not create ${install_dir}."
fi
[ -d "${install_dir}" ] || fail "${install_dir} does not exist."
[ -w "${install_dir}" ] || fail "${install_dir} is not writable. Set SPECULA_INSTALL_DIR to another directory."

work_dir="$(mktemp -d "${TMPDIR:-/tmp}/specula-install.XXXXXX")" || fail "Could not create a temporary directory."

manifest="${work_dir}/latest.json"
curl -fsSL -o "${manifest}" "${manifest_url}" || fail "Could not download ${manifest_url}."
dmg_url="$(plutil -extract platforms.darwin-aarch64.url raw -o - "${manifest}" 2>/dev/null)" ||
  fail "The manifest has no download URL for darwin-aarch64."
version="$(plutil -extract version raw -o - "${manifest}" 2>/dev/null)" ||
  fail "The manifest has no version."

dmg="${work_dir}/Specula.dmg"
curl -fsSL -o "${dmg}" "${dmg_url}" || fail "Could not download ${dmg_url}."

mkdir "${work_dir}/mount"
hdiutil attach -nobrowse -readonly -quiet -mountpoint "${work_dir}/mount" "${dmg}" </dev/null >/dev/null ||
  fail "Could not open the downloaded disk image."
mount_point="${work_dir}/mount"
[ -d "${mount_point}/Specula.app" ] || fail "The disk image does not contain Specula.app."

target="${install_dir}/Specula.app"
staging="${install_dir}/.Specula.app.installing"
old="${install_dir}/.Specula.app.old"

rm -rf "${staging}" "${old}"
ditto "${mount_point}/Specula.app" "${staging}" || fail "Could not copy Specula.app into ${install_dir}."

replaced=no
running=no
if [ -e "${target}" ]; then
  # Decide before the swap: afterwards lsof reports the moved-aside path.
  if app_is_running "${target}"; then running=yes; fi
  mv "${target}" "${old}" || fail "Could not move the existing ${target} aside."
  replaced=yes
fi
mv "${staging}" "${target}" || fail "Could not put Specula.app in place."
staging=""
rm -rf "${old}"
old=""

echo "Installed Specula ${version} to ${target}."
if [ "${replaced}" = yes ] && [ "${running}" = yes ]; then
  echo "Specula is running. Restart it to use the new version."
fi
