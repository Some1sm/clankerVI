# Replacement Shaders (`VICTORY_SHADER_REPLACE`)

Drop hand-written SM 6.6 HLSL shader replacements here as `<hash>.<stage>.hlsl`, where:

- `<hash>` is the 16 lower-case hex digits printed by `victory` / `vkback` logs.
- `<stage>` is `compute`, `pixel`, `vertex`, or `mesh`.
- Entry point is `main`, compiled with `dxc` (SM 6.6, `-HV 2021 -O3 -Qstrip_reflect -Qstrip_debug`).

Compile all replacement shaders into `target/shader-replace/*.dxil`:

```sh
nix-shell --run './scripts/build-shader-replace.sh'
```

## Runtime Loading & Validation

Set `VICTORY_SHADER_REPLACE=<dir>` (or place compiled `.dxil` files under `shader-replace/` beside the executable or in `target/shader-replace/`). Set `VICTORY_SHADER_REPLACE=0` (or `off` / `none`) to disable replacement loading cleanly.

Every `<hash>.<stage>.dxil` is validated before use:

1. Valid DXBC container with exact size and `DXIL` part matching `<stage>`.
2. No embedded `RTS0` root signature (the host root signature comes from the translated console shader).
3. `PSV0` resource bindings are checked against the translated interface (`b0 space0` user data, `b/t/u<slot> space1` root descriptors, `s<n> space0` static samplers). Incompatible bindings are refused with a warning and fall back to the translated shader.

## Note on Upstream `larpcity/larp` Replacement Shaders

Upstream `larpcity/larp` (`v1.2.3-amd`) ships `.hlsl` replacements that rely on `larp`-specific descriptor table indirection registers (`t252` `table_lists` and `t253` `view_shifts` in `space1`, plus host `TraceRayInline` TLAS `RTAS` bindings). `clankerVI` does not expose `t252`/`t253`, so those `larp`-ABI shaders are intentionally omitted here while full `dxc` + `VICTORY_SHADER_REPLACE` tooling and `PSV0` validation are enabled.
