# clankerVI (`vulkan-wip` — Direct Vulkan 1.4 + Unified Memory)

A performance-focused NixOS / Steam Proton fork of [VIctory](https://github.com/Marvisak/VIctory), built on [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) (unified memory via patched RADV + vkd3d-proton) and Valhalla features (FSR 4, FidelityFX Frame Generation, mouse look), targeting the **AMD Radeon RX 7900 XTX** (RDNA 3) alongside a zero-dependency **Direct Vulkan 1.4 backend (`victory-vk`)** and **RDNA2 → SPIR-V 1.6** compiler foundation.

> [!IMPORTANT]
> **No game files, dumps, caches, or third-party DLLs are stored in this repository.** See [docs/asset-policy.md](docs/asset-policy.md). Everything downloaded, compiled, or cached for Proton/drivers lives under `~/.cache/victory-xmem` (or `$VICTORY_XMEM_DIR`).

## Branches

| Branch | Focus | Status |
|---|---|---|
| **`vulkan-wip`** *(this branch)* | **Phase 4 Milestones 1–3** (Direct Vulkan 1.4 `victory-vk`, RDNA2 → SPIR-V 1.6 compute + graphics, `dynamicRendering`, bindless heaps) on top of Phases 1–3 | Active R&D + playable runtime (compute & graphics validated on RX 7900 XTX) |
| **`xmem`** | **Phases 1–3** unified-memory RX 7900 XTX runtime (patched RADV 26.3.1 `phys-split`, unlocked Frame Gen in `release`, async command-list recycler, 12-thread thin lists, Tkinter GUI launcher) | Recommended stable gameplay branch |
| **`main` / `nixos`** | Legacy copying-memory NixOS Proton fork (Waves 12–33, `VICTORY_LEARNED_ON_CARD=2` snapshots, `ntdll` `UFFD_WP` write-watch) | Archived / pre-xmem baseline |

## What Is Built on `vulkan-wip`

### Phase 4: Direct Vulkan 1.4 Foundation (Milestones 1–3)
- **`crates/victory-vk`** *(zero external runtime crates)*:
  - Dynamic Vulkan 1.4 C ABI loader (`libvulkan.so.1` via `dlopen`/`dlsym` on Linux, `vulkan-1.dll` via `LoadLibraryA`/`GetProcAddress` on Windows) in `src/ffi.rs`.
  - `VkDeviceContext` (`timelineSemaphore`, `bufferDeviceAddress`, `synchronization2`, `dynamicRendering`, descriptor indexing) + persistently mapped `BdaBuffer` and batched `vkQueueSubmit2` in `src/device.rs`.
  - Lock-free per-thread command buffer pools (`ThreadCommandPool`) in `src/pool.rs` for zero-lock parallel recording.
  - `ComputePipeline` (`src/compute.rs`), `dynamicRendering` `RenderTarget` + `GraphicsPipeline` (`src/render.rs`, zero `VkRenderPass`/`VkFramebuffer`), `BindlessHeap` (`UPDATE_AFTER_BIND` + `PARTIALLY_BOUND` in `src/descriptors.rs`), and `SwapchainConfig` (`src/swapchain.rs`).
- **`crates/victory-shader/src/spirv/`** *(zero external crates)*:
  - Zero-dependency SPIR-V 1.6 binary module builder (`builder.rs`) with `PhysicalStorageBuffer64`, structured control flow (`OpSelectionMerge`/`OpLoopMerge`), comparisons, and `GLSL.std.450` math.
  - GFX10/RDNA2 → SPIR-V 1.6 compute emitter (`mod.rs`: `emit_compute_from_words`) and BDA Vertex + Fragment shader emitters (`graphics.rs`), validated against `spirv-val --target-env vulkan1.4`.
- **Hybrid Bridge & Launcher Integration**:
  - `crates/victory-gpu/src/vk_backend.rs`: initializes `victory-vk` when `VICTORY_BACKEND=vulkan` alongside the D3D12.X compatibility layer.
  - [scripts/launcher.py](scripts/launcher.py): includes a **Backend** selector (`D3D12 (vkd3d-proton)` / `Vulkan 1.4 (experimental)`) and a **Test Vulkan 1.4** button running the live RX 7900 XTX suite.

### Phases 1–3: Unified-Memory Proton Runtime (Included)
- **Phase 1 — Unlocked FidelityFX Frame Generation in `release`**: `VICTORY_FIDELITYFX_FRAMEGEN=1` works in `release` profile (`victory-gpu/src/framegen.rs` + `compose.rs`).
- **Phase 2 — `um/residency.rs` + Patched RADV 26.3.1**: Unified memory residency manager with PR #40 `phys-split` support and configurable `VICTORY_VRAM_ROOM_MB` (`Auto`, `14336`, `16384`, `18432`) via `linux/patches/mesa.patch`.
- **Phase 3 — Lockless Recording & Submission Coalescing**:
  - `crates/victory-recycle` (`victory-gpu/src/list/`): async background command-list recycler (`reset` + `Release` off the main recording thread).
  - Wider submission coalescing `joins()` `(24, 128)`, `list::thin` `CHUNK=2048` / `12` worker threads, and `WAVE=2 / MOST=384` residency ramp.
  - Atomic `scripts/build-proton.sh` binary staging.
- **Dark-Mode GUI Launcher** ([scripts/launch.sh](scripts/launch.sh), [scripts/launcher.py](scripts/launcher.py)): Live pipeline warm-up progress bar with ETA, real-time VRAM residency readout, log viewer, Backend selector, and one-click Vulkan 1.4 testing.

## Quick Start (NixOS / Proton)

Enter `nix-shell` once for builds/tests, or run `./scripts/launch.sh` directly.

```sh
# 1. Build patched RADV 26.3.1 + vkd3d-proton + DXVK + VKD3D DLLs (cached outside repo)
nix-shell --run "./scripts/build-proton.sh --drivers"

# 2. Cross-build victory.exe (x86_64-pc-windows-msvc release profile)
nix-shell --run "./scripts/build-proton.sh --profile release"

# 3. Launch the dark-mode GUI launcher (Play, warm-up bar, Backend selector, Test Vulkan 1.4)
./scripts/launch.sh
```

### Run Live RX 7900 XTX Vulkan 1.4 Tests

```sh
# Validate emitted compute & graphics SPIR-V 1.6 modules via spirv-val --target-env vulkan1.4
nix-shell --run "cargo test -p victory-shader --lib"

# Execute live RX 7900 XTX compute, 4-thread parallel recording, dynamicRendering triangle & bindless heap tests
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
  --fsr --fg
```

See [docs/proton.md](docs/proton.md) for full Proton wrapper and debugging details.

## Third-Party DLLs

Place user-supplied DLLs under `$VICTORY_XMEM_DIR/dlls/` (default `~/.cache/victory-xmem/dlls/`), never inside the git repo:

| File | Needed for |
|---|---|
| `dxgi.dll` (DXVK 3.1.1+ `x64`) | Always |
| `d3dcompiler_47.dll`, `dxil.dll` | Always / DXC shader compilation |
| `fidelityfx/amd_fidelityfx_upscaler_dx12.dll`, `fidelityfx/amd_fidelityfx_framegeneration_dx12.dll` | FSR / Frame Generation |
| `fsr4/amdxc64.dll`, `fsr4/amdxcffx64.dll` | FSR 4 |

## Key Environment Variables

| Variable | Purpose |
|---|---|
| `VICTORY_BACKEND` | `d3d12` (default) or `vulkan` (initializes experimental `victory-vk` Vulkan 1.4 context alongside runtime) |
| `VICTORY_VRAM_ROOM_MB` | Explicit VRAM budget passed to `um/residency.rs` (`14336`, `16384`, `18432`, or unset/`Auto`) |
| `VICTORY_D3D12_ADAPTER` | Preferred GPU substring (e.g. `7900 XTX`) |
| `VICTORY_LOG` | Tracing filter (e.g. `warn,victory_gpu::um=info`) |

## License & Credits

GPL-3.0-or-later ([LICENSE](LICENSE)). Derived from:
- [VIctory](https://github.com/Marvisak/VIctory) by Marvisak & contributors
- [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) by lobomfz ([docs/README-xmem.md](docs/README-xmem.md))
- Valhalla fork features by Slaktarn (FidelityFX FSR 4 / Frame Generation / mouse look)

This repository is not affiliated with Microsoft, AMD, Valve, or any game publisher. Use only with titles you own.
