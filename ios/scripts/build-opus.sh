#!/usr/bin/env bash
# Build a static libopus for iOS device (arm64) and simulator (arm64 + x86_64).
#
# Outputs:
#   ios/Vendor/opus/device/lib/libopus.a
#   ios/Vendor/opus/simulator/lib/libopus.a
#   ios/Vendor/opus/{device,simulator}/include/*.h
#   ios/Vendor/opus/include/*.h + module.modulemap (shared, arch-independent)
#
# The SHA-256 below was computed from the official tarball at
# https://downloads.xiph.org/releases/opus/opus-1.5.2.tar.gz on 2026-11-29.
# Override with OPUS_SHA256 only if you have independently verified a different
# mirror; the build refuses a mismatched archive.
#
# This script must run on macOS with Xcode command line tools (xcrun, cmake).
# It is exercised by .github/workflows/ios.yml; CI is the first real build gate.

set -euo pipefail

OPUS_VERSION="1.5.2"
OPUS_URL="https://downloads.xiph.org/releases/opus/opus-${OPUS_VERSION}.tar.gz"
OPUS_SHA256="${OPUS_SHA256:-65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IOS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
VENDOR_DIR="${IOS_DIR}/Vendor/opus"
WORK_DIR="${IOS_DIR}/.build/opus"
SRC_DIR="${WORK_DIR}/opus-${OPUS_VERSION}"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: build-opus.sh requires macOS (xcrun/cmake); run it on a macOS runner." >&2
  exit 1
fi

for tool in curl tar shasum cmake xcrun; do
  if ! command -v "${tool}" >/dev/null 2>&1; then
    echo "error: missing required tool: ${tool}" >&2
    exit 1
  fi
done

rm -rf "${WORK_DIR}"
mkdir -p "${WORK_DIR}" "${VENDOR_DIR}"

ARCHIVE="${WORK_DIR}/opus-${OPUS_VERSION}.tar.gz"
echo "==> Downloading opus ${OPUS_VERSION}"
curl --fail --location --silent --show-error --retry 3 -o "${ARCHIVE}" "${OPUS_URL}"

echo "==> Verifying SHA-256"
ACTUAL_SHA256="$(shasum -a 256 "${ARCHIVE}" | awk '{print $1}')"
echo "    expected: ${OPUS_SHA256}"
echo "    actual:   ${ACTUAL_SHA256}"
if [[ "${ACTUAL_SHA256}" != "${OPUS_SHA256}" ]]; then
  echo "error: opus archive checksum mismatch; refusing to build." >&2
  exit 1
fi

tar -xzf "${ARCHIVE}" -C "${WORK_DIR}"

build_slice() {
  local sdk="$1"            # iphoneos | iphonesimulator
  local archs="$2"          # arm64 | arm64;x86_64
  local dest="$3"           # VENDOR_DIR/device | VENDOR_DIR/simulator
  local build_dir="${WORK_DIR}/build-${sdk}"

  local sysroot
  sysroot="$(xcrun --sdk "${sdk}" --show-sdk-path)"

  echo "==> Building libopus for ${sdk} (${archs})"
  rm -rf "${build_dir}"
  cmake -S "${SRC_DIR}" -B "${build_dir}" \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_SYSTEM_NAME=iOS \
    -DCMAKE_OSX_ARCHITECTURES="${archs}" \
    -DCMAKE_OSX_SYSROOT="${sysroot}" \
    -DCMAKE_OSX_DEPLOYMENT_TARGET=16.0 \
    -DCMAKE_POLICY_DEFAULT_CMP0077=NEW \
    -DOPUS_BUILD_SHARED_LIBRARY=OFF \
    -DOPUS_BUILD_TESTING=OFF \
    -DOPUS_BUILD_PROGRAMS=OFF \
    -DOPUS_FORTIFY_SOURCE=OFF \
    -DOPUS_FIXED_POINT=OFF

  cmake --build "${build_dir}" --config Release --parallel

  local lib
  lib="$(find "${build_dir}" -name libopus.a -type f | head -n 1)"
  if [[ -z "${lib}" ]]; then
    echo "error: libopus.a not found under ${build_dir}" >&2
    exit 1
  fi

  mkdir -p "${dest}/lib" "${dest}/include" "${VENDOR_DIR}/include"
  cp "${lib}" "${dest}/lib/libopus.a"
  cp "${SRC_DIR}"/include/opus.h \
     "${SRC_DIR}"/include/opus_defines.h \
     "${SRC_DIR}"/include/opus_types.h \
     "${SRC_DIR}"/include/opus_multistream.h \
     "${dest}/include/"
  cp "${SRC_DIR}"/include/opus.h \
     "${SRC_DIR}"/include/opus_defines.h \
     "${SRC_DIR}"/include/opus_types.h \
     "${SRC_DIR}"/include/opus_multistream.h \
     "${VENDOR_DIR}/include/"

  echo "==> ${sdk} libopus.a:"
  lipo -info "${dest}/lib/libopus.a" || true
}

build_slice "iphoneos" "arm64" "${VENDOR_DIR}/device"
build_slice "iphonesimulator" "arm64;x86_64" "${VENDOR_DIR}/simulator"

echo "==> Done. Headers: ${VENDOR_DIR}/include"
echo "    Device lib:    ${VENDOR_DIR}/device/lib/libopus.a"
echo "    Simulator lib: ${VENDOR_DIR}/simulator/lib/libopus.a"
