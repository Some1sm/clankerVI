#!/usr/bin/env bash
# Build VKtory's native Linux Vulkan backend (libvkback_unix.so, vk-store, translate-dir, rect-gs)
# inside nix-shell.
# Usage:
#   ./scripts/build-vkback.sh [--out-dir DIR]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT/target/vkback}"
if [[ "${1:-}" == "--out-dir" ]]; then
    OUT="$2"
fi

for tool in cargo glslc; do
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

install -m 755 "$BASE_TARGET/vt-greenfield-wine/release/libvkback_unix.so" "$OUT/libvkback_unix.so"
install -m 755 "$BASE_TARGET/vt-greenfield/release/vk-store" "$OUT/vk-store"
install -m 755 "$BASE_TARGET/vt-greenfield-translate/release/translate-dir" "$OUT/translate-dir"
install -m 755 "$BASE_TARGET/vt-greenfield-translate/release/rect-gs" "$OUT/rect-gs"

echo "==> Built native Vulkan backend into $OUT:"
ls -lh "$OUT"
