{ pkgs ? import <nixpkgs> {} }:

let
  py = pkgs.python3.withPackages (ps: [
    ps.mako
    ps.pyyaml
    ps.packaging
    ps.tkinter
  ]);
in
pkgs.mkShell {
  name = "victory-proton-dev";

  packages = with pkgs; [
    rustup
    cargo-xwin
    llvmPackages.clang
    llvmPackages.lld
    llvmPackages.llvm
    pkg-config
    py
    git
    curl
    unzip
    cmake
    meson
    ninja
    bison
    flex
    glslang
    shaderc
    spirv-tools
    directx-shader-compiler
    pkgsCross.mingwW64.stdenv.cc
    wineWow64Packages.staging
    libdrm
    wayland
    wayland-protocols
    wayland-scanner
    libx11
    libxcb
    libxrandr
    libxshmfence
    libxxf86vm
    xorgproto
    expat
    zstd
    elfutils
    zlib
    vulkan-loader
  ];

  # Keep the build target path short (for blake3) and under $HOME/.cache so
  # NixOS's steam-run FHS sandbox can see compiled binaries and prefixes.
  shellHook = ''
    export CARGO_TARGET_DIR="''${CARGO_TARGET_DIR:-$HOME/.cache/vt-win}"
    export XWIN_CACHE_DIR="''${XWIN_CACHE_DIR:-$HOME/.cache/xwin}"
    export MINGW_PTHREADS_LIB="${pkgs.pkgsCross.mingwW64.windows.pthreads}/lib"
    export LD_LIBRARY_PATH="${pkgs.vulkan-loader}/lib:${pkgs.libxcb}/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    echo "VIctory-xmem Proton cross-build shell ready."
    echo "  Build victory.exe     : ./scripts/build-proton.sh"
    echo "  Build patched drivers : ./scripts/build-proton.sh --drivers"
    echo "  Run hle-probe test    : ./scripts/test-proton.sh --probe-only"
    echo "  Run full tests        : ./scripts/test-proton.sh --all"
  '';
}
