#!/usr/bin/env bash
# Launch VIctory (Valhalla-xmem base) on Linux via Steam Proton + patched RADV/vkd3d-proton.
#
# Usage:
#   ./scripts/play-proton.sh --exe /path/to/title.exe [options]
#   ./scripts/play-proton.sh --config
#   ./scripts/play-proton.sh --shaders /path/to/shaders.rpf ...
#
# Options:
#   --exe <path>         Path to title executable (Linux path; converted to Z:\...)
#   --res WxH            Output resolution (e.g. 1920x1080, 2560x1440; default: 1920x1080)
#   --fsr                Enable PC AMD FidelityFX upscaler (VICTORY_UPSCALER=7)
#   --fg                 Enable AMD FidelityFX frame generation (implies --fsr)
#   --safe               Disable aggressive async/stand-in overrides for debugging
#   --vkback             Use native Vulkan backend (target/vkback/victory-vkback.exe + libvkback_unix.so)
#   --raytracing         Enable ray-traced indirect light (VICTORY_BVH_BUILDER=1, VKD3D_CONFIG+=dxr)
#   --build diag|release Which victory.exe build to run (default: release if present, else diag)
#   --console x|s        Console profile: series-x (default) or series-s
#   --dry-run            Prepare and bind imports only (omit --execute)
#   --proton <path>      Explicit path to Proton's `proton` executable
#   --prefix <dir>       Wine/Proton compatdata prefix (default: ~/.local/share/victory-proton)
#   --more KEY=VAL       Extra environment variable (repeatable)
#   --config             Run `victory.exe config` under Proton
#   --shaders <paths...> Run `victory.exe shaders <paths...>` under Proton
#   --warm               Run `victory.exe warm --used` under Proton
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
XMEM_DIR="${VICTORY_XMEM_DIR:-$HOME/.cache/victory-xmem}"
EXE=""
SAFE=0
VKBACK=0
RAYTRACING=0
FSR=0
FG=0
RES="${VICTORY_OUTPUT:-1920x1080}"
BUILD=""
CONSOLE="series-x"
DRY_RUN=0
PROTON_BIN="${PROTON_PATH:-}"
PREFIX="${VICTORY_PROTON_PREFIX:-$HOME/.local/share/victory-proton}"
ACTION="run"
EXTRA_ARGS=()
MORE_ENVS=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        --exe)
            EXE="$2"
            shift 2
            ;;
        --res)
            RES="$2"
            shift 2
            ;;
        --fsr)
            FSR=1
            shift
            ;;
        --fg)
            FG=1
            FSR=1
            shift
            ;;
        --safe)
            SAFE=1
            shift
            ;;
        --vkback)
            VKBACK=1
            shift
            ;;
        --raytracing)
            RAYTRACING=1
            shift
            ;;
        --build|--profile)
            BUILD="$2"
            shift 2
            ;;
        --console)
            case "$2" in
                x|series-x) CONSOLE="series-x" ;;
                s|series-s) CONSOLE="series-s" ;;
                *) echo "Invalid --console: $2" >&2; exit 1 ;;
            esac
            shift 2
            ;;
        --dry-run)
            DRY_RUN=1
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
        --more)
            MORE_ENVS+=("$2")
            shift 2
            ;;
        --config)
            ACTION="config"
            shift
            ;;
        --warm)
            ACTION="warm"
            shift
            ;;
        --shaders)
            ACTION="shaders"
            shift
            while [[ $# -gt 0 && "$1" != --* ]]; do
                EXTRA_ARGS+=("$1")
                shift
            done
            ;;
        -h|--help)
            sed -n '2,25p' "$0"
            exit 0
            ;;
        *)
            if [[ "$ACTION" == "run" && -z "$EXE" && "$1" != --* ]]; then
                EXE="$1"
                shift
            else
                echo "Unknown argument: $1" >&2
                exit 1
            fi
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
    p="$(realpath -s -m "$p")"
    echo "Z:${p//\//\\}"
}

if [[ -z "$BUILD" ]]; then
    if [[ -f "$ROOT/target/release/victory.exe" ]]; then
        BUILD="release"
    else
        BUILD="diag"
    fi
fi
if (( VKBACK == 1 )); then
    VICTORY_EXE="$ROOT/target/vkback/victory-vkback.exe"
    if [[ ! -f "$VICTORY_EXE" ]]; then
        echo "error: $VICTORY_EXE not found. Build it first with: nix-shell --run './scripts/build-vkback.sh'" >&2
        exit 1
    fi
else
    VICTORY_EXE="$ROOT/target/$BUILD/victory.exe"
    if [[ ! -f "$VICTORY_EXE" ]]; then
        echo "error: $VICTORY_EXE not found. Build it first with: ./scripts/build-proton.sh --profile $BUILD" >&2
        exit 1
    fi
fi

PROTON="$(detect_proton || true)"
if [[ -z "$PROTON" ]]; then
    echo "error: could not locate Proton Experimental. Pass --proton /path/to/proton." >&2
    exit 1
fi

# Check Linux vm.max_map_count (xmem maps up to ~100,000 64 KiB physical-page views).
if [[ -r /proc/sys/vm/max_map_count ]]; then
    MAP_COUNT="$(cat /proc/sys/vm/max_map_count)"
    if (( MAP_COUNT < 1048576 )); then
        echo "WARNING: vm.max_map_count is $MAP_COUNT (recommended >= 2147483642 for VIctory-xmem)." >&2
        echo "  Temporary fix: sudo sysctl -w vm.max_map_count=2147483642" >&2
        echo "  NixOS fix    : boot.kernel.sysctl.\"vm.max_map_count\" = 2147483642;" >&2
    fi
fi

ulimit -n 524288 2>/dev/null || ulimit -n 65536 2>/dev/null || true

STEAM_DIR="$(detect_steam || echo "$HOME/.local/share/Steam")"
mkdir -p "$PREFIX"

export STEAM_COMPAT_DATA_PATH="$PREFIX"
export STEAM_COMPAT_CLIENT_INSTALL_PATH="$STEAM_DIR"

# Patched RADV + vkd3d-proton for xmem unified memory.
RADV_SO="$XMEM_DIR/drivers/mesa/lib/libvulkan_radeon.so"
VKD3D_DLL="$XMEM_DIR/drivers/vkd3d/d3d12.dll"
VKD3D_CORE="$XMEM_DIR/drivers/vkd3d/d3d12core.dll"
if [[ -f "$RADV_SO" ]]; then
    mkdir -p "$XMEM_DIR/data"
    printf '{\n    "ICD": {\n        "api_version": "1.4.363",\n        "library_arch": "64",\n        "library_path": "%s"\n    },\n    "file_format_version": "1.0.1"\n}\n' \
        "$RADV_SO" > "$XMEM_DIR/data/radeon_icd.json"
    export VK_DRIVER_FILES="$XMEM_DIR/data/radeon_icd.json"
else
    echo "WARNING: Patched RADV not found at $RADV_SO." >&2
    echo "  Run: nix-shell --run './scripts/build-proton.sh --drivers' to enable xmem unified memory." >&2
fi

export VKD3D_SHADER_MODEL="${VKD3D_SHADER_MODEL:-6_6}"
export MESA_SHADER_CACHE_MAX_SIZE="${MESA_SHADER_CACHE_MAX_SIZE:-12G}"
export RADV_PERFTEST="${RADV_PERFTEST:-pswave32,gewave32}"
if (( VKBACK == 1 )); then
    export VICTORY_UMEM_SO="$ROOT/target/vkback/libvkback_unix.so"
    export VKB_TRANSLATE_DIR="$ROOT/target/vkback/translate-dir"
    export VKB_DXIL_PROBE="$ROOT/target/vkback/dxil-probe"
    export VICTORY_SHADER_LOOP_LIMIT="${VICTORY_SHADER_LOOP_LIMIT:-4096}"
    export VICTORY_DIRECT_BDA="${VICTORY_DIRECT_BDA:-1}"
    export VICTORY_SKIP_BUFFER_BOUNDS="${VICTORY_SKIP_BUFFER_BOUNDS:-1}"
    export VICTORY_PORT_DESCRIPTORS="${VICTORY_PORT_DESCRIPTORS:-1}"
    export VICTORY_PORT_DESCRIPTORS_CHECK="${VICTORY_PORT_DESCRIPTORS_CHECK:-4}"
    export VICTORY_PORT_DESCRIPTORS_EVERY="${VICTORY_PORT_DESCRIPTORS_EVERY:-16}"
    export VKB_REC_THREADS="${VKB_REC_THREADS:-8}"
    export VKB_REFRESH_MS="${VKB_REFRESH_MS:-0.25}"
    export MESA_VK_WSI_PRESENT_MODE="${MESA_VK_WSI_PRESENT_MODE:-immediate}"
    export VKB_LIVE_DIR="${VKB_LIVE_DIR:-$XMEM_DIR/vkback-live}"
    export VKB_LIVE_LOG="${VKB_LIVE_LOG:-$VKB_LIVE_DIR/vk.log}"
    mkdir -p "$VKB_LIVE_DIR"
else
    export VICTORY_WARM_SKIP="${VICTORY_WARM_SKIP:-1}"
    export VICTORY_SKIP_MEM_FAULTS="${VICTORY_SKIP_MEM_FAULTS:-0}"
    export VICTORY_DIRECT_RECORD_SLOT="${VICTORY_DIRECT_RECORD_SLOT:-0}"
    export VICTORY_SKIP_BUFFER_BOUNDS="${VICTORY_SKIP_BUFFER_BOUNDS:-0}"
fi
export GLIBC_TUNABLES="${GLIBC_TUNABLES:-glibc.pthread.rseq=0}"

# Valhalla-xmem defaults (mouse look, stats panel, frame pacing, unified pad).
export VICTORY_OUTPUT="$RES"
export VICTORY_FRAME_INTERVAL_MS="${VICTORY_FRAME_INTERVAL_MS:-0}"
export VICTORY_KBM_PC="${VICTORY_KBM_PC:-1}"
export VICTORY_NATIVE_INPUT="${VICTORY_NATIVE_INPUT:-0}"
export VICTORY_ONE_PAD="${VICTORY_ONE_PAD:-1}"
export VICTORY_PANEL="${VICTORY_PANEL:-1}"
export VICTORY_AMBIENT="${VICTORY_AMBIENT:-0.8}"
export VICTORY_SLEEP0_YIELD="${VICTORY_SLEEP0_YIELD:-1}"
export VICTORY_HOT_OPEN="${VICTORY_HOT_OPEN:-4}"

if (( SAFE == 1 )); then
    export VICTORY_BVH_BUILDER=0
    export VICTORY_FIDELITYFX_FRAMEGEN=0
    export VICTORY_DSP_CONVOLVE=0
else
    export VICTORY_BVH_BUILDER="${VICTORY_BVH_BUILDER:-0}"
fi

if (( RAYTRACING == 1 )); then
    export VICTORY_BVH_BUILDER=1
    export VICTORY_BVH_IN_PLACE="${VICTORY_BVH_IN_PLACE:-1}"
    export VICTORY_HW_BVH="${VICTORY_HW_BVH:-1}"
    export VKD3D_CONFIG="${VKD3D_CONFIG:+${VKD3D_CONFIG},}dxr"
fi

if (( FSR == 1 )); then
    if (( VKBACK == 1 )); then
        export VICTORY_UPSCALER="${VICTORY_UPSCALER:-6}"
        export VICTORY_RENDER_SCALE="${VICTORY_RENDER_SCALE:-0.6667}"
    else
        FFX_DIR="$XMEM_DIR/dlls/fidelityfx"
        if [[ ! -f "$FFX_DIR/amd_fidelityfx_upscaler_dx12.dll" ]]; then
            echo "WARNING: $FFX_DIR/amd_fidelityfx_upscaler_dx12.dll not found; FidelityFX upscaler may fall back." >&2
        fi
        export VICTORY_FIDELITYFX_DIR="${VICTORY_FIDELITYFX_DIR:-$(to_win_path "$FFX_DIR")}"
        export VICTORY_UPSCALER="${VICTORY_UPSCALER:-7}"
        export VICTORY_FSR_VERSION="${VICTORY_FSR_VERSION:-3.1}"
        export VICTORY_FFX_SCALE="${VICTORY_FFX_SCALE:-0.50}"
        if [[ -f "$XMEM_DIR/dlls/fsr4/amdxc64.dll" && -f "$XMEM_DIR/dlls/fsr4/amdxcffx64.dll" ]]; then
            if [[ "${VICTORY_FSR_VERSION}" == 3* ]]; then
                export FSR4_UPGRADE="${FSR4_UPGRADE:-0}"
            else
                export FSR4_UPGRADE="${FSR4_UPGRADE:-1}"
            fi
        fi
        if (( FG == 1 )); then
            export VICTORY_FIDELITYFX_FRAMEGEN=1
            export VICTORY_FG_SYNC="${VICTORY_FG_SYNC:-0}"
        fi
    fi
fi

for kv in "${MORE_ENVS[@]}"; do
    export "$kv"
done

if (( FSR == 1 )) && [[ "${VICTORY_FSR_VERSION:-}" == 3* ]] && [[ "${FSR4_UPGRADE:-1}" == "1" ]]; then
    export FSR4_UPGRADE=0
fi

WIN_VICTORY="$(to_win_path "$VICTORY_EXE")"
CMD_ARGS=()
case "$ACTION" in
    config)
        CMD_ARGS=(config)
        ;;
    warm)
        CMD_ARGS=(warm --used)
        ;;
    shaders)
        CMD_ARGS=(shaders)
        for p in "${EXTRA_ARGS[@]}"; do
            CMD_ARGS+=("$(to_win_path "$p")")
        done
        ;;
    run)
        if [[ -z "$EXE" ]]; then
            echo "error: --exe <path> is required for run mode." >&2
            exit 1
        fi
        if [[ ! -f "$EXE" ]]; then
            echo "error: title executable not found: $EXE" >&2
            exit 1
        fi
        CMD_ARGS=(run "$(to_win_path "$EXE")" --console "$CONSOLE")
        if (( DRY_RUN == 0 )); then
            CMD_ARGS+=(--execute)
        fi
        ;;
esac

cd "$ROOT"
PROTON_DIR="$(dirname "$PROTON")"
WINE_BIN="$PROTON_DIR/files/bin/wine64"
[[ -x "$WINE_BIN" ]] || WINE_BIN="$PROTON_DIR/files/bin/wine"

if [[ ! -d "$PREFIX/pfx/drive_c/windows/system32" ]]; then
    echo "==> Initializing Proton prefix at $PREFIX ..."
    if command -v steam-run >/dev/null 2>&1; then
        steam-run "$PROTON" run cmd /c exit 0 >/dev/null
    else
        "$PROTON" run cmd /c exit 0 >/dev/null
    fi
fi

SYS32="$PREFIX/pfx/drive_c/windows/system32"
for dll in "$VKD3D_DLL" "$VKD3D_CORE" "$XMEM_DIR/dlls/d3dcompiler_47.dll" "$XMEM_DIR/dlls/dxil.dll"; do
    if [[ -f "$dll" ]]; then
        base="$(basename "$dll")"
        cmp -s "$dll" "$SYS32/$base" || cp -f "$dll" "$SYS32/$base"
    fi
done
if [[ -f "$XMEM_DIR/dlls/dxil.dll" ]]; then
    export VICTORY_DXIL="${VICTORY_DXIL:-$(to_win_path "$XMEM_DIR/dlls/dxil.dll")}"
fi
if (( FSR == 1 )) && [[ -d "$XMEM_DIR/dlls/fsr4" ]]; then
    for f in amdxc64.dll amdxcffx64.dll; do
        if [[ -f "$XMEM_DIR/dlls/fsr4/$f" ]]; then
            cmp -s "$XMEM_DIR/dlls/fsr4/$f" "$SYS32/$f" || cp -f "$XMEM_DIR/dlls/fsr4/$f" "$SYS32/$f"
        fi
    done
fi

export WINEPREFIX="$PREFIX/pfx"
export WINEESYNC=1
export WINEFSYNC=1
export WINEDEBUG="${WINEDEBUG:--all}"
export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:+${WINEDLLOVERRIDES};}d3d12,d3d12core,dxgi=n;d3dcompiler_47,dxil=n,b"

echo "==> Proton : $PROTON"
echo "==> Prefix : $PREFIX"
echo "==> RADV   : ${VK_DRIVER_FILES:-system default (xmem disabled)}"
echo "==> Launch : $WIN_VICTORY ${CMD_ARGS[*]}"

if command -v steam-run >/dev/null 2>&1; then
    exec steam-run "$WINE_BIN" "$WIN_VICTORY" "${CMD_ARGS[@]}"
else
    exec "$WINE_BIN" "$WIN_VICTORY" "${CMD_ARGS[@]}"
fi
