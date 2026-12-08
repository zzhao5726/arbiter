#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 3 ]]; then
  echo "用法: $0 <platform_name> <rust_target> <version_tag>" >&2
  exit 1
fi

PLATFORM="$1"
TARGET="$2"
TAG="$3"
VERSION="${TAG#v}"
BUNDLE_VERSION="${VERSION%%-*}"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${ROOT_DIR}/target/${TARGET}/release"
STAGE_DIR="${ROOT_DIR}/dist/stage-${PLATFORM}"
OUT_DIR="${ROOT_DIR}/dist/out"

rm -rf "${STAGE_DIR}"
mkdir -p "${STAGE_DIR}" "${OUT_DIR}"

if python3 -c "import sys" >/dev/null 2>&1; then
  PYTHON_BIN="python3"
elif python -c "import sys" >/dev/null 2>&1; then
  PYTHON_BIN="python"
else
  echo "错误: 未找到可用的 Python 解释器" >&2
  exit 1
fi

write_sha256() {
  local file_path="$1"
  local file_name
  file_name="$(basename "${file_path}")"
  (
    cd "${OUT_DIR}"
    if command -v shasum >/dev/null 2>&1; then
      shasum -a 256 "${file_name}" > "${file_name}.sha256"
    else
      sha256sum "${file_name}" > "${file_name}.sha256"
    fi
  )
}

case "${PLATFORM}" in
  macos-*)
    APP_DIR="${STAGE_DIR}/Arbiter.app"
    CONTENTS="${APP_DIR}/Contents"
    ICONSET_DIR="${STAGE_DIR}/Arbiter.iconset"
    BASE_PNG="${STAGE_DIR}/icon-1024.png"
    ICNS_FILE="${CONTENTS}/Resources/Arbiter.icns"

    mkdir -p "${CONTENTS}/MacOS" "${CONTENTS}/Resources" "${ICONSET_DIR}"
    cp "${BIN_DIR}/arbiter" "${CONTENTS}/MacOS/arbiter"
    cp "${BIN_DIR}/arbiter-ctl" "${CONTENTS}/MacOS/arbiter-ctl"
    cp "${BIN_DIR}/arbiter-pty-host" "${CONTENTS}/MacOS/arbiter-pty-host"
    chmod +x "${CONTENTS}/MacOS/arbiter" "${CONTENTS}/MacOS/arbiter-ctl" "${CONTENTS}/MacOS/arbiter-pty-host"

    "${PYTHON_BIN}" "${ROOT_DIR}/scripts/gen_icon.py" "${BASE_PNG}" 1024
    sips -z 16 16     "${BASE_PNG}" --out "${ICONSET_DIR}/icon_16x16.png" >/dev/null
    sips -z 32 32     "${BASE_PNG}" --out "${ICONSET_DIR}/icon_16x16@2x.png" >/dev/null
    sips -z 32 32     "${BASE_PNG}" --out "${ICONSET_DIR}/icon_32x32.png" >/dev/null
    sips -z 64 64     "${BASE_PNG}" --out "${ICONSET_DIR}/icon_32x32@2x.png" >/dev/null
    sips -z 128 128   "${BASE_PNG}" --out "${ICONSET_DIR}/icon_128x128.png" >/dev/null
    sips -z 256 256   "${BASE_PNG}" --out "${ICONSET_DIR}/icon_128x128@2x.png" >/dev/null
    sips -z 256 256   "${BASE_PNG}" --out "${ICONSET_DIR}/icon_256x256.png" >/dev/null
    sips -z 512 512   "${BASE_PNG}" --out "${ICONSET_DIR}/icon_256x256@2x.png" >/dev/null
    sips -z 512 512   "${BASE_PNG}" --out "${ICONSET_DIR}/icon_512x512.png" >/dev/null
    cp "${BASE_PNG}"                     "${ICONSET_DIR}/icon_512x512@2x.png"
    iconutil -c icns "${ICONSET_DIR}" -o "${ICNS_FILE}"

    cat > "${CONTENTS}/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Arbiter</string>
  <key>CFBundleExecutable</key>
  <string>arbiter</string>
  <key>CFBundleIconFile</key>
  <string>Arbiter.icns</string>
  <key>CFBundleIdentifier</key>
  <string>io.github.arbiter.desktop</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Arbiter</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${BUNDLE_VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${BUNDLE_VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST

    codesign --force --deep --sign - "${APP_DIR}"

    DMG_STAGE="${STAGE_DIR}/dmg"
    mkdir -p "${DMG_STAGE}"
    cp -R "${APP_DIR}" "${DMG_STAGE}/Arbiter.app"
    ln -s /Applications "${DMG_STAGE}/Applications"

    DMG_PATH="${OUT_DIR}/arbiter-${TAG}-${PLATFORM}.dmg"
    rm -f "${DMG_PATH}"
    hdiutil create \
      -volname "Arbiter ${TAG}" \
      -srcfolder "${DMG_STAGE}" \
      -ov \
      -format UDZO \
      "${DMG_PATH}" >/dev/null
    write_sha256 "${DMG_PATH}"

    TAR_PATH="${OUT_DIR}/arbiter-${TAG}-${PLATFORM}.tar.gz"
    rm -f "${TAR_PATH}"
    tar -C "${STAGE_DIR}" -czf "${TAR_PATH}" "Arbiter.app"
    write_sha256 "${TAR_PATH}"
    ;;

  linux-x86_64)
    DEB_ROOT="${STAGE_DIR}/deb"
    mkdir -p \
      "${DEB_ROOT}/DEBIAN" \
      "${DEB_ROOT}/usr/bin" \
      "${DEB_ROOT}/usr/share/applications" \
      "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps"

    cp "${BIN_DIR}/arbiter" "${DEB_ROOT}/usr/bin/arbiter"
    cp "${BIN_DIR}/arbiter-ctl" "${DEB_ROOT}/usr/bin/arbiter-ctl"
    cp "${BIN_DIR}/arbiter-pty-host" "${DEB_ROOT}/usr/bin/arbiter-pty-host"
    chmod 755 "${DEB_ROOT}/usr/bin/arbiter" "${DEB_ROOT}/usr/bin/arbiter-ctl" "${DEB_ROOT}/usr/bin/arbiter-pty-host"

    "${PYTHON_BIN}" "${ROOT_DIR}/scripts/gen_icon.py" \
      "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps/arbiter.png" 256

    cat > "${DEB_ROOT}/usr/share/applications/arbiter.desktop" <<DESKTOP
[Desktop Entry]
Name=Arbiter
Comment=Lightweight native multi-CLI agent workbench
Exec=/usr/bin/arbiter %f
Icon=arbiter
Terminal=false
Type=Application
Categories=Development;IDE;
StartupWMClass=arbiter
DESKTOP

    cat > "${DEB_ROOT}/DEBIAN/control" <<CONTROL
Package: arbiter
Version: ${VERSION}
Section: devel
Priority: optional
Architecture: amd64
Maintainer: Arbiter <noreply@github.com>
Description: Ultra-lightweight native multi-CLI agent collaboration workbench
CONTROL

    DEB_PATH="${OUT_DIR}/arbiter-${TAG}-${PLATFORM}.deb"
    dpkg-deb --build --root-owner-group "${DEB_ROOT}" "${DEB_PATH}"
    write_sha256 "${DEB_PATH}"

    TAR_STAGE="${STAGE_DIR}/tar"
    mkdir -p "${TAR_STAGE}"
    cp "${BIN_DIR}/arbiter" "${TAR_STAGE}/arbiter"
    cp "${BIN_DIR}/arbiter-ctl" "${TAR_STAGE}/arbiter-ctl"
    cp "${BIN_DIR}/arbiter-pty-host" "${TAR_STAGE}/arbiter-pty-host"
    chmod 755 "${TAR_STAGE}/arbiter" "${TAR_STAGE}/arbiter-ctl" "${TAR_STAGE}/arbiter-pty-host"
    TAR_PATH="${OUT_DIR}/arbiter-${TAG}-${PLATFORM}.tar.gz"
    rm -f "${TAR_PATH}"
    tar -C "${TAR_STAGE}" -czf "${TAR_PATH}" .
    write_sha256 "${TAR_PATH}"
    ;;

  windows-x86_64)
    WIN_STAGE="${STAGE_DIR}/win"
    mkdir -p "${WIN_STAGE}"
    cp "${BIN_DIR}/arbiter.exe" "${WIN_STAGE}/Arbiter.exe"
    cp "${BIN_DIR}/arbiter-ctl.exe" "${WIN_STAGE}/arbiter-ctl.exe"
    cp "${BIN_DIR}/arbiter-pty-host.exe" "${WIN_STAGE}/arbiter-pty-host.exe"
    (
      cd "${WIN_STAGE}"
      "${PYTHON_BIN}" "${ROOT_DIR}/scripts/gen_icon.py" "arbiter.ico"
    )

    ZIP_PATH="${OUT_DIR}/arbiter-${TAG}-${PLATFORM}.zip"
    rm -f "${ZIP_PATH}" "${STAGE_DIR}/arbiter.zip"
    if command -v 7z >/dev/null 2>&1; then
      (
        cd "${WIN_STAGE}"
        7z a -tzip "../arbiter.zip" "Arbiter.exe" "arbiter-ctl.exe" "arbiter-pty-host.exe" "arbiter.ico" >/dev/null
      )
    elif command -v zip >/dev/null 2>&1; then
      (
        cd "${WIN_STAGE}"
        zip -q "../arbiter.zip" "Arbiter.exe" "arbiter-ctl.exe" "arbiter-pty-host.exe" "arbiter.ico"
      )
    else
      (
        cd "${WIN_STAGE}"
        "${PYTHON_BIN}" -c "import zipfile; zf = zipfile.ZipFile('../arbiter.zip', 'w', zipfile.ZIP_DEFLATED); [zf.write(f, f) for f in ('Arbiter.exe', 'arbiter-ctl.exe', 'arbiter-pty-host.exe', 'arbiter.ico')]; zf.close()"
      )
    fi
    mv -f "${STAGE_DIR}/arbiter.zip" "${ZIP_PATH}"
    write_sha256 "${ZIP_PATH}"

    MAKENSIS_BIN=""
    if [[ -n "${MAKENSIS_EXE:-}" ]]; then
      if command -v cygpath >/dev/null 2>&1; then
        CANDIDATE_BIN="$(cygpath -u "${MAKENSIS_EXE}")"
      else
        CANDIDATE_BIN="${MAKENSIS_EXE}"
      fi
      if [[ -x "${CANDIDATE_BIN}" ]]; then
        MAKENSIS_BIN="${CANDIDATE_BIN}"
      fi
    fi
    if [[ -z "${MAKENSIS_BIN}" ]] && command -v makensis >/dev/null 2>&1; then
      MAKENSIS_BIN="makensis"
    elif [[ -z "${MAKENSIS_BIN}" ]] && [[ -x "/c/Program Files (x86)/NSIS/makensis.exe" ]]; then
      MAKENSIS_BIN="/c/Program Files (x86)/NSIS/makensis.exe"
    elif [[ -z "${MAKENSIS_BIN}" ]] && [[ -x "/c/Program Files/NSIS/makensis.exe" ]]; then
      MAKENSIS_BIN="/c/Program Files/NSIS/makensis.exe"
    fi

    if [[ -n "${MAKENSIS_BIN}" ]]; then
      SETUP_PATH="${OUT_DIR}/arbiter-${TAG}-${PLATFORM}-setup.exe"
      cat > "${STAGE_DIR}/installer.nsi" <<NSI
Unicode True
Name "Arbiter ${TAG}"
OutFile "arbiter-setup.exe"
InstallDir "\$LOCALAPPDATA\\Programs\\Arbiter"
RequestExecutionLevel user

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "Arbiter"
  SetOutPath "\$INSTDIR"
  File "win\\Arbiter.exe"
  File "win\\arbiter-ctl.exe"
  File "win\\arbiter-pty-host.exe"
  File "win\\arbiter.ico"
  WriteUninstaller "\$INSTDIR\\Uninstall.exe"

  CreateDirectory "\$SMPROGRAMS\\Arbiter"
  CreateShortcut "\$SMPROGRAMS\\Arbiter\\Arbiter.lnk" "\$INSTDIR\\Arbiter.exe" "" "\$INSTDIR\\arbiter.ico" 0
  CreateShortcut "\$SMPROGRAMS\\Arbiter\\Uninstall Arbiter.lnk" "\$INSTDIR\\Uninstall.exe"
  CreateShortcut "\$DESKTOP\\Arbiter.lnk" "\$INSTDIR\\Arbiter.exe" "" "\$INSTDIR\\arbiter.ico" 0
SectionEnd

Section "Uninstall"
  Delete "\$DESKTOP\\Arbiter.lnk"
  Delete "\$SMPROGRAMS\\Arbiter\\Arbiter.lnk"
  Delete "\$SMPROGRAMS\\Arbiter\\Uninstall Arbiter.lnk"
  RMDir "\$SMPROGRAMS\\Arbiter"
  Delete "\$INSTDIR\\Arbiter.exe"
  Delete "\$INSTDIR\\arbiter-ctl.exe"
  Delete "\$INSTDIR\\arbiter-pty-host.exe"
  Delete "\$INSTDIR\\arbiter.ico"
  Delete "\$INSTDIR\\Uninstall.exe"
  RMDir "\$INSTDIR"
SectionEnd
NSI
      (
        cd "${STAGE_DIR}"
        MSYS_NO_PATHCONV=1 "${MAKENSIS_BIN}" "installer.nsi"
      )
      mv -f "${STAGE_DIR}/arbiter-setup.exe" "${SETUP_PATH}"
      test -f "${SETUP_PATH}"
      write_sha256 "${SETUP_PATH}"
    else
      echo "错误: 未找到 makensis，无法生成 Windows 安装包 (.exe)" >&2
      exit 1
    fi
    ;;

  *)
    echo "未知平台: ${PLATFORM}" >&2
    exit 1
    ;;
esac

ls -lh "${OUT_DIR}"
