#!/usr/bin/env bash
# 从仓库里的源码（native/emmylua-analyzer-rust）编 emmylua_ls 和 luafmt，放到 <输出目录>/<平台>/emmylua_ls[.exe]、luafmt[.exe]，
# Gradle 打包时放进插件的 server/ 目录。
# 用法：build-emmylua-ls.sh [输出目录] [平台]
#   输出目录默认 build/emmylua-ls；平台默认本机（win32-x64、win32-arm64、darwin-x64、darwin-arm64、linux-x64、linux-arm64）。
#   交叉编译时设 EMMYLUA_LS_CARGO=zigbuild（Linux 上用 cargo-zigbuild，可再设 EMMYLUA_LS_GLIBC=2.17 压低 glibc 版本）。
# 需要 Rust 工具链（rustup）。
set -euo pipefail

OUT="${1:-build/emmylua-ls}"
PLATFORM="${2:-}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SRC="$ROOT/native/emmylua-analyzer-rust"
case "$OUT" in /*) ;; *) OUT="$ROOT/$OUT" ;; esac

host_platform() {
  local os arch
  case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    MINGW*|MSYS*|CYGWIN*) os=win32 ;;
    *) echo "不认识的系统 $(uname -s)" >&2; exit 1 ;;
  esac
  case "$(uname -m)" in
    x86_64|amd64) arch=x64 ;;
    arm64|aarch64) arch=arm64 ;;
    *) echo "不认识的架构 $(uname -m)" >&2; exit 1 ;;
  esac
  echo "$os-$arch"
}

[ -n "$PLATFORM" ] || PLATFORM=$(host_platform)
case "$PLATFORM" in
  win32-x64) TARGET=x86_64-pc-windows-msvc ;;
  win32-arm64) TARGET=aarch64-pc-windows-msvc ;;
  darwin-x64) TARGET=x86_64-apple-darwin ;;
  darwin-arm64) TARGET=aarch64-apple-darwin ;;
  linux-x64) TARGET=x86_64-unknown-linux-gnu ;;
  linux-arm64) TARGET=aarch64-unknown-linux-gnu ;;
  *) echo "不认识的平台 $PLATFORM" >&2; exit 1 ;;
esac

if command -v rustup >/dev/null 2>&1; then
  # 工具链跟着 native/emmylua-analyzer-rust/rust-toolchain.toml 走
  (cd "$SRC" && rustup target add "$TARGET" >/dev/null)
fi

cd "$SRC"
PACKAGES=(-p emmylua_ls -p emmylua_formatter)
if [ "${EMMYLUA_LS_CARGO:-}" = zigbuild ]; then
  cargo zigbuild --release --locked --target "$TARGET${EMMYLUA_LS_GLIBC:+.$EMMYLUA_LS_GLIBC}" "${PACKAGES[@]}"
else
  cargo build --release --locked --target "$TARGET" "${PACKAGES[@]}"
fi

exe=""
[ "${PLATFORM%%-*}" = win32 ] && exe=.exe
mkdir -p "$OUT/$PLATFORM"
for bin in emmylua_ls luafmt; do
  cp "target/$TARGET/release/$bin$exe" "$OUT/$PLATFORM/$bin$exe"
  chmod +x "$OUT/$PLATFORM/$bin$exe"
done
ls -l "$OUT/$PLATFORM"
