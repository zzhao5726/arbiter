#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 3 ]]; then
  echo "用法: $0 <platform_name> <rust_target> <version_tag> [standard|test]" >&2
  exit 1
fi

PLATFORM="$1"
TARGET="$2"
TAG="$3"
RAW_VARIANT="${4:-${ARBITER_APP_VARIANT:-}}"
if [[ -z "${RAW_VARIANT}" ]]; then
  if [[ "${TAG}" == *"-test."* ]]; then
    RAW_VARIANT="test"
  else
    RAW_VARIANT="standard"
  fi
fi
VARIANT="$(printf '%s' "${RAW_VARIANT}" | tr '[:upper:]' '[:lower:]')"
case "${VARIANT}" in
  standard|test) ;;
  *)
    echo "错误: 不支持的应用风味 '${RAW_VARIANT}'，仅支持 standard 或 test" >&2
    exit 1
    ;;
esac

VERSION="${TAG#v}"
BUNDLE_VERSION="${VERSION%%-*}"
DEB_VERSION="$(printf '%s' "${VERSION}" | sed 's/-/~/')"

if [[ "${VARIANT}" == "test" ]]; then
  ASSET_PREFIX="arbiter-test"
  APP_DISPLAY_NAME="Arbiter Test"
  APP_BUNDLE_NAME="Arbiter Test.app"
  APP_BUNDLE_ID="io.github.arbiter.desktop.test"
else
  ASSET_PREFIX="arbiter"
  APP_DISPLAY_NAME="Arbiter"
  APP_BUNDLE_NAME="Arbiter.app"
  APP_BUNDLE_ID="io.github.arbiter.desktop"
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${ROOT_DIR}/target/${TARGET}/release"
STAGE_DIR="${ROOT_DIR}/dist/stage-${VARIANT}-${PLATFORM}"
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

run_gen_icon() {
  if [[ "${VARIANT}" == "test" ]]; then
    "${PYTHON_BIN}" "${ROOT_DIR}/scripts/gen_icon.py" --badge test "$@"
  else
    "${PYTHON_BIN}" "${ROOT_DIR}/scripts/gen_icon.py" "$@"
  fi
}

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
    APP_DIR="${STAGE_DIR}/${APP_BUNDLE_NAME}"
    CONTENTS="${APP_DIR}/Contents"
    ICONSET_DIR="${STAGE_DIR}/Arbiter.iconset"
    BASE_PNG="${STAGE_DIR}/icon-1024.png"
    ICNS_FILE="${CONTENTS}/Resources/Arbiter.icns"

    mkdir -p "${CONTENTS}/MacOS" "${CONTENTS}/Resources" "${ICONSET_DIR}"
    cp "${BIN_DIR}/arbiter" "${CONTENTS}/MacOS/arbiter"
    cp "${BIN_DIR}/arbiter-ctl" "${CONTENTS}/MacOS/arbiter-ctl"
    cp "${BIN_DIR}/arbiter-pty-host" "${CONTENTS}/MacOS/arbiter-pty-host"
    chmod +x "${CONTENTS}/MacOS/arbiter" "${CONTENTS}/MacOS/arbiter-ctl" "${CONTENTS}/MacOS/arbiter-pty-host"

    run_gen_icon "${BASE_PNG}" 1024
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
  <string>${APP_DISPLAY_NAME}</string>
  <key>CFBundleExecutable</key>
  <string>arbiter</string>
  <key>CFBundleIconFile</key>
  <string>Arbiter.icns</string>
  <key>CFBundleIdentifier</key>
  <string>${APP_BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>${APP_DISPLAY_NAME}</string>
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
  <key>NSLocalNetworkUsageDescription</key>
  <string>Arbiter needs local network access to communicate with local agent services and developer tools.</string>
  <key>NSDesktopFolderUsageDescription</key>
  <string>Arbiter needs access to the Desktop folder when opening or inspecting projects inside it.</string>
  <key>NSDocumentsFolderUsageDescription</key>
  <string>Arbiter needs access to the Documents folder when opening or inspecting projects inside it.</string>
  <key>NSDownloadsFolderUsageDescription</key>
  <string>Arbiter needs access to the Downloads folder when opening or inspecting projects inside it.</string>
</dict>
</plist>
PLIST

    ENTITLEMENTS_PLIST="${ROOT_DIR}/scripts/macos/entitlements.plist"
    CODESIGN_IDENTITY="${ARBITER_CODESIGN_IDENTITY:-}"
    if [[ -z "${CODESIGN_IDENTITY}" ]]; then
      CODESIGN_IDENTITY="-"
    fi

    HAS_NOTARY=0
    NOTARY_ARGS=()
    if [[ -n "${ARBITER_NOTARY_KEYCHAIN_PROFILE:-}" ]]; then
      HAS_NOTARY=1
      NOTARY_ARGS=(--keychain-profile "${ARBITER_NOTARY_KEYCHAIN_PROFILE}")
    elif [[ -n "${ARBITER_NOTARY_APPLE_ID:-}" || -n "${ARBITER_NOTARY_PASSWORD:-}" || -n "${ARBITER_NOTARY_TEAM_ID:-}" ]]; then
      if [[ -z "${ARBITER_NOTARY_APPLE_ID:-}" || -z "${ARBITER_NOTARY_PASSWORD:-}" || -z "${ARBITER_NOTARY_TEAM_ID:-}" ]]; then
        echo "错误: 公证需同时配置 ARBITER_NOTARY_APPLE_ID、ARBITER_NOTARY_PASSWORD 与 ARBITER_NOTARY_TEAM_ID（或配置 ARBITER_NOTARY_KEYCHAIN_PROFILE）" >&2
        exit 1
      fi
      HAS_NOTARY=1
      NOTARY_ARGS=(
        --apple-id "${ARBITER_NOTARY_APPLE_ID}"
        --password "${ARBITER_NOTARY_PASSWORD}"
        --team-id "${ARBITER_NOTARY_TEAM_ID}"
      )
    fi

    if [[ "${HAS_NOTARY}" == "1" && "${CODESIGN_IDENTITY}" == "-" ]]; then
      echo "错误: 已配置 Apple 公证凭据，但未设置有效的 ARBITER_CODESIGN_IDENTITY（不能对 ad-hoc 签名提交公证）" >&2
      exit 1
    fi

    USE_HARDENED_RUNTIME=0
    if [[ "${ARBITER_CODESIGN_HARDENED:-}" == "1" ]]; then
      USE_HARDENED_RUNTIME=1
    elif [[ "${ARBITER_CODESIGN_HARDENED:-}" == "0" ]]; then
      USE_HARDENED_RUNTIME=0
    elif [[ "${CODESIGN_IDENTITY}" == Developer\ ID* || "${HAS_NOTARY}" == "1" ]]; then
      USE_HARDENED_RUNTIME=1
    fi

    BIN_CODESIGN_ARGS=(--force --sign "${CODESIGN_IDENTITY}")
    DMG_CODESIGN_ARGS=(--force --sign "${CODESIGN_IDENTITY}")
    if [[ "${CODESIGN_IDENTITY}" != "-" ]]; then
      if [[ "${CODESIGN_IDENTITY}" == Developer\ ID* || "${HAS_NOTARY}" == "1" || "${CODESIGN_IDENTITY}" == Apple\ Development* || "${CODESIGN_IDENTITY}" == Mac\ Developer* ]]; then
        BIN_CODESIGN_ARGS+=(--timestamp)
        DMG_CODESIGN_ARGS+=(--timestamp)
      else
        BIN_CODESIGN_ARGS+=(--timestamp=none)
        DMG_CODESIGN_ARGS+=(--timestamp=none)
      fi
    fi

    if [[ "${USE_HARDENED_RUNTIME}" == "1" ]]; then
      if [[ ! -f "${ENTITLEMENTS_PLIST}" ]]; then
        echo "错误: 未找到 entitlements 文件: ${ENTITLEMENTS_PLIST}" >&2
        exit 1
      fi
      BIN_CODESIGN_ARGS+=(--options runtime --entitlements "${ENTITLEMENTS_PLIST}")
    fi

    codesign "${BIN_CODESIGN_ARGS[@]}" "${CONTENTS}/MacOS/arbiter-ctl"
    codesign "${BIN_CODESIGN_ARGS[@]}" "${CONTENTS}/MacOS/arbiter-pty-host"
    codesign "${BIN_CODESIGN_ARGS[@]}" "${CONTENTS}/MacOS/arbiter"
    codesign "${BIN_CODESIGN_ARGS[@]}" "${APP_DIR}"
    codesign --verify --strict "${APP_DIR}"

    if [[ "${HAS_NOTARY}" == "1" ]]; then
      NOTARY_ZIP="${STAGE_DIR}/${ASSET_PREFIX}-notary.zip"
      rm -f "${NOTARY_ZIP}"
      ditto -c -k --keepParent "${APP_DIR}" "${NOTARY_ZIP}"
      xcrun notarytool submit "${NOTARY_ZIP}" "${NOTARY_ARGS[@]}" --wait
      rm -f "${NOTARY_ZIP}"
      xcrun stapler staple "${APP_DIR}"
      xcrun stapler validate "${APP_DIR}"
    fi

    TAR_PATH="${OUT_DIR}/${ASSET_PREFIX}-${TAG}-${PLATFORM}.tar.gz"
    rm -f "${TAR_PATH}"
    COPYFILE_DISABLE=1 tar -C "${STAGE_DIR}" -cf - "${APP_BUNDLE_NAME}" | gzip -9 > "${TAR_PATH}"
    write_sha256 "${TAR_PATH}"

    DMG_STAGE="${STAGE_DIR}/dmg"
    rm -rf "${DMG_STAGE}"
    mkdir -p "${DMG_STAGE}"
    ditto "${APP_DIR}" "${DMG_STAGE}/${APP_BUNDLE_NAME}"
    ln -s /Applications "${DMG_STAGE}/Applications"

    DMG_PATH="${OUT_DIR}/${ASSET_PREFIX}-${TAG}-${PLATFORM}.dmg"
    RW_DMG="${STAGE_DIR}/${ASSET_PREFIX}-${PLATFORM}-rw.dmg"
    DMG_SRC_KB="$(du -sk "${DMG_STAGE}" | awk '{print $1}')"
    DMG_SIZE_MB="$(( DMG_SRC_KB / 1024 + 64 ))"
    rm -f "${RW_DMG}" "${DMG_PATH}"
    hdiutil create \
      -volname "${APP_DISPLAY_NAME} ${TAG}" \
      -srcfolder "${DMG_STAGE}" \
      -size "${DMG_SIZE_MB}m" \
      -fs HFS+ \
      -ov \
      -format UDRW \
      "${RW_DMG}" >/dev/null
    hdiutil convert "${RW_DMG}" -format ULFO -ov -o "${DMG_PATH}" >/dev/null
    rm -f "${RW_DMG}"

    if [[ "${CODESIGN_IDENTITY}" != "-" ]]; then
      codesign "${DMG_CODESIGN_ARGS[@]}" "${DMG_PATH}"
      codesign --verify --strict "${DMG_PATH}"
    fi

    if [[ "${HAS_NOTARY}" == "1" ]]; then
      xcrun notarytool submit "${DMG_PATH}" "${NOTARY_ARGS[@]}" --wait
      xcrun stapler staple "${DMG_PATH}"
      xcrun stapler validate "${DMG_PATH}"
    fi

    write_sha256 "${DMG_PATH}"
    rm -rf "${STAGE_DIR}"
    ;;

  linux-x86_64)
    DEB_ROOT="${STAGE_DIR}/deb"
    mkdir -p \
      "${DEB_ROOT}/DEBIAN" \
      "${DEB_ROOT}/usr/bin" \
      "${DEB_ROOT}/usr/share/applications" \
      "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps"

    if [[ "${VARIANT}" == "test" ]]; then
      DEB_PKG_NAME="arbiter-test"
      DEB_ICON_NAME="arbiter-test"
      DEB_DESKTOP_NAME="Arbiter Test"
      DEB_WM_CLASS="arbiter-test"
      DEB_EXEC="/usr/bin/arbiter-test %f"
      DEB_DESC="Ultra-lightweight native multi-CLI agent collaboration workbench (Test channel)"

      mkdir -p "${DEB_ROOT}/opt/arbiter-test"
      cp "${BIN_DIR}/arbiter" "${DEB_ROOT}/opt/arbiter-test/arbiter"
      cp "${BIN_DIR}/arbiter-ctl" "${DEB_ROOT}/opt/arbiter-test/arbiter-ctl"
      cp "${BIN_DIR}/arbiter-pty-host" "${DEB_ROOT}/opt/arbiter-test/arbiter-pty-host"
      chmod 755 \
        "${DEB_ROOT}/opt/arbiter-test/arbiter" \
        "${DEB_ROOT}/opt/arbiter-test/arbiter-ctl" \
        "${DEB_ROOT}/opt/arbiter-test/arbiter-pty-host"
      ln -s /opt/arbiter-test/arbiter "${DEB_ROOT}/usr/bin/arbiter-test"
    else
      DEB_PKG_NAME="arbiter"
      DEB_ICON_NAME="arbiter"
      DEB_DESKTOP_NAME="Arbiter"
      DEB_WM_CLASS="arbiter"
      DEB_EXEC="/usr/bin/arbiter %f"
      DEB_DESC="Ultra-lightweight native multi-CLI agent collaboration workbench"

      cp "${BIN_DIR}/arbiter" "${DEB_ROOT}/usr/bin/arbiter"
      cp "${BIN_DIR}/arbiter-ctl" "${DEB_ROOT}/usr/bin/arbiter-ctl"
      cp "${BIN_DIR}/arbiter-pty-host" "${DEB_ROOT}/usr/bin/arbiter-pty-host"
      chmod 755 \
        "${DEB_ROOT}/usr/bin/arbiter" \
        "${DEB_ROOT}/usr/bin/arbiter-ctl" \
        "${DEB_ROOT}/usr/bin/arbiter-pty-host"
    fi

    run_gen_icon \
      "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps/${DEB_ICON_NAME}.png" 256

    cat > "${DEB_ROOT}/usr/share/applications/${DEB_ICON_NAME}.desktop" <<DESKTOP
[Desktop Entry]
Name=${DEB_DESKTOP_NAME}
Comment=Lightweight native multi-CLI agent workbench
Exec=${DEB_EXEC}
Icon=${DEB_ICON_NAME}
Terminal=false
Type=Application
Categories=Development;IDE;
StartupWMClass=${DEB_WM_CLASS}
DESKTOP

    cat > "${DEB_ROOT}/DEBIAN/control" <<CONTROL
Package: ${DEB_PKG_NAME}
Version: ${DEB_VERSION}
Section: devel
Priority: optional
Architecture: amd64
Maintainer: Arbiter <noreply@github.com>
Description: ${DEB_DESC}
CONTROL

    DEB_PATH="${OUT_DIR}/${ASSET_PREFIX}-${TAG}-${PLATFORM}.deb"
    dpkg-deb --build --root-owner-group -Zxz -z9 "${DEB_ROOT}" "${DEB_PATH}"
    write_sha256 "${DEB_PATH}"

    TAR_STAGE="${STAGE_DIR}/tar"
    mkdir -p "${TAR_STAGE}"
    if [[ "${VARIANT}" == "test" ]]; then
      mkdir -p "${TAR_STAGE}/opt/arbiter-test" "${TAR_STAGE}/usr/bin"
      cp "${BIN_DIR}/arbiter" "${TAR_STAGE}/opt/arbiter-test/arbiter"
      cp "${BIN_DIR}/arbiter-ctl" "${TAR_STAGE}/opt/arbiter-test/arbiter-ctl"
      cp "${BIN_DIR}/arbiter-pty-host" "${TAR_STAGE}/opt/arbiter-test/arbiter-pty-host"
      chmod 755 \
        "${TAR_STAGE}/opt/arbiter-test/arbiter" \
        "${TAR_STAGE}/opt/arbiter-test/arbiter-ctl" \
        "${TAR_STAGE}/opt/arbiter-test/arbiter-pty-host"
      ln -s /opt/arbiter-test/arbiter "${TAR_STAGE}/usr/bin/arbiter-test"
    else
      cp "${BIN_DIR}/arbiter" "${TAR_STAGE}/arbiter"
      cp "${BIN_DIR}/arbiter-ctl" "${TAR_STAGE}/arbiter-ctl"
      cp "${BIN_DIR}/arbiter-pty-host" "${TAR_STAGE}/arbiter-pty-host"
      chmod 755 "${TAR_STAGE}/arbiter" "${TAR_STAGE}/arbiter-ctl" "${TAR_STAGE}/arbiter-pty-host"
    fi
    TAR_PATH="${OUT_DIR}/${ASSET_PREFIX}-${TAG}-${PLATFORM}.tar.gz"
    rm -f "${TAR_PATH}"
    tar -C "${TAR_STAGE}" -cf - . | gzip -9 > "${TAR_PATH}"
    write_sha256 "${TAR_PATH}"
    ;;

  windows-x86_64)
    if [[ "${VARIANT}" == "test" ]]; then
      WIN_MAIN_EXE="ArbiterTest.exe"
      WIN_ICO_NAME="arbiter-test.ico"
      WIN_INSTALL_DIR_NAME="Arbiter Test"
      WIN_SM_DIR="Arbiter Test"
      WIN_LNK_NAME="Arbiter Test.lnk"
      WIN_UNINST_LNK_NAME="Uninstall Arbiter Test.lnk"
      NSI_NAME="Arbiter Test ${TAG}"
      NSI_SECTION="Arbiter Test"
    else
      WIN_MAIN_EXE="Arbiter.exe"
      WIN_ICO_NAME="arbiter.ico"
      WIN_INSTALL_DIR_NAME="Arbiter"
      WIN_SM_DIR="Arbiter"
      WIN_LNK_NAME="Arbiter.lnk"
      WIN_UNINST_LNK_NAME="Uninstall Arbiter.lnk"
      NSI_NAME="Arbiter ${TAG}"
      NSI_SECTION="Arbiter"
    fi

    WIN_STAGE="${STAGE_DIR}/win"
    mkdir -p "${WIN_STAGE}"
    cp "${BIN_DIR}/arbiter.exe" "${WIN_STAGE}/${WIN_MAIN_EXE}"
    cp "${BIN_DIR}/arbiter-ctl.exe" "${WIN_STAGE}/arbiter-ctl.exe"
    cp "${BIN_DIR}/arbiter-pty-host.exe" "${WIN_STAGE}/arbiter-pty-host.exe"
    (
      cd "${WIN_STAGE}"
      run_gen_icon "${WIN_ICO_NAME}"
    )

    ZIP_PATH="${OUT_DIR}/${ASSET_PREFIX}-${TAG}-${PLATFORM}.zip"
    rm -f "${ZIP_PATH}" "${STAGE_DIR}/${ASSET_PREFIX}.zip"
    if command -v 7z >/dev/null 2>&1; then
      (
        cd "${WIN_STAGE}"
        7z a -tzip -mx=9 "../${ASSET_PREFIX}.zip" "${WIN_MAIN_EXE}" "arbiter-ctl.exe" "arbiter-pty-host.exe" "${WIN_ICO_NAME}" >/dev/null
      )
    elif command -v zip >/dev/null 2>&1; then
      (
        cd "${WIN_STAGE}"
        zip -9 -q "../${ASSET_PREFIX}.zip" "${WIN_MAIN_EXE}" "arbiter-ctl.exe" "arbiter-pty-host.exe" "${WIN_ICO_NAME}"
      )
    else
      (
        cd "${WIN_STAGE}"
        "${PYTHON_BIN}" -c "import sys, zipfile; zf = zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED, compresslevel=9); [zf.write(f, f) for f in sys.argv[2:]]; zf.close()" "../${ASSET_PREFIX}.zip" "${WIN_MAIN_EXE}" "arbiter-ctl.exe" "arbiter-pty-host.exe" "${WIN_ICO_NAME}"
      )
    fi
    mv -f "${STAGE_DIR}/${ASSET_PREFIX}.zip" "${ZIP_PATH}"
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
      SETUP_PATH="${OUT_DIR}/${ASSET_PREFIX}-${TAG}-${PLATFORM}-setup.exe"
      cat > "${STAGE_DIR}/installer.nsi" <<NSI
Unicode True
Name "${NSI_NAME}"
OutFile "${ASSET_PREFIX}-setup.exe"
SetCompressor /SOLID lzma
InstallDir "\$LOCALAPPDATA\\Programs\\${WIN_INSTALL_DIR_NAME}"
RequestExecutionLevel user

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "${NSI_SECTION}"
  SetOutPath "\$INSTDIR"
  File "win\\${WIN_MAIN_EXE}"
  File "win\\arbiter-ctl.exe"
  File "win\\arbiter-pty-host.exe"
  File "win\\${WIN_ICO_NAME}"
  WriteUninstaller "\$INSTDIR\\Uninstall.exe"

  CreateDirectory "\$SMPROGRAMS\\${WIN_SM_DIR}"
  CreateShortcut "\$SMPROGRAMS\\${WIN_SM_DIR}\\${WIN_LNK_NAME}" "\$INSTDIR\\${WIN_MAIN_EXE}" "" "\$INSTDIR\\${WIN_ICO_NAME}" 0
  CreateShortcut "\$SMPROGRAMS\\${WIN_SM_DIR}\\${WIN_UNINST_LNK_NAME}" "\$INSTDIR\\Uninstall.exe"
  CreateShortcut "\$DESKTOP\\${WIN_LNK_NAME}" "\$INSTDIR\\${WIN_MAIN_EXE}" "" "\$INSTDIR\\${WIN_ICO_NAME}" 0
SectionEnd

Section "Uninstall"
  Delete "\$DESKTOP\\${WIN_LNK_NAME}"
  Delete "\$SMPROGRAMS\\${WIN_SM_DIR}\\${WIN_LNK_NAME}"
  Delete "\$SMPROGRAMS\\${WIN_SM_DIR}\\${WIN_UNINST_LNK_NAME}"
  RMDir "\$SMPROGRAMS\\${WIN_SM_DIR}"
  Delete "\$INSTDIR\\${WIN_MAIN_EXE}"
  Delete "\$INSTDIR\\arbiter-ctl.exe"
  Delete "\$INSTDIR\\arbiter-pty-host.exe"
  Delete "\$INSTDIR\\${WIN_ICO_NAME}"
  Delete "\$INSTDIR\\Uninstall.exe"
  RMDir "\$INSTDIR"
SectionEnd
NSI
      (
        cd "${STAGE_DIR}"
        MSYS_NO_PATHCONV=1 "${MAKENSIS_BIN}" "installer.nsi"
      )
      mv -f "${STAGE_DIR}/${ASSET_PREFIX}-setup.exe" "${SETUP_PATH}"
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
