# clankerVI (`main` — RX 7900 XTX Hardware RT, Native FSR 3.1.6 & Phase 4 Direct Vulkan)

A high-performance NixOS / Steam Proton fork of [VIctory](https://github.com/Marvisak/VIctory), built on [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) (unified memory via patched RADV + `vkd3d-proton`) and Valhalla features (FidelityFX upscaling, Frame Generation, PC KBM / mouse look), tuned for the **AMD Radeon RX 7900 XTX** (RDNA 3) with end-to-end **hardware `RADV.bvh64` ray tracing**, **native RDNA 3 FSR 3.1.6**, and a zero-dependency **Direct Vulkan 1.4 (`victory-vk`) + Direct RDNA2 → SPIR-V 1.6** compiler suite.

> [!IMPORTANT]
> **No game files, dumps, caches, or third-party DLLs are stored in this repository.** See [docs/asset-policy.md](docs/asset-policy.md). Everything downloaded, compiled, or cached for Proton/drivers lives under `~/.cache/victory-xmem` (or `$VICTORY_XMEM_DIR`).

## Branches

| Branch | Focus | Status |
|---|---|---|
| **`main` / `vulkan-wip`** *(current)* | Hardware `RADV.bvh64` RT (`VICTORY_BVH_IN_PLACE=1`), native FSR `3.1.6`, 8T parallel refresh, 512-job indirect batches, F3 `RT:` HUD badge, and **Phase 4 Milestones 1–7** (`victory-vk` + Direct RDNA2 → SPIR-V 1.6 compiler) | Active default branch |
| **`xmem`** | Earlier Phases 1–3 unified-memory snapshot | Superseded by `main` / `vulkan-wip` |
| **`nixos`** | Legacy copying-memory NixOS Proton baseline (`VICTORY_LEARNED_ON_CARD=2` snapshots, `ntdll` `UFFD_WP`) | Archived baseline |

## Verified RX 7900 XTX Benchmarks (Native Rendered FPS, FG OFF)

Measured at **2560x1440** (Series X profile, FSR `3.1.6` scale `0.50`, `VICTORY_FIDELITYFX_FRAMEGEN=0` — counting only real rendered frames):

| Configuration | Real FPS | Frame Time | Notes |
|---|---:|---:|---|
| **RT OFF** (`8T` refresh, `512`-job batch, FSR `3.1.6`) | **`36.5–38.5 FPS`** (`6.2k–7.0k` draws)<br>**`33.6–35.9 FPS`** (`7.6k–8.1k` draws) | `26.0–27.4 ms`<br>`27.8–29.8 ms` | `FSR 3.1.6` saves **`5.45 ms/frame`** outdoors vs. emulated FSR `4.1.1` on RDNA 3 |
| **RT ON — Software BVH** (`VICTORY_HW_BVH=0`) | `3.5–3.7 FPS` | `271–289 ms` | Fallback shader-emulated BVH box/triangle math |
| **RT ON — HW `RADV.bvh64` + `VICTORY_BVH_IN_PLACE=1`** | **`30.6–31.7 FPS`** (`7.8k–8.0k` draws) | **`31.6–32.7 ms`** | **8.4× faster than SW BVH**; eliminates 126 ms page-fault sawtooth (`idle_ms = 0.0–0.1 ms`) |

## Key Implemented Features

### Hardware `RADV.bvh64` Ray Tracing & Performance
- **End-to-End HW Ray Tracing**: `victory-shader` (`bvh_hw_radv`, custom DXIL opcode `0x7001` + `USER_MEMORY_CARD`) → [patches/dxil-spirv.patch](patches/dxil-spirv.patch) (`OpExtInst "RADV.bvh64" 1`) → patched Mesa RADV ([patches/mesa.patch](patches/mesa.patch)) executing native `nir_bvh64_intersect_ray_amd`.
- **In-Place BVH Memory Mapping**: `--raytracing` enables `VICTORY_BVH_IN_PLACE=1` by default in [scripts/play-proton.sh](scripts/play-proton.sh), mapping BVH structures directly in card ReBAR unified memory (`held=0` CPU shadow copies).
- **Native RDNA 3 FSR `3.1.6` Selector**: `VICTORY_FSR_VERSION=3.1` default when `--fsr` is active ([crates/victory-hle/src/modules/fidelityfx.rs](crates/victory-hle/src/modules/fidelityfx.rs)) avoids emulated FSR 4.1 FP8 WMMA overhead on RDNA 3.
- **Parallel Refresh & Indirect Clamping Batches**:
  - `wide_threads()` scaled up to `8` threads (`VICTORY_WIDE_THREADS`, [crates/victory-gpu/src/shadow.rs](crates/victory-gpu/src/shadow.rs)) with `WIDE_PLAN_STEPS=1024`.
  - Indirect clamping compute batches doubled (`JOBS=512` in [crates/victory-gpu/src/indirect/batch.rs](crates/victory-gpu/src/indirect/batch.rs)); parallel warm jobs clamped to `2..=10` ([crates/victory-gpu/src/pipeline/prepared.rs](crates/victory-gpu/src/pipeline/prepared.rs)).
- **F3 HUD Overlay (`RT:` Badge)**: [crates/victory-gpu/src/host/panel.rs](crates/victory-gpu/src/host/panel.rs) shows `RT:ON (HW)`, `RT:ON`, or `RT:OFF` (`RT:HW`/`ON`/`OFF` in compact mode) directly next to `FG:`.

### Phase 4: Direct Vulkan 1.4 (`victory-vk`) & RDNA2 → SPIR-V 1.6 Compiler (Milestones 1–7)
- **`crates/victory-vk`** *(zero external runtime crates)*:
  - Dynamic Vulkan 1.4 C ABI loader (`ffi.rs`: `libvulkan.so.1` / `vulkan-1.dll`), `VkDeviceContext` (`timelineSemaphore`, `bufferDeviceAddress`, `synchronization2`, `dynamicRendering`, descriptor indexing), and persistently mapped `BdaBuffer` (`device.rs`).
  - Lock-free `ThreadCommandPool` (`pool.rs`) & `VkCommandEncoder` + `VkPipelineCache` (`encoder.rs`) with `draw_indirect`, `draw_indexed_indirect`, `dispatch_indirect`, `bind_index_buffer`, `copy_buffer`, and `compute_to_indirect_barrier()`.
  - `RenderTarget` + `GraphicsPipeline` (`render.rs`), `BindlessHeap` (`descriptors.rs`), and live `VkSwapchain` (`VK_KHR_swapchain` WSI images, views, and binary sync semaphores in `swapchain.rs`).
- **`crates/victory-shader/src/spirv/`** *(zero external crates)*:
  - SPIR-V 1.6 module builder (`builder.rs`) with `PhysicalStorageBuffer64`, entry-block `Function` register variables, structured `OpSelectionMerge`/`OpLoopMerge` CFG, `Workgroup` LDS, `OpControlBarrier`, `OpAtomic*`, `OpGroupNonUniformBroadcastFirst`, and `GLSL.std.450` math/half-float packing.
  - Direct GFX10/RDNA2 → SPIR-V 1.6 compiler (`mod.rs`, `ir_bridge.rs`) supporting loops/branches, LDS + barriers, global atomics, inline `image_bvh64_intersect_ray` → `RADV.bvh64`, native `emit_indirect_clamp_compute`, and BDA vertex/fragment emitters (`graphics.rs`), validated via `spirv-val --target-env vulkan1.4`.
  - Benchmarked live on RX 7900 XTX (`rdna2_compiler_suite`): compiles compute kernels in **~106 µs** and executes 1M FMA elements in **0.33 ms** (`10,000` parallel draws recorded across 4 threads in `1.1–4.9 ms`).
- **Scope Note**: The D3D12/`vkd3d-proton` runtime still handles full-game title D3D12 playback today (`VICTORY_BACKEND=vulkan` initializes `victory-vk` alongside D3D12); routing the entire title command stream exclusively through `victory-vk` is ongoing Phase 4 work.

## Quick Start (NixOS / Proton)

Enter `nix-shell` once for builds/tests, or run `./scripts/launch.sh` directly.

```sh
# 1. Build patched RADV 26.3.1 + dxil-spirv/vkd3d-proton + DXVK DLLs (cached outside repo)
nix-shell --run "./scripts/build-proton.sh --drivers"

# 2. Cross-build victory.exe (x86_64-pc-windows-msvc release profile)
nix-shell --run "./scripts/build-proton.sh --profile release"

# 3. Launch the dark-mode GUI launcher (Play, warm-up progress bar, FSR/RT/Backend toggles)
./scripts/launch.sh
```

### Run Live RX 7900 XTX Vulkan 1.4 & SPIR-V 1.6 Tests

```sh
# Validate shader & SPIR-V 1.6 modules via spirv-val --target-env vulkan1.4
nix-shell --run "cargo test -p victory-shader --lib"

# Execute live RX 7900 XTX tests (10k draws, dynamicRendering, indirect clamp, hw_bvh64, CFG/LDS/atomics)
VK_DRIVER_FILES="$HOME/.cache/victory-xmem/data/radeon_icd.json" \
  nix-shell --run "cargo test -p victory-vk -- --nocapture"
```

### CLI Launch Example

```sh
./scripts/play-proton.sh \
  --exe /path/to/game_scarlett_master.exe \
  --res 2560x1440 \
  --build release \
  --console x \
  --fsr --raytracing \
  --more VICTORY_FIDELITYFX_FRAMEGEN=0 \
  --more VICTORY_FFX_SCALE=0.50 \
  --more 'VICTORY_KEYS=20:Enter,25:Enter,30:Enter,35:Enter,40:Enter'
```

See [docs/proton.md](docs/proton.md) for full Proton wrapper and debugging details.

## Third-Party DLLs

Place user-supplied DLLs under `$VICTORY_XMEM_DIR/dlls/` (default `~/.cache/victory-xmem/dlls/`), never inside the git repo:

| File | Needed for |
|---|---|
| `dxgi.dll` (DXVK 3.1.1+ `x64`) | Always |
| `d3dcompiler_47.dll`, `dxil.dll` | Always / DXC shader compilation |
| `fidelityfx/amd_fidelityfx_upscaler_dx12.dll`, `fidelityfx/amd_fidelityfx_framegeneration_dx12.dll` | FSR 3.1.6 / Frame Generation |
| `fsr4/amdxc64.dll`, `fsr4/amdxcffx64.dll` | Optional FSR `4.1` override |

## Key Environment Variables

| Variable | Purpose |
|---|---|
| `VICTORY_FSR_VERSION` | FidelityFX upscaler provider: `3.1` (default with `--fsr`, fast native RDNA 3), `4.1`, or `any` |
| `VICTORY_FFX_SCALE` | Internal FSR render scale factor (e.g. `0.50` = 720p→1440p) |
| `VICTORY_FIDELITYFX_FRAMEGEN` | `0` (native frames only) or `1` (enable Frame Generation) |
| `VICTORY_BVH_BUILDER` / `VICTORY_HW_BVH` / `VICTORY_BVH_IN_PLACE` | Ray tracing control (`--raytracing` sets `BVH_BUILDER=1`, `BVH_IN_PLACE=1`, and auto-enables `RADV.bvh64` HW BVH) |
| `VICTORY_WIDE_THREADS` | CPU shadow-memory refresh worker count (default `(cpus/2).clamp(4, 8)`) |
| `VICTORY_WARM_JOBS` | Parallel `victory.exe warm` cache worker count (default `2..=10`) |
| `VICTORY_KEYS` | Timed auto key presses after boot (e.g. `20:Enter,25:Enter,30:Enter`) |
| `VICTORY_BACKEND` | `d3d12` (default) or `vulkan` (initializes `victory-vk` Vulkan 1.4 backend alongside runtime) |
| `VICTORY_VRAM_ROOM_MB` | Explicit VRAM budget passed to `um/residency.rs` (`14336`, `16384`, `18432`, or unset/`Auto`) |
| `VICTORY_D3D12_ADAPTER` | Preferred GPU substring (e.g. `7900 XTX`) |
| `VICTORY_LOG` | Tracing filter (e.g. `warn,stats=info,victory_gpu::host=info`) |

## License & Credits

GPL-3.0-or-later ([LICENSE](LICENSE)). Derived from:
- [VIctory](https://github.com/Marvisak/VIctory) by Marvisak & contributors
- [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) by lobomfz ([docs/README-xmem.md](docs/README-xmem.md))
- Valhalla fork features by Slaktarn (FidelityFX FSR 4 / Frame Generation / mouse look)

This repository is not affiliated with Microsoft, AMD, Valve, or any game publisher. Use only with titles you own.
