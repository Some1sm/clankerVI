#!/usr/bin/env bash
# Build VKtory's native Linux Vulkan backend (libvkback_unix.so, vk-store, translate-dir, rect-gs)
# plus patched dxil-probe (with RADV.bvh64 custom opcode support) inside nix-shell.
# Usage:
#   ./scripts/build-vkback.sh [--out-dir DIR]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT/target/vkback}"
if [[ "${1:-}" == "--out-dir" ]]; then
    OUT="$2"
fi
XMEM_DIR="${VICTORY_XMEM_DIR:-$HOME/.cache/victory-xmem}"

for tool in cargo glslc cmake ninja g++; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "error: '$tool' not found in PATH. Enter nix-shell first." >&2
        exit 1
    fi
done

mkdir -p "$OUT"
BASE_TARGET="${CARGO_TARGET_DIR:-$HOME/.cache}"

echo "==> Building vkback-unix (libvkback_unix.so)"
CARGO_TARGET_DIR="$BASE_TARGET/vt-greenfield-wine" \
    cargo build --manifest-path "$ROOT/greenfield/wine/Cargo.toml" --release -p vkback-unix

echo "==> Building vk-store"
CARGO_TARGET_DIR="$BASE_TARGET/vt-greenfield" \
    cargo build --manifest-path "$ROOT/greenfield/Cargo.toml" --release -p vkback --bin vk-store

echo "==> Building translate-dir & rect-gs"
CARGO_TARGET_DIR="$BASE_TARGET/vt-greenfield-translate" \
    cargo build --manifest-path "$ROOT/greenfield/vkback/translate/Cargo.toml" --release --bins

echo "==> Building victory-vkback.exe (x86_64-pc-windows-msvc, release)"
CARGO_TARGET_DIR="$BASE_TARGET/vt-pe" \
    cargo xwin build --manifest-path "$ROOT/greenfield/pe/Cargo.toml" --release --target x86_64-pc-windows-msvc -p victory

install -m 755 "$BASE_TARGET/vt-pe/x86_64-pc-windows-msvc/release/victory.exe" "$OUT/victory-vkback.exe"
install -m 755 "$BASE_TARGET/vt-greenfield-wine/release/libvkback_unix.so" "$OUT/libvkback_unix.so"
install -m 755 "$BASE_TARGET/vt-greenfield/release/vk-store" "$OUT/vk-store"
install -m 755 "$BASE_TARGET/vt-greenfield-translate/release/translate-dir" "$OUT/translate-dir"
install -m 755 "$BASE_TARGET/vt-greenfield-translate/release/rect-gs" "$OUT/rect-gs"

DXIL_SRC="$XMEM_DIR/deps/vkd3d/subprojects/dxil-spirv"
if [[ -d "$DXIL_SRC" ]]; then
    DXIL_BUILD="$XMEM_DIR/deps/dxil-spirv-native"
    echo "==> Building patched native dxil-spirv & dxil-probe -> $OUT/dxil-probe"
    if [[ ! -f "$DXIL_BUILD/build.ninja" ]]; then
        cmake -G Ninja -S "$DXIL_SRC" -B "$DXIL_BUILD" -DCMAKE_BUILD_TYPE=Release -DDXIL_SPIRV_CLI=OFF
    fi
    cmake --build "$DXIL_BUILD" --target dxil-spirv-c-shared --parallel "$(nproc)"
    install -m 755 "$DXIL_BUILD/libdxil-spirv-c-shared.so"* "$OUT/" 2>/dev/null || true
    cp -a "$DXIL_BUILD"/libdxil-spirv-c-shared.so* "$OUT/"
    g++ -O2 -std=c++17 "$ROOT/greenfield/vkback/tools/probe.cpp" \
        -I"$DXIL_SRC" -L"$OUT" -L"$DXIL_BUILD" -ldxil-spirv-c-shared \
        -Wl,-rpath,'$ORIGIN' -Wl,-rpath,"$DXIL_BUILD" -o "$OUT/dxil-probe"
else
    echo "WARNING: $DXIL_SRC not found (run ./scripts/build-proton.sh --drivers first to build dxil-probe)" >&2
fi

echo "==> Built native Vulkan backend into $OUT:"
ls -lh "$OUT"
