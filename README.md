# clankerVI (`xmem` — Unified-Memory NixOS / Proton Runtime)

A performance-focused NixOS / Steam Proton fork of [VIctory](https://github.com/Marvisak/VIctory), built on [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) (unified memory via patched RADV + vkd3d-proton) and Valhalla features (FSR 4, FidelityFX Frame Generation, mouse look), optimized specifically for the **AMD Radeon RX 7900 XTX** (RDNA 3) on NixOS.

> [!IMPORTANT]
> **No game files, dumps, caches, or third-party DLLs are stored in this repository.** See [docs/asset-policy.md](docs/asset-policy.md). Everything downloaded, compiled, or cached for Proton/drivers lives under `~/.cache/victory-xmem` (or `$VICTORY_XMEM_DIR`).

## Branches

| Branch | Focus | Status |
|---|---|---|
| **`xmem`** *(this branch)* | **Phases 1–3** unified-memory RX 7900 XTX runtime (patched RADV 26.3.1 `phys-split`, unlocked Frame Gen in `release`, async command-list recycler, 12-thread thin lists, Tkinter GUI launcher) | Recommended stable gameplay branch |
| **`vulkan-wip`** | **Phase 4** direct Vulkan 1.4 backend (`victory-vk`) + RDNA2 → SPIR-V 1.6 emitter on top of Phases 1–3 | Active Phase 4 R&D branch |
| **`main` / `nixos`** | Legacy copying-memory NixOS Proton fork (Waves 12–33, `VICTORY_LEARNED_ON_CARD=2` snapshots, `ntdll` `UFFD_WP` write-watch) | Archived / pre-xmem baseline |

## Key Optimizations (Phases 1–3)

- **Patched RADV 26.3.1 + Zero-Copy Unified Memory (`um/residency.rs`)**:
  - Updated `linux/patches/mesa.patch` with PR #40 `phys-split` support so the title's shared CPU/GPU pages map straight into RADV without per-frame copies.
  - Configurable VRAM headroom via `VICTORY_VRAM_ROOM_MB` (`Auto`, `14336`, `16384`, `18432`) and tuned `WAVE=2 / MOST=384` residency ramp.
- **Phase 1 — Unlocked FidelityFX Frame Generation in `release`**:
  - `VICTORY_FIDELITYFX_FRAMEGEN=1` enabled in `release` builds (`victory-gpu/src/framegen.rs` + `compose.rs`) with FSR 4 upscaling and HUD/UI composition fixes.
- **Phase 3 — Lockless Parallel Recording & Submission Coalescing**:
  - `victory-recycle` (`victory-gpu/src/list/`): async background command-list recycler moving command-list `Reset`/`Release` overhead off the main recording thread.
  - Wider submission coalescing `joins()` `(24, 128)` and `list::thin` tuned to `CHUNK=2048` across `12` worker threads (`victory-gpu/src/list.rs`).
  - Atomic `scripts/build-proton.sh` binary staging so updates never leave partial binaries.
- **Dark-Mode GUI Launcher** ([scripts/launch.sh](scripts/launch.sh), [scripts/launcher.py](scripts/launcher.py)):
  - Presets for resolution, `release`/`diag` build, Series X / Series S console profile, `VICTORY_VRAM_ROOM_MB`, FSR 4, Frame Generation, and Ray Tracing.
  - Live pipeline warm-up progress bar with percentage + ETA, real-time VRAM residency readout, and integrated log viewer.

## Requirements

- **AMD Radeon GPU with Resizable BAR enabled** (targeted/tested on **RX 7900 XTX**; also supports RDNA 3 / RDNA 4).
- **NixOS** (or Linux with `nix-shell`) + Steam Proton and **32 GB RAM**.
- Required third-party DLLs supplied externally under `$VICTORY_XMEM_DIR/dlls/` (default `~/.cache/victory-xmem/dlls/`).

## Quick Start

```sh
# 1. Build patched RADV 26.3.1 + vkd3d-proton + DXVK + VKD3D DLLs (cached outside repo)
nix-shell --run "./scripts/build-proton.sh --drivers"

# 2. Cross-build victory.exe (x86_64-pc-windows-msvc release profile)
nix-shell --run "./scripts/build-proton.sh --profile release"

# 3. Open the dark-mode GUI launcher
./scripts/launch.sh
```

### CLI Launch Example

```sh
./scripts/play-proton.sh \
  --exe /path/to/game_scarlett_master.exe \
  --res 2560x1440 \
  --build release \
  --console x \
  --fsr --fg
```

See [INSTALL.md](INSTALL.md) and [docs/proton.md](docs/proton.md) for full setup and debugging instructions.

## Third-Party DLLs

Place user-supplied DLLs under `$VICTORY_XMEM_DIR/dlls/` (never committed):

| File | Needed for |
|---|---|
| `dxgi.dll` (DXVK 3.1.1+ `x64`) | Always |
| `d3dcompiler_47.dll`, `dxil.dll` | Always / DXC shader compilation |
| `fidelityfx/amd_fidelityfx_upscaler_dx12.dll`, `fidelityfx/amd_fidelityfx_framegeneration_dx12.dll` | FSR / Frame Generation |
| `fsr4/amdxc64.dll`, `fsr4/amdxcffx64.dll` | FSR 4 |

## Key Environment Variables

| Variable | Purpose |
|---|---|
| `VICTORY_VRAM_ROOM_MB` | Explicit VRAM budget passed to `um/residency.rs` (`14336`, `16384`, `18432`, or unset/`Auto`) |
| `VICTORY_D3D12_ADAPTER` | Preferred GPU substring (e.g. `7900 XTX`) |
| `VICTORY_FIDELITYFX_FRAMEGEN` | `1` enables FidelityFX Frame Generation (requires `VICTORY_UPSCALER=7`) |
| `VICTORY_BVH_BUILDER` | `1` enables experimental ray tracing |
| `VICTORY_LOG` | Tracing filter (e.g. `warn,victory_gpu::um=info`) |

## License & Credits

GPL-3.0-or-later ([LICENSE](LICENSE)). Derived from:
- [VIctory](https://github.com/Marvisak/VIctory) by Marvisak & contributors
- [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) by lobomfz ([docs/README-xmem.md](docs/README-xmem.md))
- Valhalla fork features by Slaktarn (FidelityFX FSR 4 / Frame Generation / mouse look)

This repository is not affiliated with Microsoft, AMD, Valve, or any game publisher. Use only with titles you own.
