//! Per-shader GPU timestamp profiler (`VICTORY_GPU_PROFILE=1`).
//!
//! Brackets every title draw, mesh dispatch, compute dispatch, and `ExecuteIndirect`
//! on the host command list with D3D12 `TIMESTAMP` queries when `VICTORY_GPU_PROFILE=1`
//! is enabled (0 ms overhead when disabled). Completed timestamp pairs are read back
//! asynchronously from a persistent readback buffer 3 frames later and aggregated per
//! pipeline (`HostPipeline`) to surface the Top 25 GPU hotspots in ms/frame.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use super::Host;

/// Ring capacity in timestamp pairs (2 queries per pair = 128 Ki queries = 1 MiB readback).
const PAIRS: usize = 1 << 16;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Stage {
    Compute,
    AsyncCompute,
    Draw,
    Mesh,
    IndirectCompute,
    AsyncIndirectCompute,
    IndirectDraw,
    IndirectMesh,
}

impl Stage {
    fn tag(self) -> &'static str {
        match self {
            Stage::Compute => "CS",
            Stage::AsyncCompute => "ACS",
            Stage::Draw => "GFX",
            Stage::Mesh => "MS",
            Stage::IndirectCompute => "IND-CS",
            Stage::AsyncIndirectCompute => "IND-ACS",
            Stage::IndirectDraw => "IND-GFX",
            Stage::IndirectMesh => "IND-MS",
        }
    }
}

struct Ring {
    heap: ID3D12QueryHeap,
    _back: ID3D12Resource,
    /// Mapped host pointer to `[u64; 2 * PAIRS]`.
    data: usize,
    ticks_per_ms: f64,
}

// SAFETY: D3D12 heap/resource handles and the mapped CPU pointer are only read/cleared
// sequentially under `STATE` behind completed frame fences.
unsafe impl Send for Ring {}
// SAFETY: as above.
unsafe impl Sync for Ring {}

static RING: OnceLock<Option<Ring>> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(0);
static SAMPLE_SEQ: AtomicU64 = AtomicU64::new(0);

struct Pending {
    pair: usize,
    stage: Stage,
    pso: usize,
    frame: u64,
    weight: u64,
}

#[derive(Default)]
struct Agg {
    calls: u64,
    ticks: u64,
    max_ticks: u64,
}

#[derive(Default)]
struct State {
    pending: Vec<Pending>,
    names: HashMap<usize, String>,
    pipelines: HashMap<(usize, Stage), Agg>,
    total_ticks: u64,
    lost: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_GPU_PROFILE")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "on"))
    })
}

fn sample_rate() -> u64 {
    static RATE: OnceLock<u64> = OnceLock::new();
    *RATE.get_or_init(|| {
        std::env::var("VICTORY_GPU_PROFILE_SAMPLE")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n >= 1)
            .unwrap_or(32)
    })
}

fn ring() -> Option<&'static Ring> {
    RING.get_or_init(|| {
        let host = super::host()?;
        host.make_gpu_profile_ring()
            .inspect_err(|e| tracing::warn!(error = %e, "gpu_profile: failed to allocate timestamp ring"))
            .ok()
    })
    .as_ref()
}

impl Host {
    fn make_gpu_profile_ring(&self) -> windows::core::Result<Ring> {
        // SAFETY: creating a plain TIMESTAMP query heap and persistently mapped readback buffer.
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            self.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 2 * PAIRS as u32,
                    NodeMask: 0,
                },
                &mut heap,
            )?;
            let heap = heap.ok_or_else(windows::core::Error::empty)?;
            let back = self
                .read_back_buffer(16 * PAIRS as u64)
                .ok_or_else(windows::core::Error::empty)?;
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data))?;
            std::ptr::write_bytes(data.cast::<u8>(), 0, 16 * PAIRS);
            Ok(Ring {
                heap,
                _back: back,
                data: data as usize,
                ticks_per_ms: self.queue.GetTimestampFrequency()? as f64 / 1000.0,
            })
        }
    }
}

/// Records the opening timestamp before a draw or dispatch when `VICTORY_GPU_PROFILE=1`
/// using 1-in-N unbiased splitmix64 sampling (`VICTORY_GPU_PROFILE_SAMPLE`, default 32).
pub(crate) fn before(list: &ID3D12GraphicsCommandList) -> Option<usize> {
    if !on() {
        return None;
    }
    let rate = sample_rate();
    if rate > 1 {
        let mut x = SAMPLE_SEQ.fetch_add(1, Relaxed);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        if (x ^ (x >> 31)) % rate != 0 {
            return None;
        }
    }
    let ring = ring()?;
    let pair = (NEXT.fetch_add(1, Relaxed) as usize) % PAIRS;
    // SAFETY: `list` is open and `2 * pair < 2 * PAIRS`.
    unsafe { list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair as u32) };
    Some(pair)
}

/// Records the closing timestamp after a draw or dispatch and queues it for asynchronous readback.
pub(crate) fn after(
    list: &ID3D12GraphicsCommandList,
    pair: Option<usize>,
    stage: Stage,
    pso: usize,
    name: &str,
) {
    let (Some(pair), Some(ring)) = (pair, RING.get().and_then(Option::as_ref)) else {
        return;
    };
    // SAFETY: `list` is open; indices `2*pair..2*pair+2` and buffer range `16*pair..16*pair+16` are in bounds.
    unsafe {
        list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair as u32 + 1);
        list.ResolveQueryData(
            &ring.heap,
            D3D12_QUERY_TYPE_TIMESTAMP,
            2 * pair as u32,
            2,
            &ring._back,
            16 * pair as u64,
        );
    }
    let now = crate::frame::current();
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(Default::default);
    if !state.names.contains_key(&pso) {
        state.names.insert(pso, name.to_owned());
    }
    state.pending.push(Pending {
        pair,
        stage,
        pso,
        frame: now,
        weight: sample_rate(),
    });
    if state.pending.len().is_multiple_of(2048) {
        drain(ring, state, now);
    }
}

fn drain(ring: &Ring, state: &mut State, now: u64) {
    let pending = std::mem::take(&mut state.pending);
    for p in pending {
        if p.frame + 3 > now {
            state.pending.push(p);
            continue;
        }
        // SAFETY: `p.pair < PAIRS`, buffer is persistently mapped readback memory.
        let (start, end) = unsafe {
            let at = (ring.data as *mut u64).add(2 * p.pair);
            (at.read_volatile(), at.add(1).read_volatile())
        };
        if start == 0 || end == 0 {
            if p.frame + 30 > now {
                state.pending.push(p);
            } else {
                state.lost += p.weight;
            }
            continue;
        }
        // SAFETY: clear slot for reuse on wrap-around.
        unsafe {
            let at = (ring.data as *mut u64).add(2 * p.pair);
            at.write_volatile(0);
            at.add(1).write_volatile(0);
        }
        let raw_took = end.saturating_sub(start);
        let took = raw_took.saturating_mul(p.weight);
        state.total_ticks += took;
        let agg = state.pipelines.entry((p.pso, p.stage)).or_default();
        agg.calls += p.weight;
        agg.ticks += took;
        agg.max_ticks = agg.max_ticks.max(raw_took);
    }
}

/// Logs the Top 25 hottest pipelines in GPU ms/frame since the previous stats report.
pub(crate) fn report(frames: f64) {
    if !on() {
        return;
    }
    let Some(ring) = RING.get().and_then(Option::as_ref) else {
        return;
    };
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_mut() else {
        return;
    };
    drain(ring, state, crate::frame::current());
    if state.pipelines.is_empty() {
        return;
    }
    let frames = frames.max(1.0);
    let to_ms = |ticks: u64| ticks as f64 / ring.ticks_per_ms / frames;
    let total_ms = to_ms(state.total_ticks);
    let total_ticks = state.total_ticks.max(1) as f64;
    let mut ranked: Vec<((usize, Stage), Agg)> = state.pipelines.drain().collect();
    ranked.sort_unstable_by_key(|(_, a)| std::cmp::Reverse(a.ticks));

    let stages = [
        Stage::Compute,
        Stage::AsyncCompute,
        Stage::IndirectCompute,
        Stage::AsyncIndirectCompute,
        Stage::Mesh,
        Stage::IndirectMesh,
        Stage::Draw,
        Stage::IndirectDraw,
    ];
    let stage_summary: Vec<String> = stages
        .iter()
        .filter_map(|&st| {
            let (mut ticks, mut calls, mut count) = (0u64, 0u64, 0usize);
            for ((_, s), agg) in &ranked {
                if *s == st {
                    ticks += agg.ticks;
                    calls += agg.calls;
                    count += 1;
                }
            }
            (count > 0).then(|| {
                format!(
                    "{}={:.2}ms ({:.1}%, {:.0}c/{}p)",
                    st.tag(),
                    to_ms(ticks),
                    ticks as f64 * 100.0 / total_ticks,
                    calls as f64 / frames,
                    count
                )
            })
        })
        .collect();

    tracing::info!(
        "gpu_profile: by_stage ({} pipelines, total={:.2} ms/frame): {}",
        ranked.len(),
        total_ms,
        stage_summary.join(" | "),
    );
    tracing::info!(
        "gpu_profile: top {} pipelines (total_measured={:.2} ms/frame, lost={:.1}/frame)",
        ranked.len().min(25),
        total_ms,
        state.lost as f64 / frames,
    );
    for (rank, ((pso, stage), agg)) in ranked.into_iter().take(25).enumerate() {
        let name = state.names.get(&pso).map_or("?", String::as_str);
        let pct = agg.ticks as f64 * 100.0 / total_ticks;
        let max_us = agg.max_ticks as f64 / (ring.ticks_per_ms / 1000.0);
        tracing::info!(
            "  #{:02} [{:7}] {:.3} ms/f ({:5.1}%) | {:5.1} calls/f | max {:7.1} us | {}",
            rank + 1,
            stage.tag(),
            to_ms(agg.ticks),
            pct,
            agg.calls as f64 / frames,
            max_us,
            name,
        );
    }
    state.total_ticks = 0;
    state.lost = 0;
}
