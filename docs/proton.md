# Running VIctory (Valhalla-xmem + Community Cherry-Picks) on NixOS + Proton + RX 7900 XTX

This workspace builds on **[Skrills68/Valhalla-xmem](https://github.com/Skrills68/Valhalla-xmem)** (itself built on `lobomfz/VIctory-xmem`), using a patched Mesa 26.3.1 RADV driver + patched `vkd3d-proton` to map title memory straight into GPU-visible BAR memory on AMD cards with **Resizable BAR**. That eliminates per-frame host/device memory copies.

## 1. NixOS System Requirements

- **AMD GPU with Resizable BAR enabled** (verified on RX 7900 XTX: 24 GiB VRAM == 24 GiB host-visible BAR).
- **`vm.max_map_count` raised** so `xmem` physical-page mappings succeed:
  ```nix
  boot.kernel.sysctl."vm.max_map_count" = 2147483642;
  ```
  Or temporarily: `sudo sysctl -w vm.max_map_count=2147483642`.
- **32 GB RAM + swap** (or 64 GB RAM).

## 2. Building `victory.exe` and Patched Drivers

Enter `nix-shell` (or invoke with `nix-shell --run ...`):

```bash
# Build victory.exe (diagnostics profile, includes F3 stats panel & FG support)
nix-shell --run "./scripts/build-proton.sh --profile diag"

# Build patched Mesa 26.3.1 RADV + patched vkd3d-proton into ~/.cache/victory-xmem/drivers
nix-shell --run "./scripts/build-proton.sh --drivers"
```

## 3. Running Tests Under Proton

```bash
nix-shell --run "./scripts/test-proton.sh --probe-only"
```

Note: `scripts/test-proton.sh --all` references legacy `victory-gpu::host::refresh_tests` unit tests from the old copying renderer; `victory-hle::dsp` and `victory-core` tests can be run directly via `cargo test` / `cargo xwin test`.

## 4. Launching a Title

1. Copy `victory.example.toml` to `victory.toml` and point paths outside the repository (`Z:\...`).
2. Pre-translate shaders (optional, skips non-shader media/texture packs):
   ```bash
   ./scripts/play-proton.sh --shaders /path/to/game/shaders.rpf
   ```
3. Launch (uses patched RADV via `VK_DRIVER_FILES` and patched `d3d12.dll`/`d3d12core.dll` in the Proton prefix):
   ```bash
   ./scripts/play-proton.sh --exe /path/to/game/title.exe --res 2560x1440
   ```
   Add `--fsr` (AMD FidelityFX upscaler; DLLs in `~/.cache/victory-xmem/dlls/fidelityfx/`), `--fg` (FidelityFX frame generation, diag build), `--raytracing` (`VICTORY_BVH_BUILDER=1`), or `--safe`.

## 5. Community Cherry-Picks Included

- **Audio DSP Mono Convolution (`VICTORY_DSP_CONVOLVE`, `VICTORY_DSP_GAIN`)** from `trustno1-coder/VIctory-NVIDIA`: computes 1024-frame mono convolutions (in-world speakers, reverb).
- **Deterministic Static Sampler Ordering (`VICTORY_SAMPLER_ORDER`)** from `fxceless/victory-fork`: stabilizes static sampler indices across runs so driver pipeline caches stay valid.
- **Air-Probe Lighting Bound (`VICTORY_AMBIENT_AIR_PROBES`)** & **Translucent Backlight Clear (`VICTORY_TRANSLUCENT_BACKLIGHT`)** from `ZigZagBoi1/ScarlettPort`: removes indoor orange veil and light bleeding through walls without RT.
- **Over-32 KiB Mesh Shader Linking** from `ZigZagBoi1/ScarlettPort`: trims oversized mesh shader outputs to what the paired pixel shader reads.
- **Precompile Non-Shader Extension Skip** from `readmet3xt-lab/foxhound`: skips `.ttpf`, `.png`, `.bik`, `.bk2`, `.wem`, `.bnk`, `.xml`, etc. during `victory shaders`.
- **Proton Guards**: `victory_core::wine`, `CreateFileW` fallback for `dstorage` `ReOpenFile`, case-insensitive title DLL discovery, and `OwnTls::save()` null TEB guard.
