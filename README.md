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
| **RT ON — HW `RADV.bvh64` + `VICTORY_BVH_IN_PLACE=1`** | **`27.20 FPS` avg** (`7.84k` avg draws, peak **`32.94 FPS`**)<br>**`30.09–33.38 FPS`** (`8.0k–8.3k` draws)<br>**`38.59–41.70 FPS`** (`4.3k–4.45k` draws, `veh=true`) | `30.36–53.42 ms`<br>**`29.96–33.23 ms`**<br>`23.98–25.91 ms` | **`8.4×` faster than SW BVH**; global `DEPTH_BEFORE_SHADER` Early-Z (`VICTORY_EARLY_DEPTH=0` opt-out), power-of-2 bitmask `SLOT_MEMORY` fault hashing, and `make_waiting` lock batching raise heavy open-world `115s` RT ON FPS from `26.73 FPS` mean (`min 2.94`, `7.49k` avg draws, `preparing_ms = 7.40 ms`) to **`27.20 FPS` mean** (`min 18.72`, `max 32.94`, `7.84k` avg draws, **`preparing_ms = 5.23 ms`** — `-29.3%`), zero `0x887A0005` |
| **RT ON — HW `RADV.bvh64` (Baseline `55a2706`)** | **`40–50 FPS`** walking (`41.51` mean safe exact / `54.28` opt-in peak)<br>**`30–40 FPS`** driving *(with frame drops)*<br>**`35.83 FPS`** heavy open-world `9k+` draws (`+1.48 FPS` over `34.35` baseline) | `22.8–25.0 ms`<br>`25.0–33.3 ms`<br>**`27.99 ms`** | ReBAR SAM ON, `RADV_PERFTEST=pswave32,gewave32`, 32-bit `bvh_hw_radv` traversal, safe `memory_read_only` SRV global-load caching on D3D12 paired with `D3D12_BARRIER_ACCESS_SHADER_RESOURCE` in `waits.rs` (`0` blinking shadows), `25 ms` steady texture/PSO pacing, non-blocking PSO writes; `0` `0x887A0005` |
| **RT ON — HW `RADV.bvh64` + `larp-amd` Ports** *(FSR `3.1.6` `0.50`)* | **`35.34 FPS` med** (`p10 34.19`, `p90 35.89`, peak `36.68 FPS`, `~7.57k` avg draws) | **`28.34 ms`** | Includes Wave64→Wave32 face/water compute fallback (~14 previously dropped dispatches/frame restored), water mosaic tile fix, protected 12-shader one-time bake/LUT screen budget, and `heap_first_lane=false` default on RADV (`0` crashes, `0` `0x887A0005`) |
| **RT ON — HW `RADV.bvh64` + `larp-amd` Ports** *(No FSR / Native)* | **`31.74 FPS` med** (`p10 29.98`, `p90 32.85`, peak `33.51 FPS`, `~6.66k` avg draws) | **`31.91 ms`** | Clean `2560x1440` without `--fsr` upscaling (`0` crashes, `0` `0x887A0005`, `dropped=0.00`) |
| **RT ON — HW `RADV.bvh64` + Multi-Repo Audit** *(No FSR / Native)* | **`33.69–35.20 FPS` med** (`peak 37.92 FPS`, `~6.61k–6.73k` avg draws) | **`28.66–30.16 ms`** | Ported VAES-512/AES-NI `digest_and_zero`, `watch.rs` shared-lock & page chunking, `CountBatch` + `send_late` offload, `sweep_steps` / `gather_lap`, `RDNA3` `packed_at` & residency tuning, `SlaktarnVI` range-allocator & `64x64f50` water readback, and opt-in `MiniVI` shader passes (`opt::DEFAULT=63`; **`+2.0–3.5 FPS`**, `dropped=0.00`, `0` crashes) |
| **Native Vulkan (`--vkback`) — HW `RADV.bvh64` + Direct BDA** *(No FSR / Native)* | **`37.0–39.5 FPS` med** *(`~6.49k` ops/f night)*<br>**`29.3–31.6 FPS` steady** *(`30.8 FPS` HUD / `1% low 19.0`, `32.4 ms`, up from `26.6 FPS` / `37.6 ms` baseline in heavy sunlit day RT)* | **`25.3–27.1 ms`**<br>**`31.7–34.2 ms`** | Full native Vulkan (`greenfield/vkback` + `umem`), `RADV_PERFTEST=pswave32,gewave32`, `VICTORY_DIRECT_BDA=1`, `VICTORY_SKIP_BUFFER_BOUNDS=1`, `VK_EXT_pipeline_robustness` disabled, safe `ALL_COMMANDS` `dst` + exact `src` barriers, pre-warmed shader DB (`3116/3116` via `vk-store warm`), async compute overlap (~23–33%), PE `TL_BATCH` (`vklive` buffer waits `431.8 → 128–172 ms`) & `greenfield/pe/victory-hle` ports; `0` crashes, `0` dropped, clean HDR visuals |

## Key Implemented Features

### Hardware `RADV.bvh64` Ray Tracing & Performance
- **End-to-End HW Ray Tracing**: `victory-shader` (`bvh_hw_radv`, custom DXIL opcode `0x7001` + `USER_MEMORY_CARD`) → [patches/dxil-spirv.patch](patches/dxil-spirv.patch) (`OpExtInst "RADV.bvh64" 1`) → patched Mesa RADV ([patches/mesa.patch](patches/mesa.patch)) executing native `nir_bvh64_intersect_ray_amd`.
- **In-Place BVH Memory Mapping**: `--raytracing` enables `VICTORY_BVH_IN_PLACE=1` by default in [scripts/play-proton.sh](scripts/play-proton.sh), mapping BVH structures directly in card ReBAR unified memory (`held=0` CPU shadow copies).
- **Native RDNA 3 FSR `3.1.6` Selector**: `VICTORY_FSR_VERSION=3.1` default when `--fsr` is active ([crates/victory-hle/src/modules/fidelityfx.rs](crates/victory-hle/src/modules/fidelityfx.rs)) avoids emulated FSR 4.1 FP8 WMMA overhead on RDNA 3.
- **Parallel Refresh & Indirect Clamping Batches**:
  - `wide_threads()` scaled up to `8` threads (`VICTORY_WIDE_THREADS`, [crates/victory-gpu/src/shadow.rs](crates/victory-gpu/src/shadow.rs)) with `WIDE_PLAN_STEPS=1024`.
  - Indirect clamping compute batches doubled (`JOBS=512` in [crates/victory-gpu/src/indirect/batch.rs](crates/victory-gpu/src/indirect/batch.rs)); parallel warm jobs clamped to `2..=10` ([crates/victory-gpu/src/pipeline/prepared.rs](crates/victory-gpu/src/pipeline/prepared.rs)).
- **Submission Coalescing & DXIL Register-Pressure Reduction**:
  - Single-call `ExecuteCommandLists` coalescing (`VICTORY_COALESCE_EXECUTE=1` default in [crates/victory-gpu/src/host.rs](crates/victory-gpu/src/host.rs)), tuned submission joins (`VICTORY_JOINS=12,64` default, `VICTORY_LATE_MOST=384` in-flight list limit eliminating `256 lists in the air` relay stalls to `0.0 ms`, `RUNS_MOST=96` in [crates/victory-gpu/src/queue/behind.rs](crates/victory-gpu/src/queue/behind.rs)), and telemetry hooks (`record_submission`, `VICTORY_VK_PLAYBACK_PROBE=1` in [crates/victory-gpu/src/vk_backend.rs](crates/victory-gpu/src/vk_backend.rs)) join **~30–44 of ~46–61 submissions/frame**, keeping `sender busy_ms` at `15.5–20.9 ms` in steady 3D gameplay.
  - Expanded integer/boolean algebraic & `Select` simplifications in [crates/victory-shader/src/emit/bitcode/opt.rs](crates/victory-shader/src/emit/bitcode/opt.rs) (associative `Add`/`Sub`/`And`/`Or`/`Xor`/shift constant folding, `x ^ x` / `x - x`, `zext(i1) & 1`, negated-condition `Select` flip, up to 6 fixpoint rounds), verified across **`314 passed; 0 failed; 2 ignored`** `victory-shader` tests (including random-program interpreter equivalence).
- **F3 HUD Overlay (`RT:` Badge)**: [crates/victory-gpu/src/host/panel.rs](crates/victory-gpu/src/host/panel.rs) shows `RT:ON (HW)`, `RT:ON`, or `RT:OFF` (`RT:HW`/`ON`/`OFF` in compact mode) directly next to `FG:`.

### Ported AMD Shader & Pipeline Fixes ([`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd))
- **AMD Wave64 → Wave32 Compute Fallback** ([crates/victory-shader/src/emit/lower.rs](crates/victory-shader/src/emit/lower.rs), [crates/victory-shader/src/emit/mod.rs](crates/victory-shader/src/emit/mod.rs)): restores ~14 previously dropped compute dispatches/frame on 64-lane hosts (character faces & water) by retrying `Unsupported` with `with_forced_wave32()` (`THREAD_MAX_WAVE`) and retrying `needs_every_lane` with `without_early_outs` / `without_skips`.
- **Water Surface Mosaic Tile Fix** ([crates/victory-shader/src/emit/lower.rs](crates/victory-shader/src/emit/lower.rs), [crates/victory-shader/src/ir.rs](crates/victory-shader/src/ir.rs)): guards `ds_write*` with `first_thread_init()` and protects `without_skips()` with `stalls()` empty-EXEC loop guards.
- **Protected One-Time Decoration/BRDF/LUT Bake Pipelines** ([crates/victory-gpu/src/draw.rs](crates/victory-gpu/src/draw.rs), [crates/victory-gpu/src/pipeline/make.rs](crates/victory-gpu/src/pipeline/make.rs)): expanded `BAKE_PIXEL_SHADERS` from 4 to 12 (`PS_BakeDecorations_*`, `PS_DecorationBlend_*`, env BRDF / area light / hair phase LUT shaders) and marks `Shader::bake` pipelines as `screen` in `Pending::new()` so one-time bakes receive `screen_budget()` and are never budget-dropped without stalling cold world compiles.
- **Opt-In `VICTORY_HEAP_FIRST_LANE`** ([crates/victory-shader/src/emit/lower.rs](crates/victory-shader/src/emit/lower.rs), [crates/victory-shader/src/emit/shader.rs](crates/victory-shader/src/emit/shader.rs), [crates/victory-gpu/src/host.rs](crates/victory-gpu/src/host.rs)): `WaveReadLaneFirst` (`OpGroupNonUniformBroadcastFirst`) scalarization for dynamic non-`nonuniform` heap indices. Tested live on RX 7900 XTX (`RADV 26.3.1` ACO): defaults to `false` (`35.34 FPS` med vs `31.35 FPS` with `1`, as ACO already scalarizes uniform handles); set `VICTORY_HEAP_FIRST_LANE=1` to opt in.

### Ported Multi-Repo CPU/GPU/Stability Audit (`VIctory-xmem`, `VIctory-xmem-RDNA3`, `SlaktarnVI`, `MiniVI`)
Compared overlapping optimization PRs across active `portwatch-vi.xyz` & GitHub forks on native `2560x1440` No-FSR HW RT (`9e4f8de` baseline `31.74 FPS` med → `34.10 FPS` Wave 1 → `35.20 FPS` Wave 2 → `33.69–35.14 FPS` med / `37.44 FPS` peak final verified):
- **SIMD VAES-512 / AES-NI Texture Hashing** ([crates/victory-gpu/src/texture.rs](crates/victory-gpu/src/texture.rs), `lobomfz/VIctory-xmem` PR #507): Fused `digest_and_zero` using AVX-512 VAES (`vpclmulqdq`/`vaesenc`) + AES-NI with runtime target detection and tiered `all_zero` scan.
- **Watch-Lock Contention & Chunking** ([crates/victory-gpu/src/watch.rs](crates/victory-gpu/src/watch.rs), `lobomfz/VIctory-xmem` PR #513): Shared read lock in `look_at_holes`, `PROTECT_CHUNK = 32` in `protect_claimed`, and `Claims::wait_for` materialization outside `GUARDS`.
- **Submission Counter Batching & No-Stall Sweep** ([crates/victory-gpu/src/list.rs](crates/victory-gpu/src/list.rs), [crates/victory-gpu/src/list/thin.rs](crates/victory-gpu/src/list/thin.rs), [crates/victory-gpu/src/host.rs](crates/victory-gpu/src/host.rs), [crates/victory-gpu/src/resource.rs](crates/victory-gpu/src/resource.rs), `lobomfz/VIctory-xmem` PRs #511, #512, #355): TLS `CountBatch` for draw/dispatch/indirect counters, stack-allocated `barrier`/`targets` arrays, `send_late` `land()` offload, 5-step `sweep_steps` + `VICTORY_SWEEP_SETTLE` (avoiding 1.5s `settle(WHY_SYNC)` GPU stalls), `gather_lap` (`LAP_US = 4_000`), and `MAKING` mutex outside `PLACED_TEXTURES`.
- **RDNA3 UM Guard & Residency Pacing** ([crates/victory-gpu/src/memory.rs](crates/victory-gpu/src/memory.rs), [crates/victory-gpu/src/um/residency.rs](crates/victory-gpu/src/um/residency.rs), `Tim-van-Oudheusden/VIctory-xmem-RDNA3`): `packed_at` `gpu_mapped` guard and tuned residency thresholds (`COLD=150`, `PROBATION=10`, `WARM=2`, `MOST=384`, `RETIRES=48`, `SETTLED=4` `settled_strikes`).
- **Range-Allocator Crash/Hang Fix, Water Flow Readback & Texture Race** ([crates/victory-loader/src/range_allocator.rs](crates/victory-loader/src/range_allocator.rs), [crates/victory-gpu/src/texback.rs](crates/victory-gpu/src/texback.rs), [crates/victory-gpu/src/texture/ahead.rs](crates/victory-gpu/src/texture/ahead.rs), `Slaktarn700/SlaktarnVI`): Lock-wrapped allocator slot ensure (`+0xbc0380`) + `is_free_node` sentinel check (`+0xad52db`), `,64x64f50` water flow map copy-back, and `staging.once` guard in `finish()`.
- **Opt-In Extended DXIL Passes (`MiniVI`)** ([crates/victory-shader/src/emit/bitcode/opt.rs](crates/victory-shader/src/emit/bitcode/opt.rs), [crates/victory-shader/src/emit/bitcode/opt/cfg.rs](crates/victory-shader/src/emit/bitcode/opt/cfg.rs), [crates/victory-shader/src/emit/bitcode/opt/licm.rs](crates/victory-shader/src/emit/bitcode/opt/licm.rs), `Androtim/MiniVI`): Added `DOM_LOADS` (`128`), `SIMPLIFY_CFG` (`256`), `LICM` (`512`, with `!globals[g].written` guard), and `INST_COMBINE` (`1024`), verified across **`314 passed; 0 failed; 2 ignored`** `victory-shader` tests. Kept opt-in via `VICTORY_SHADER_OPT=2047` with `opt::DEFAULT=63` after A/B testing showed `2047` reduces RX 7900 XTX `RADV 26.3.1` ACO FPS (`35.20 -> 33.92 FPS`).

### Phase 4: Direct Vulkan 1.4 (`victory-vk`), Direct SPIR-V Passthrough & Structured-IR Graphics
- **Direct SPIR-V 1.6 Passthrough (`vkd3d-proton`)**:
  - [patches/vkd3d.patch](patches/vkd3d.patch) adds native SPIR-V magic detection (`0x07230203`) inside `vkd3d_shader_compile_dxbc`, extracting `LocalSize` and feature metadata without invoking `dxil-spirv`.
  - Opt-in `VICTORY_DIRECT_SPIRV=1` integration in [crates/victory-shader/src/spirv/ir_bridge.rs](crates/victory-shader/src/spirv/ir_bridge.rs), [crates/victory-gpu/src/pipeline.rs](crates/victory-gpu/src/pipeline.rs), and [crates/victory-gpu/src/pipeline/host.rs](crates/victory-gpu/src/pipeline/host.rs) compiles self-contained compute shaders directly (`used.is_empty()`) and falls back transparently to DXIL if declined.
- **Structured-IR → SPIR-V 1.6 for Graphics & Bindless Textures (`crates/victory-shader/src/spirv/graphics.rs`)**:
  - Added `emit_graphics_from_ir` / `emit_graphics_from_words` lowering `crate::ir::Program` + `crate::structure::Structured` (`Fields::Vintrp`, `Fields::Exp` incl. `compr` FP16 unpack, `Fields::Buffer`, `Fields::Image` `BindlessHeap` + `RADV.bvh64`, `Fields::Flat`, `Fields::Smem`, `Fields::Sop`, `Fields::Valu`, `Fields::Ds`), plus `emit_textured_bda_vertex_shader` and `emit_bindless_textured_fragment_shader`.
  - Validated via `spirv-val --target-env vulkan1.4` (`314 passed; 0 failed; 2 ignored` in `cargo test -p victory-shader --lib`).
- **`victory-vk` Full Command-Stream Playback (`crates/victory-vk`)** *(zero external runtime crates)*:
  - `VkDeviceContext::new_with_wsi()` (`device.rs`), `DepthTarget::new_d32f` + `SampledTexture::new_rgba8` + `GraphicsPipelineDesc` + `cmd_begin_rendering_mrt` (`render.rs`), `BindlessHeap` (`descriptors.rs`), `VkCommandEncoder` + `VkPipelineCache` (`encoder.rs`), `VkSwapchain` (`swapchain.rs`), and `VkResourceRegistry` / `VkCmd` / `VkCommandPlayer` (`playback.rs`) wired into [crates/victory-gpu/src/vk_backend.rs](crates/victory-gpu/src/vk_backend.rs).
  - Verified live on **AMD Radeon RX 7900 XTX** (`13 passed; 0 failed` across all 7 `victory-vk` integration suites): `rdna2_compiler_suite` (**105.0 µs** compile, **0.34 ms** 1M FMA), `direct_executor` (10,000 draws in **1.28 ms**), `indirect_clamp`, `hw_bvh64`, and `gameplay_playback` (end-to-end Structured-IR RDNA2 VS + bindless texture upload + SPIR-V indirect clamp + 2-MRT & `D32_SFLOAT` depth occlusion pass on hardware).
- **Scope Note**: Both the standalone native Vulkan 1.4 rewrite (`--vkback`, [greenfield/](greenfield/README.md) via `libvkback_unix.so` + `umem` sparse DMA-BUF windows + `dxil-probe`) and D3D12/`vkd3d-proton` (`VICTORY_BACKEND=vulkan` initializing `victory-vk` alongside D3D12) are wired end-to-end and selectable from [scripts/launcher.py](scripts/launcher.py) and [scripts/play-proton.sh](scripts/play-proton.sh); all `13` `victory-vk` integration tests and `171` `vkback` unit tests run cleanly on RX 7900 XTX silicon.

### Completed Full Native Vulkan Backend (`--vkback` / `greenfield/`)
- **Launcher & Parity Integration** ([scripts/play-proton.sh](scripts/play-proton.sh), [scripts/launcher.py](scripts/launcher.py), [greenfield/pe/victory/src/run.rs](greenfield/pe/victory/src/run.rs), [greenfield/vkback/src/texback.rs](greenfield/vkback/src/texback.rs)): Selecting Vulkan in [scripts/launcher.py](scripts/launcher.py) passes `--vkback`; `--vkback` includes the `range_allocator` lock/sentinel crash fix (`0xbc0380`/`0xad52db`), `,64x64f50` (`R8G8_UINT`) water flow map readback, and `RADV_PERFTEST=pswave32,gewave32`.
- **Exact Per-Writer-Bucket Barrier Tracking** ([greenfield/vkback/src/sync.rs](greenfield/vkback/src/sync.rs), [lib.rs](greenfield/vkback/src/lib.rs)): `BarrierTracker` tracks per-resource dirty `WriterBucket` sets (`Compute`, `GraphicsShader`, `ColorAtt`, `DepthAtt`, `Transfer`), narrowing barrier `src` stages/accesses on ~86% of barriers (`1,985,139 / 2,306,452` in live 2560x1440 RT gameplay) and eliding zero-write barriers while keeping safe `ALL_COMMANDS` `dst` by default (`VKB_NARROW_DST=1` opt-in, preventing HDR blowout).
- **CPU Descriptor, Batching & HLE Ports** ([greenfield/vkback/src/descjob.rs](greenfield/vkback/src/descjob.rs), [slotcache.rs](greenfield/vkback/src/slotcache.rs), [live/slots.rs](greenfield/vkback/src/live/slots.rs), [slotwrite.rs](greenfield/vkback/src/slotwrite.rs), [live.rs](greenfield/vkback/src/live.rs), [greenfield/pe/victory-gpu/src/record.rs](greenfield/pe/victory-gpu/src/record.rs), [vklive.rs](greenfield/pe/victory-gpu/src/vklive.rs), [descriptor/sync.rs](greenfield/pe/victory-gpu/src/descriptor/sync.rs), [greenfield/pe/victory-hle/src/modules/](greenfield/pe/victory-hle/src/modules/)): Runtime-probed `FastBufDesc`, monomorphized `Ctx`, TLS `TL_BATCH` (32 KiB) command-stream batching + chunked `descriptor::sync` (`buffer waits` `293,578 / 431.8 ms` → `71,175–77,898 / 128–172 ms`, `sorting out` `8.89 ms` → `3.98 ms`), `SlotFlags::get` + buffer `skip_buf_reset` + batched `run_list` `slot_reads` timing, and `ea3180f` `audio`/`dsp::convolve`/`dstorage`/`xasync` ports into `greenfield/pe/victory-hle` (pre-warmed `3116/3116` shaders via `./target/vkback/vk-store warm`). Together these raise heavy sunlit `2560x1440` No-FSR RT `--vkback` performance from `26.6 FPS` (`24.6–28.2`, `1% low 17.4`, `37.6 ms`) to **`29.3–31.6 FPS`** (`30.8 FPS` verified HUD, `1% low 19.0`, `32.4 ms`).
- **True Async Compute Queue Overlap** ([greenfield/umem/src/binds.rs](greenfield/umem/src/binds.rs), [greenfield/vkback/src/dev.rs](greenfield/vkback/src/dev.rs), [tape.rs](greenfield/vkback/src/tape.rs), [submit.rs](greenfield/vkback/src/submit.rs), [imgmake.rs](greenfield/vkback/src/imgmake.rs), [twin.rs](greenfield/vkback/src/twin.rs), [live.rs](greenfield/vkback/src/live.rs)): Requests a dedicated hardware RADV compute queue (`umem::Memory::compute_queue()`, queue family 1) paired with dual-timeline tracking (`compute_timeline` + `compute_serial`), `vk::SharingMode::CONCURRENT` across `[gfx_family, compute_family]` for image HTILE/DCC integrity, `sanitize_compute_barrier2`, and cross-queue `D3D12` fence + GPU `WriteValue`/`WaitValue` (`Held::Part { gate }`) timeline waits (~**33%** of submits / **20,854** of **63,238** submits dispatched asynchronously on RADV compute hardware, verified at `26.7–28.2 FPS` / `25.5–26.9 ms` GPU in native 2560x1440 No-FSR `--raytracing`, with spotless foliage & shadows).
- **Direct RDNA 2 → SPIR-V 1.6 inside `vkback`** ([crates/victory-shader/src/spirv/mod.rs](crates/victory-shader/src/spirv/mod.rs), [ir_bridge.rs](crates/victory-shader/src/spirv/ir_bridge.rs), [greenfield/vkback/src/shader/tools.rs](greenfield/vkback/src/shader/tools.rs)): Added `VkbackComputeAbi` push-constant emission and `try_compile_direct_vkback_container` (default on via `VKB_DIRECT_SPIRV`, opt-out `0`), bypassing `translate-dir` + `dxil-probe` for eligible self-contained compute kernels and falling back transparently to DXIL + `dxil-probe` for descriptor-table/heap shaders (`0 hits / 1,095 fallbacks` on GTA 6's descriptor-bound CS shaders; `spirv-val`-verified unit suites pass `317` `victory-shader`, `179` `vkback`, `22` `umem`, `13` `frame`, and `13` `victory-vk` HW tests).
- **Canonical 64-bit `bda_address` & Direct BDA Fast Path** ([crates/victory-shader/src/emit/lower.rs](crates/victory-shader/src/emit/lower.rs), [scripts/play-proton.sh](scripts/play-proton.sh)): Sign-extends bit 47 (`Shl 16` + `AShr 16`) for RADV `AMDGPU_VA_RANGE_HIGH` (`0xffff_e000_0000_0000`) preventing `VK_ERROR_DEVICE_LOST`, uses a 32-bit `host_vkback()` contiguous-window bounds check (`hi < 32`), and enables `VICTORY_DIRECT_BDA=1` + `VICTORY_SKIP_BUFFER_BOUNDS=1` by default for `--vkback` (paired with offline `./target/vkback/vk-store warm` shader DB pre-warming).
- **All-Pipeline Robustness Bypass** ([greenfield/vkback/src/lib.rs](greenfield/vkback/src/lib.rs), [greenfield/vkback/src/pipejob.rs](greenfield/vkback/src/pipejob.rs)): Extended `VK_EXT_pipeline_robustness` (`DISABLED` for storage and uniform buffers, opt-out via `VKB_RT_NOROBUST=0`) across both compute and graphics pipelines on `--vkback`.
- **Phase 1–3 `--vkback` A/B Performance & Correctness Results** (`2560x1440`, No-FSR, `--raytracing --vkback`, `VICTORY_FIDELITYFX_FRAMEGEN=0` on RX 7900 XTX vs `71f20b1` `30.8 FPS` / `32.4 ms` standing HUD):
  - **Phase 1 (whole-chunk `64 MiB` `umem` VRAM mirroring, reverted)**: `VirtualQuery`-split RW restoration eliminated all read-only fault crashes, but CPU streaming writes demoted `92/96` promoted chunks (`128 MB` resident) and `umem` `State` lock contention dropped standing FPS to `23.0 FPS` (`43.4 ms`), failing the A/B gate.
  - **Phase 2A (`maporder` Present decoupling, [live.rs](greenfield/vkback/src/live.rs))**: Kept — `Present` now waits synchronously only on deferred remaps blocking the presenting queue rather than unrelated copy queues (`renderer blocked on one at a present`: `5214.4 ms` / `382.5 ms max` → `0.0 ms`, `1% low 7.1 → 9.3`, `29.4 FPS` / `34.0 ms`).
  - **Phase 2B (4-stripe parallel `slot_reads`, reverted)**: Partitioning and serial fallback over `stale_words` / `FLAG_IMAGE` / address-0 views increased `slot_reads at Execute` (`456–468 ms` → `522–567 ms/60f`), failing the A/B gate.
  - **Phase 3 (`BarrierGroups` constants & A/B, [sync.rs](greenfield/vkback/src/sync.rs))**: Fixed shifted `D3D12_BARRIER_SYNC` constants (`ALL_SHADING=0x1000`, `NON_PIXEL_SHADING=0x2000`, `CLEAR_UAV=0x8000`, `AS=0x800000|0x1000000`, `INPUT_ASSEMBLER → VERTEX_INPUT`) and conservative `NO_ACCESS` dst mapping; A/B under `VKB_NARROW_DST=1` still triggered white HDR auto-exposure blowout on RADV (`31.0 ms` GPU, `21.3 FPS`), so `VKB_NARROW_DST=0` (`ALL_COMMANDS` dst) stays default.
  - **CPU-Wall Cut A + Cut B (`eb47f88`, `0c05fa6`, `914690d`, [lib.rs](greenfield/vkback/src/lib.rs), [live.rs](greenfield/vkback/src/live.rs), [live/slots.rs](greenfield/vkback/src/live/slots.rs), [bufview.rs](greenfield/vkback/src/bufview.rs), [descjob.rs](greenfield/vkback/src/descjob.rs))**: `Arc<[Translated]>` on `Pipe::trs`, single `built[&id]` lookup per draw/dispatch, `FxMap` on `built`/`buffers`, `Cell<u64>` hot profiler counters skipping `Tick::now()` when `!lat::on()`, hoisted `set_primary` in `run_list_inner`, and single-pass fast-path `NotAView` + buffer slot writes (excluding placed `SRV_STRUCTURE` and `FLAG_RETRY` slots) with lazily hoisted `aside` guard. Verified clean at `2560x1440` native RT-ON (`29.0–30.4 FPS` median / `30.8 FPS` host, `live: run_list` `770–781 → 704–720 ms/60f`, `live: slot_reads at Execute` `456–529 → 371–384 ms/60f`, `live: all events` `1627–1644 → 1476–1534 ms/60f`; experimental `BTreeMap` `texwatch` Cut C regressed `ev title memory written` under A/B and was reverted).
  - **CPU-Wall Cut D + Cut E (`b34e8f1`, `eee8401`, [tape.rs](greenfield/vkback/src/tape.rs), [pipestate.rs](greenfield/vkback/src/pipestate.rs), [listrec.rs](greenfield/vkback/src/listrec.rs), [sync.rs](greenfield/vkback/src/sync.rs), [lib.rs](greenfield/vkback/src/lib.rs))**: Compacted `tape::Op` to `<= 40` bytes (`MemBarrier2`, `Viewport1`, `Scissor1`, boxed rare variants), added an active-tape cache + incremental `compute_safe` + recycled `TapeData` pool, eliminated per-draw `Vec` allocations and preserved `ListState` capacities across list resets, cached `DrawGfxFlags` on `Pipe` (single `built[&id]` lookup per draw), and guarded empty `cur_reads` drains in `pre_op_precise`. Verified clean at `2560x1440` native RT-ON: `live: run_list` `760 → 659–685 ms/60f`, `submit wait for taped replay` `128–154 → 82–109 ms/60f`, `live: all events` `1534 → 1383–1463 ms/60f` (`1308–1367 ms/60f` renderer CPU, `23.5–24.0 ms` preparing vs `25.0–26.1 ms` GPU, `29.6–30.3 FPS` median).

### Imported `VKtory` Native Vulkan Rewrite (`greenfield/`) & `macbox-gdk` Optimizations
- **`VKtory` Greenfield Native Vulkan Stack (`greenfield/`)**:
  - Imported `greenfield/{umem,vkback,frame,vicrec,wine/{umem-unix,vkback-unix},vkback/translate}` along with `RenderXor` (`victory_formats::xor` for `SW_64KB_R_X`) and `victory_shader::emit` flat-window / vkback constants (`TITLE_ADDRESS_BITS`, `FLAT_SLICE_BITS`, `FLAT_VIEWS`, `FLAT_VIEW_BYTES`, `VKBACK_RAW_VIEWS`, `set_vkback_host`).
  - Added `shaderc` (`glslc`) + `cmake` + `libxcb` runtime path in [shell.nix](shell.nix) and [scripts/build-vkback.sh](scripts/build-vkback.sh) to build `target/vkback/{libvkback_unix.so,vk-store,translate-dir,rect-gs}`.
- **`macbox-gdk` CPU & Loader Optimizations**:
  - **`clzero` Clear-Loop Translator** ([crates/victory-loader/src/clzero.rs](crates/victory-loader/src/clzero.rs), hooked in [apps/victory/src/run.rs](apps/victory/src/run.rs)): detects `!host_supports_clzero()` on non-CLZERO CPUs and translates Zen 2 `clzero` 64-byte clearing loops into standard stores at image load (`VICTORY_TRANSLATE_CLZERO=0|1`).
  - **Hot View Block Streak Tracking (`VICTORY_HOT_OPEN`)** ([crates/victory-gpu/src/watch.rs](crates/victory-gpu/src/watch.rs)): blocks faulting on `k` (`2..=64`) consecutive frames stay open without per-frame `VirtualProtect` re-guarding for `128` frames, cutting `preparing_ms` down to `2.03 ms` in-world (`VICTORY_HOT_OPEN=4`).
- **Profilers, Early-Z, Fault Hashing, Native `dxil-probe` & Experimental BDA/SPIR-V**:
  - **Global Early-Z (`DEPTH_BEFORE_SHADER`) & Power-of-2 Fault Bitmask**: [crates/victory-shader/src/emit/mod.rs](crates/victory-shader/src/emit/mod.rs) enables `early_depth` across all eligible pixel shaders (`VICTORY_EARLY_DEPTH=0` disables; tracked in `host_settings()[3]` bit 29), and [crates/victory-shader/src/emit/lower.rs](crates/victory-shader/src/emit/lower.rs) replaces the 32-bit `URem` fault-bucket divide in `SLOT_MEMORY` with a power-of-2 bitmask (`(MEMORY_FAULTS / 2) - 1`).
  - **Sampled Per-Shader GPU Timestamp Profiler & Async-Compute/Queue Telemetry** ([crates/victory-gpu/src/host/gpu_profile.rs](crates/victory-gpu/src/host/gpu_profile.rs), [crates/victory-gpu/src/queue.rs](crates/victory-gpu/src/queue.rs), [crates/victory-gpu/src/host.rs](crates/victory-gpu/src/host.rs)): `VICTORY_GPU_PROFILE=1` (`VICTORY_GPU_PROFILE_SAMPLE=32` default) splits `ACS` / `IND-ACS` (`kind == 2` async compute lists via `HostList::title_kind`) alongside `CS`, `IND-CS`, `MS`, `IND-MS`, `GFX`, and `IND-GFX`, while `queue.rs` tracks per-queue-kind submission/list counts (`direct`, `compute`, `copy`) and `VICTORY_PREP_PROFILE=1` aggregates prep phases over `Meter` frame counts (`five_frames`).
  - **Parallel Prep & `make_waiting` Lock Batching**: lowered `WIDE_PLAN_STEPS=128` and `Batch::fill(32, 16)`, added `HostList::prelude()` fast path, parallelized `batch.placed` copies via `shadow::wide_each`, and batched `descriptor::make_waiting` ([crates/victory-gpu/src/descriptor.rs](crates/victory-gpu/src/descriptor.rs)) to acquire `WAITING` + `SHADER_HEAPS` once per flush.
  - **Native Patched `dxil-probe` & `unixgate` Handshake**: [scripts/build-vkback.sh](scripts/build-vkback.sh) builds `dxil-probe` + `libdxil-spirv-c-shared.so.2.79.0` with `RADV.bvh64` support from patched `dxil-spirv`; [crates/victory-gpu/src/unixgate.rs](crates/victory-gpu/src/unixgate.rs) + [vk_backend.rs](crates/victory-gpu/src/vk_backend.rs) wire the `VKtory` unixlib/umem handshake (`VICTORY_UMEM_SO`).
  - **Direct RDNA2 → SPIR-V Set 102 ABI & Gated Direct BDA**: updated [spirv/ir_bridge.rs](crates/victory-shader/src/spirv/ir_bridge.rs) and [pipeline.rs](crates/victory-gpu/src/pipeline.rs) for `VK_EXT_descriptor_heap` Set 102 (`VICTORY_DIRECT_SPIRV=1`, `RootType::Descriptor` ABI, and 6-reason `DIRECT_SPIRV_SKIP` telemetry); `VICTORY_DIRECT_BDA=0` remains the safe default (alongside `um::holds && !lazy::pending` gating in [memory.rs](crates/victory-gpu/src/memory.rs) and removing `0x7002u` from `dxil_instruction_has_side_effects` in [patches/dxil-spirv.patch](patches/dxil-spirv.patch)).

### Ported `larp` (`v1.2.3-amd`) CPU, Audio, Formats, HLE & DXC Replacement Tooling
- **Shader Translator Structuring Speedups (`#1769`)**: Intrusive hash table & direct-mapped ITE memoization in `Bools` (`structure.rs`), `Fx::finish` mixing, reusable `Lanes::paths` caches, and flattened 1D `pdom` bitsets + zero-allocation `lane_regions` loop ([crates/victory-shader/src/structure.rs](crates/victory-shader/src/structure.rs), [crates/victory-shader/src/emit/lower.rs](crates/victory-shader/src/emit/lower.rs); `315 passed`).
- **Lock-Free COM Private Data, Draw Fast-Path & Heap Release (`#1765`, `#1481`, `#1735`)**: `PRIVATE_LEN` atomic fast path & `set_name` debug guard ([crates/victory-gpu/src/object.rs](crates/victory-gpu/src/object.rs), [greenfield/pe/victory-gpu/src/object.rs](greenfield/pe/victory-gpu/src/object.rs)), deferred `spans` summation in draw logging ([crates/victory-gpu/src/draw.rs](crates/victory-gpu/src/draw.rs)), and lock-safe `give_back` resource retirement in `HostHeap::release` ([crates/victory-gpu/src/descriptor/host.rs](crates/victory-gpu/src/descriptor/host.rs)).
- **Texture, BCPack, XMA & DSP/APU Scratch Reuse (`#1436`, `#1585`)**: Cached `block_log2` shifts/masks, `Swizzle::LINEAR` early return, `RUNS` TLS reuse, and `64`/`128`-byte `copy_runs` fast paths in [texture.rs](crates/victory-formats/src/texture.rs) (keeping exact Mesa `addrlib` 3D layout math); TLS `RECORDS` reuse in [bcpack.rs](crates/victory-formats/src/bcpack.rs); fast `Cursor::bits`, bulk `read_frame_into`, specialized stack `imdct_half`, split butterflies & `window_overlap` in [xma.rs](crates/victory-formats/src/xma.rs) (`77 passed`); `pcm_scratch` reuse in [apu.rs](crates/victory-hle/src/modules/apu.rs), ring `as_slices` + lockless `wake_decoder` in [audio.rs](crates/victory-hle/src/modules/audio.rs), and split-twiddle FFT + split-ring accumulation in [dsp/convolve.rs](crates/victory-hle/src/modules/dsp/convolve.rs).
- **DirectStorage & XAsync Race Fixes (`#1549`, `#1742`)**: Head-of-line `BlockedWinner` bypass fairness (`MAX_HOL_BYPASS=4`) and RAM-tiered worker limits (`VICTORY_DSTORAGE_WORKERS`, [dstorage.rs](crates/victory-hle/src/modules/dstorage.rs)); atomic `CALLS` claim in `XAsyncBegin`/`XAsyncGetResult`, `Arc<PendingData>` + `complete_with_context` in `pending_with`, and terminated delayed-callback cancellation in [xasync.rs](crates/victory-hle/src/modules/xasync.rs).
- **`dxc` + `VICTORY_SHADER_REPLACE` Validation Infrastructure**: Added `directx-shader-compiler` (`dxc`) to [shell.nix](shell.nix), [scripts/build-shader-replace.sh](scripts/build-shader-replace.sh), [shaders/replace/README.md](shaders/replace/README.md), [crates/victory-gpu/src/shader_replace.rs](crates/victory-gpu/src/shader_replace.rs), and `--vkback` DXIL hook in [greenfield/vkback/src/shader/tools.rs](greenfield/vkback/src/shader/tools.rs) with `DXBC`/`DXIL`/`PSV0`/no-`RTS0` binding checks. *(Upstream `larp` `.hlsl` replacements rely on `larp`-only `t252`/`t253` heap indirection + `TraceRayInline` TLAS bindings absent from `clankerVI`, so those are intentionally excluded.)*

## Quick Start (NixOS / Proton)

Enter `nix-shell` once for builds/tests, or run `./scripts/launch.sh` directly.

```sh
# 1. Build patched RADV 26.3.1 + dxil-spirv/vkd3d-proton + DXVK DLLs (cached outside repo)
nix-shell --run "./scripts/build-proton.sh --drivers"

# 2. Cross-build victory.exe (x86_64-pc-windows-msvc release profile)
nix-shell --run "./scripts/build-proton.sh --profile release"

# 2b. Optional: build imported VKtory native Vulkan unixlib & tools -> target/vkback/
nix-shell --run "./scripts/build-vkback.sh"

# 3. Launch the dark-mode GUI launcher (Play, warm-up progress bar, FSR/RT/Backend toggles)
./scripts/launch.sh
```

### Run Live RX 7900 XTX Vulkan 1.4 & SPIR-V 1.6 Tests

```sh
# Validate shader & SPIR-V 1.6 modules and format crates
nix-shell --run "cargo test -p victory-shader --lib && cargo test -p victory-formats --lib"

# Run VKtory greenfield unit tests (frame, umem, vkback)
nix-shell --run "cd greenfield && CARGO_TARGET_DIR=\$HOME/.cache/vt-greenfield cargo test -p vicrec -p frame -p umem -p vkback --lib"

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
| `VICTORY_DIRECT_SPIRV` / `VICTORY_DIRECT_SPIRV_HASHES` | `0` (default) or `1` (pass eligible RDNA2 → SPIR-V 1.6 compute modules straight through `vkd3d-proton` Set 102 ABI, optional CSV hash filter) |
| `VICTORY_DIRECT_BDA` | `0` (default on D3D12) or `1` (default on `--vkback`: direct canonical 64-bit `PhysicalStorageBuffer` `OP_BDA_LOAD_U32X4`/`OP_BDA_STORE_U32X4`) |
| `VICTORY_HEAP_FIRST_LANE` | `0` (default on RADV; ACO already scalarizes uniform handles and `WaveReadLaneFirst` costs ~`1.5–4 FPS`) or `1` (emit `waveReadLaneFirst` for dynamic non-`nonuniform` heap handles) |
| `VICTORY_SHADER_OPT` | Bitmask of DXIL cleanup passes (`63` default on RADV ACO; `2047` adds opt-in `WIDE` + `MiniVI` `DOM_LOADS`/`SIMPLIFY_CFG`/`LICM`/`INST_COMBINE`) |
| `VICTORY_SHADER_REPLACE` | Optional path to `dxc`-compiled `<hash>.<stage>.dxil` replacements (`PSV0`-validated; `0`/`off`/`none` disables; `scripts/build-shader-replace.sh`) |
| `VICTORY_DSTORAGE_WORKERS` | DirectStorage decompression worker count (`1..=64`; unset defaults to physical-RAM tier cap) |
| `VICTORY_SWEEP_SETTLE` | `0` (default — skip blocking `settle(WHY_SYNC)` stalls during queue sweeps) or `1` to force settle waits |
| `VICTORY_SKIP_MEM_FAULTS` / `VICTORY_DIRECT_RECORD_SLOT` / `VICTORY_SKIP_BUFFER_BOUNDS` | Shader fast paths (`0` by default on D3D12; `--vkback` defaults `VICTORY_SKIP_BUFFER_BOUNDS=1` alongside `VICTORY_DIRECT_BDA=1`; other flags remain opt-in `1`) |
| `VKB_NARROW_DST` / `VKB_ASYNC_COMPUTE` / `VKB_DIRECT_SPIRV` / `VKB_RT_NOROBUST` | Native `--vkback` Vulkan switches (`VKB_NARROW_DST=0` default keeping safe `ALL_COMMANDS` `dst` alongside exact per-writer-bucket `src` narrowing; `VKB_ASYNC_COMPUTE=1` default hardware compute queue overlap; `VKB_DIRECT_SPIRV=1` default direct RDNA2→SPIR-V compute compiler; `VKB_RT_NOROBUST=1` default disabling SSBO/UBO bounds checking) |
| `VICTORY_HOT_OPEN` | Consecutive-frame threshold (`2..=64`, default `4` in `play-proton.sh`) to keep repeatedly written view blocks unguarded for 128 frames (`macbox-gdk` port) |
| `VICTORY_TRANSLATE_CLZERO` | `0` (leave) or `1` (force) AMD `clzero` loop translation at image load (auto-enabled when `!host_supports_clzero()`) |
| `VICTORY_GPU_PROFILE` / `VICTORY_GPU_PROFILE_SAMPLE` | Set `1` to enable release D3D12 timestamp profiling (Top-25 pipelines, default 1-in-`32` unbiased sampling; 0 overhead when off) |
| `VICTORY_PREP_PROFILE` | Set `1` to log per-frame `preparing_ms` phase breakdown (`lock_pre`, `ask`, `front`, `steps`, `fill`, `flush`, `card`, `heaps`, `send`) |
| `VICTORY_COALESCE_EXECUTE` / `VICTORY_JOINS` / `VICTORY_LATE_MOST` | Coalesce joined parts into one `ExecuteCommandLists` call (`1`), join limits (`12,64`), in-flight list limit (`384`) |
| `VICTORY_VK_PLAYBACK_PROBE` | Set `1` with `VICTORY_BACKEND=vulkan` to run a live `VkCommandPlayer` indirect-clamp probe at startup |
| `VICTORY_WARM_SKIP` / `VICTORY_WARM_USED` | Skip upfront PSO warming (`1`) or warm only `early-pipelines` (`1`); unset keeps full catalog pre-warm |
| `VICTORY_VRAM_ROOM_MB` | Explicit VRAM budget passed to `um/residency.rs` (`14336`, `16384`, `18432`, or unset/`Auto`) |
| `VICTORY_D3D12_ADAPTER` | Preferred GPU substring (e.g. `7900 XTX`) |
| `VICTORY_LOG` | Tracing filter (e.g. `warn,stats=info,victory_gpu::host=info`) |

## License & Credits

GPL-3.0-or-later ([LICENSE](LICENSE)). Derived from:
- [VIctory](https://github.com/Marvisak/VIctory) by Marvisak & contributors
- [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) by lobomfz ([docs/README-xmem.md](docs/README-xmem.md))
- [VKtory](https://github.com/vktory6/VKtory) (imported `greenfield/` native Vulkan backend: `umem`, `vkback`, `frame`, `vicrec`, `vkback-unix`)
- [macbox-gdk](https://github.com/0xjohnnydev/macbox-gdk) (`clzero` clear-loop translator & `HOT_OPEN` hot-page write-watch optimization)
- [`iceboerg00/larp-amd`](https://github.com/iceboerg00/larp-amd) (AMD Wave64→Wave32 compute fallback, water mosaic tile fix, expanded 12-shader bake protection, opt-in `VICTORY_HEAP_FIRST_LANE`)
- [`Tim-van-Oudheusden/VIctory-xmem-RDNA3`](https://github.com/Tim-van-Oudheusden/VIctory-xmem-RDNA3) (`packed_at` `gpu_mapped` guard & residency pacing thresholds)
- [`Slaktarn700/SlaktarnVI`](https://github.com/Slaktarn700/SlaktarnVI) (`range_allocator` lock/sentinel crash fix, `,64x64f50` water flow `texback`, `texture/ahead.rs` staging race fix)
- [`Androtim/MiniVI`](https://github.com/Androtim/MiniVI) (opt-in DXIL passes `DOM_LOADS`, `SIMPLIFY_CFG`, `LICM`, `INST_COMBINE`)
- [`larpcity/larp`](https://github.com/larpcity/larp) (`v1.2.3-amd` CPU/formats/XMA/DSP/HLE/DStorage/XAsync/shader-structuring optimizations and `VICTORY_SHADER_REPLACE` DXC validation architecture)
- Valhalla fork features by Slaktarn (FidelityFX FSR 4 / Frame Generation / mouse look)

This repository is not affiliated with Microsoft, AMD, Valve, or any game publisher. Use only with titles you own.
