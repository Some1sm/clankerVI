#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC_DIR="${1:-$ROOT/shaders/replace}"
OUT_DIR="${2:-$ROOT/target/shader-replace}"

if ! command -v dxc >/dev/null 2>&1; then
    echo "error: dxc not found (run inside nix-shell)" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"

shopt -s nullglob
sources=("$SRC_DIR"/*.hlsl)
shopt -u nullglob

if [ "${#sources[@]}" -eq 0 ]; then
    echo "build-shader-replace: no .hlsl files in $SRC_DIR (wrote 0 .dxil files to $OUT_DIR)"
    exit 0
fi

built=0
for src in "${sources[@]}"; do
    base="$(basename "$src" .hlsl)"
    hash="${base%%.*}"
    stage="${base#*.}"
    if [ "$hash" = "$base" ] || [[ ! "$hash" =~ ^[0-9a-f]{16}$ ]]; then
        echo "error: $src must be named <16-hex-digits>.<stage>.hlsl" >&2
        exit 1
    fi
    case "$stage" in
        compute) profile="cs_6_6" ;;
        pixel)   profile="ps_6_6" ;;
        vertex)  profile="vs_6_6" ;;
        mesh)    profile="ms_6_6" ;;
        *)
            echo "error: unknown shader stage '$stage' in $src" >&2
            exit 1
            ;;
    esac
    out="$OUT_DIR/$base.dxil"
    echo "dxc [$profile] $base.hlsl -> $(basename "$out")"
    dxc -nologo -T "$profile" -E main -HV 2021 -O3 -Qstrip_reflect -Qstrip_debug -Fo "$out" "$src"
    built=$((built + 1))
done

echo "build-shader-replace: compiled $built shader(s) into $OUT_DIR"
