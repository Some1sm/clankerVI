#!/usr/bin/env bash
# Cross-compile VIctory (victory.exe) and/or patched RADV + vkd3d-proton drivers
# from Linux on NixOS.
# Usage:
#   ./scripts/build-proton.sh [--profile diag|release] [--target-dir DIR] [--no-locked] [--drivers]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="diag"
TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/vt-win}"
XMEM_DIR="${VICTORY_XMEM_DIR:-$HOME/.cache/victory-xmem}"
LOCKED="--locked"
BUILD_DRIVERS=0
BUILD_EXE=1

while [[ $# -gt 0 ]]; do
    case "$1" in
        --profile)
            PROFILE="$2"
            shift 2
            ;;
        --target-dir)
            TARGET_DIR="$2"
            shift 2
            ;;
        --no-locked)
            LOCKED=""
            shift
            ;;
        --drivers)
            BUILD_DRIVERS=1
            BUILD_EXE=0
            shift
            ;;
        --all)
            BUILD_DRIVERS=1
            BUILD_EXE=1
            shift
            ;;
        -h|--help)
            sed -n '2,6p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown argument: $1" >&2
            exit 1
            ;;
    esac
done

build_drivers() {
    for tool in git meson ninja glslangValidator x86_64-w64-mingw32-gcc x86_64-w64-mingw32-strip widl; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            echo "error: '$tool' not found in PATH. Enter nix-shell first." >&2
            exit 1
        fi
    done

    local deps="$XMEM_DIR/deps"
    local mesa_prefix="$XMEM_DIR/drivers/mesa"
    local vkd3d_dir="$XMEM_DIR/drivers/vkd3d"
    mkdir -p "$deps" "$mesa_prefix" "$vkd3d_dir"

    fetch_patched() {
        local name="$1" url="$2" ref="$3"
        local d="$deps/$name"
        local patch="$ROOT/patches/$name.patch"
        local stamp="$ref $(sha256sum < "$patch")"
        if [[ ! -d "$d/.git" ]]; then
            git init -q "$d"
            git -C "$d" remote add origin "$url"
        else
            git -C "$d" remote set-url origin "$url"
        fi
        if [[ "$(cat "$d/.git/vt-stamp" 2>/dev/null || true)" == "$stamp" ]]; then
            return 0
        fi
        echo "==> Fetching $name ($ref) and applying patches/$name.patch"
        git -C "$d" fetch -q --depth 1 origin "$ref"
        git -C "$d" reset -q --hard
        git -C "$d" checkout -q --detach FETCH_HEAD
        git -C "$d" submodule update -q --init --recursive --depth 1
        git -C "$d" apply --index "$patch"
        echo "$stamp" > "$d/.git/vt-stamp"
    }

    fetch_patched mesa https://gitlab.freedesktop.org/mesa/mesa.git mesa-26.3.1
    if [[ ! -f "$deps/mesa/build/build.ninja" ]]; then
        echo "==> Configuring patched Mesa RADV (mesa-26.3.1)"
        meson setup "$deps/mesa/build" "$deps/mesa" \
            --prefix "$mesa_prefix" \
            --buildtype release -Db_ndebug=true \
            -Dvulkan-drivers=amd -Dgallium-drivers= -Dplatforms=x11,wayland \
            -Dllvm=disabled -Dgles1=disabled -Dgles2=disabled -Dopengl=false \
            -Dgbm=disabled -Dglx=disabled -Degl=disabled \
            -Dvideo-codecs= -Dvulkan-layers= -Dtools=
    fi
    echo "==> Building & installing patched Mesa RADV -> $mesa_prefix"
    meson install -C "$deps/mesa/build"

    fetch_patched vkd3d https://github.com/HansKristian-Work/vkd3d-proton 71cae091b06571e51446cf2a937f0b04c237c04d
    if [[ -f "$ROOT/patches/dxil-spirv.patch" ]] && ! git -C "$deps/vkd3d/subprojects/dxil-spirv" apply --reverse --check "$ROOT/patches/dxil-spirv.patch" >/dev/null 2>&1; then
        echo "==> Applying patches/dxil-spirv.patch"
        git -C "$deps/vkd3d/subprojects/dxil-spirv" apply "$ROOT/patches/dxil-spirv.patch"
    fi
    local vkd3d_args=(
        --cross-file "$deps/vkd3d/build-win64.txt"
        --buildtype release
        -Denable_tests=false
        -Denable_extras=false
    )
    if [[ -n "${MINGW_PTHREADS_LIB:-}" && -d "${MINGW_PTHREADS_LIB:-}" ]]; then
        vkd3d_args+=(
            "-Dc_link_args=-L$MINGW_PTHREADS_LIB"
            "-Dcpp_link_args=-L$MINGW_PTHREADS_LIB"
        )
    fi
    if [[ ! -f "$deps/vkd3d/build/build.ninja" ]]; then
        echo "==> Configuring patched vkd3d-proton"
        meson setup "$deps/vkd3d/build" "$deps/vkd3d" "${vkd3d_args[@]}"
    else
        meson configure "$deps/vkd3d/build" "${vkd3d_args[@]:2}"
    fi
    echo "==> Building patched vkd3d-proton -> $vkd3d_dir"
    meson compile -C "$deps/vkd3d/build"
    x86_64-w64-mingw32-strip -o "$vkd3d_dir/d3d12.dll" "$deps/vkd3d/build/libs/d3d12/d3d12.dll"
    x86_64-w64-mingw32-strip -o "$vkd3d_dir/d3d12core.dll" "$deps/vkd3d/build/libs/d3d12core/d3d12core.dll"
    echo "==> Drivers ready:"
    echo "    RADV        : $mesa_prefix/lib/libvulkan_radeon.so"
    echo "    vkd3d-proton: $vkd3d_dir/{d3d12.dll,d3d12core.dll}"
}

build_exe() {
    if ! command -v cargo-xwin >/dev/null 2>&1; then
        echo "error: cargo-xwin not found in PATH. Enter nix-shell first." >&2
        exit 1
    fi

    export CARGO_TARGET_DIR="$TARGET_DIR"
    export XWIN_CACHE_DIR="${XWIN_CACHE_DIR:-$HOME/.cache/xwin}"

    cd "$ROOT"

    local extra_args=()
    if [[ "$PROFILE" == "diag" ]]; then
        extra_args+=(--profile diag --features diagnostics)
    elif [[ "$PROFILE" == "release" ]]; then
        export RUSTFLAGS="${RUSTFLAGS:+${RUSTFLAGS} }-C target-cpu=${VICTORY_TARGET_CPU:-native}"
        extra_args+=(--release --features keys)
    else
        echo "error: unsupported profile '$PROFILE' (expected 'diag' or 'release')" >&2
        exit 1
    fi

    if [[ -n "$LOCKED" ]]; then
        extra_args+=("$LOCKED")
    fi

    echo "==> Cross-building victory.exe (x86_64-pc-windows-msvc, profile=$PROFILE)"
    echo "    CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
    cargo xwin build --target x86_64-pc-windows-msvc -p victory "${extra_args[@]}"

    local built="$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/$PROFILE/victory.exe"
    if [[ ! -f "$built" ]]; then
        echo "error: expected binary not found at $built" >&2
        exit 1
    fi

    local dest_dir="$ROOT/target/$PROFILE"
    mkdir -p "$dest_dir"
    install -m 755 "$built" "$dest_dir/victory.exe.tmp"
    mv -f "$dest_dir/victory.exe.tmp" "$dest_dir/victory.exe"
    echo "==> Built: $dest_dir/victory.exe"
}

if (( BUILD_DRIVERS == 1 )); then
    build_drivers
fi
if (( BUILD_EXE == 1 )); then
    build_exe
fi
