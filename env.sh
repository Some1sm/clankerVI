root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
[ -f "$root/run.conf" ] && source "$root/run.conf"
state=$root/local
export WINEPREFIX=$state/prefix
export WINEDEBUG=${WINEDEBUG:--all}
export WINEFSYNC=${WINEFSYNC:-1}
export GLIBC_TUNABLES=${GLIBC_TUNABLES:-glibc.pthread.rseq=0}
export VK_DRIVER_FILES=$root/deps/mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json
export MESA_SHADER_CACHE_DIR=$state/mesa-cache
export VKD3D_SHADER_CACHE_PATH=$state/vkd3d-cache

# Auto-detect Proton (matches the tested Proton-CachyOS / GE-Proton setup) unless
# USE_SYSTEM_WINE=1 is set. Users can also set PROTON=/path/to/proton in run.conf.
PROTON_DIR=""
if [ "${USE_SYSTEM_WINE:-0}" != 1 ]; then
  if [ -n "${PROTON:-}" ] && [ -x "$PROTON/files/bin/wine" ]; then
    PROTON_DIR="$PROTON"
  else
    for cand in \
      /usr/share/steam/compatibilitytools.d/proton-cachyos-slr \
      "$HOME/.local/share/Steam/compatibilitytools.d"/GE-Proton* \
      "$HOME/.local/share/Steam/steamapps/common/Proton - Experimental" \
      "$HOME/.local/share/Steam/steamapps/common"/Proton*; do
      if [ -x "$cand/files/bin/wine" ]; then
        PROTON_DIR="$cand"
        break
      fi
    done
  fi
fi

if [ -n "$PROTON_DIR" ]; then
  export PROTON_DIR
  export WINE_BIN="$PROTON_DIR/files/bin/wine"
  export WINESERVER_BIN="${PATCHED_WINESERVER:-$PROTON_DIR/files/bin/wineserver}"
  export WINE_LIB_DIR="$PROTON_DIR/files/lib/x86_64-linux-gnu"
  if [ -d "$WINE_LIB_DIR" ]; then
    export LD_LIBRARY_PATH="$WINE_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  fi
else
  export WINE_BIN="$(command -v wine 2>/dev/null || echo wine)"
  export WINESERVER_BIN="${PATCHED_WINESERVER:-$(command -v wineserver 2>/dev/null || echo wineserver)}"
fi

win() { printf 'Z:%s' "${1//\//\\}"; }
