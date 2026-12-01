#!/usr/bin/env bash
# Cross-compile Windows test binaries and run them inside Proton Experimental on Linux.
# Usage:
#   ./scripts/test-proton.sh [--probe-only | --all] [--proton /path/to/proton] [--prefix /tmp/victory-proton-test]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MODE="probe"
PROTON_BIN="${PROTON_PATH:-}"
PREFIX="${VICTORY_PROTON_PREFIX:-$HOME/.cache/victory-proton-test-prefix}"
TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/vt-win}"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --probe-only)
            MODE="probe"
            shift
            ;;
        --all)
            MODE="all"
            shift
            ;;
        --proton)
            PROTON_BIN="$2"
            shift 2
            ;;
        --prefix)
            PREFIX="$2"
            shift 2
            ;;
        -h|--help)
            sed -n '2,5p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown argument: $1" >&2
            exit 1
            ;;
    esac
done

detect_steam() {
    for d in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.steam/root"; do
        if [[ -d "$d/steamapps" ]]; then
            echo "$d"
            return 0
        fi
    done
    return 1
}

detect_proton() {
    if [[ -n "$PROTON_BIN" && -x "$PROTON_BIN" ]]; then
        echo "$PROTON_BIN"
        return 0
    fi
    local steam_dir
    steam_dir="$(detect_steam || true)"
    local candidates=(
        "$steam_dir/steamapps/common/Proton - Experimental/proton"
        "$steam_dir/steamapps/common/Proton 11.0/proton"
        "$steam_dir/steamapps/common/Proton 10.0/proton"
        "$steam_dir/steamapps/common/Proton 9.0 (Beta)/proton"
    )
    for c in "${candidates[@]}"; do
        if [[ -n "$c" && -x "$c" ]]; then
            echo "$c"
            return 0
        fi
    done
    return 1
}

to_win_path() {
    local p="$1"
    p="$(realpath -m "$p")"
    echo "Z:${p//\//\\}"
}

PROTON="$(detect_proton || true)"
if [[ -z "$PROTON" ]]; then
    echo "error: could not locate Proton Experimental." >&2
    echo "Pass --proton /path/to/Proton\\ -\\ Experimental/proton or set PROTON_PATH." >&2
    exit 1
fi

STEAM_DIR="$(detect_steam || echo "$HOME/.local/share/Steam")"
mkdir -p "$PREFIX"

export CARGO_TARGET_DIR="$TARGET_DIR"
export XWIN_CACHE_DIR="${XWIN_CACHE_DIR:-$HOME/.cache/xwin}"
export STEAM_COMPAT_DATA_PATH="$PREFIX"
export STEAM_COMPAT_CLIENT_INSTALL_PATH="$STEAM_DIR"
export WINEDEBUG="${WINEDEBUG:--all}"

PROTON_DIR="$(dirname "$PROTON")"
WINE_BIN="$PROTON_DIR/files/bin/wine64"
[[ -x "$WINE_BIN" ]] || WINE_BIN="$PROTON_DIR/files/bin/wine"
WINESERVER_BIN="$PROTON_DIR/files/bin/wineserver"

ensure_prefix() {
    if [[ ! -d "$PREFIX/pfx/drive_c/windows/system32" ]]; then
        echo "==> Initializing Proton prefix at $PREFIX ..."
        if command -v steam-run >/dev/null 2>&1; then
            steam-run "$PROTON" run cmd /c exit 0 >/dev/null
        else
            "$PROTON" run cmd /c exit 0 >/dev/null
        fi
    fi
}

run_in_proton() {
    local exe="$1"
    shift
    ensure_prefix
    local win_exe
    win_exe="$(to_win_path "$exe")"
    local wine_env=(
        "WINEPREFIX=$PREFIX/pfx"
        "WINEESYNC=1"
        "WINEFSYNC=1"
        "WINEDLLOVERRIDES=d3d12,d3d12core,dxgi=n"
        "VKD3D_SHADER_MODEL=${VKD3D_SHADER_MODEL:-6_6}"
    )
    local rc=0
    if command -v steam-run >/dev/null 2>&1; then
        env "${wine_env[@]}" steam-run "$WINE_BIN" "$win_exe" "$@" || rc=$?
        env "WINEPREFIX=$PREFIX/pfx" steam-run "$WINESERVER_BIN" -w || true
    else
        env "${wine_env[@]}" "$WINE_BIN" "$win_exe" "$@" || rc=$?
        env "WINEPREFIX=$PREFIX/pfx" "$WINESERVER_BIN" -w || true
    fi
    return "$rc"
}

find_test_bin() {
    local pkg="$1"
    shift
    cargo xwin test --no-run --locked --target x86_64-pc-windows-msvc -p "$pkg" "$@" --message-format=json \
        | python3 -c '
import json, sys
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    if msg.get("reason") == "compiler-artifact" and msg.get("executable"):
        print(msg["executable"])
' | tail -n 1
}

cd "$ROOT"

echo "==> Using Proton: $PROTON"
echo "==> Compat prefix: $PREFIX"
echo "==> 1/3 Cross-building hle-probe fixture (x86_64-pc-windows-msvc)"
PROBE_TARGET="$CARGO_TARGET_DIR/hle-probe"
cargo xwin build --target x86_64-pc-windows-msvc \
    --manifest-path "$ROOT/tests/fixtures/hle-probe/Cargo.toml" \
    --target-dir "$PROBE_TARGET"

PROBE_DLL="$PROBE_TARGET/x86_64-pc-windows-msvc/debug/hle_probe.dll"
if [[ ! -f "$PROBE_DLL" ]]; then
    echo "error: hle_probe.dll not found at $PROBE_DLL" >&2
    exit 1
fi
export VICTORY_HLE_PROBE_DLL="$(to_win_path "$PROBE_DLL")"
echo "    VICTORY_HLE_PROBE_DLL=$VICTORY_HLE_PROBE_DLL"

echo "==> 2/3 Cross-building & running victory-loader::load_probe under Proton"
LOAD_PROBE_EXE="$(find_test_bin victory-loader --test load_probe)"
run_in_proton "$LOAD_PROBE_EXE" --nocapture

echo "==> 3/3 Cross-building & running victory-loader lib tests (tls, threads) under Proton"
LOADER_LIB_EXE="$(find_test_bin victory-loader --lib)"
run_in_proton "$LOADER_LIB_EXE" --nocapture

if [[ "$MODE" == "all" ]]; then
    echo "==> Running victory-hle lib tests (xmem, host) under Proton"
    HLE_LIB_EXE="$(find_test_bin victory-hle --lib)"
    run_in_proton "$HLE_LIB_EXE" xmem::tests --nocapture
    run_in_proton "$HLE_LIB_EXE" host::imp::tests --nocapture

    echo "==> Running victory-gpu lib tests (watch/refresh, landings, warp) under Proton"
    GPU_LIB_EXE="$(find_test_bin victory-gpu --lib)"
    run_in_proton "$GPU_LIB_EXE" host::refresh_tests::refreshed_ranges_hold_title_memory --nocapture
    run_in_proton "$GPU_LIB_EXE" host::refresh_tests::unchanged_ranges_are_known --nocapture
    run_in_proton "$GPU_LIB_EXE" host::refresh_tests::landings_title_writes_and_light_refreshes_at_once --nocapture
    run_in_proton "$GPU_LIB_EXE" watch::tests::a_view_being_split_leaves_its_pages_unguarded_elsewhere --nocapture
    run_in_proton "$GPU_LIB_EXE" host::tests::warp_adapter_accepts_only_software --nocapture

    echo "==> Running victory-shader live D3D12 GPU tests under Proton (vkd3d-proton)"
    SHADER_LIB_EXE="$(find_test_bin victory-shader --lib --features host)"
    run_in_proton "$SHADER_LIB_EXE" emit::tests::valu_div_f32_sequence_executes_on_gpu --nocapture
    run_in_proton "$SHADER_LIB_EXE" emit::rect::tests::rectangles_are_drawn_whole --nocapture
fi

echo "==> Proton test run completed successfully."
