//! The compile line's draw (`pipewait`) and top-left FPS + 1% low HUD: panels (`overlay.rs`)
//! blended into the swapchain image (`blend.rs`).
use super::{overlay, Presenter};
use crate::dev::Dev;
use ash::vk;
use std::collections::VecDeque;
use std::time::Instant;

/// Rolling FPS and 1% low tracker for the native Vulkan presenter HUD.
pub(super) struct FpsHud {
    enabled: bool,
    last_frame: Option<Instant>,
    dts: VecDeque<f64>,
    last_refresh: Instant,
    cached_text: String,
    cached_size: (u32, u32),
    cached_eh: u32,
}

impl FpsHud {
    pub(super) fn new() -> Self {
        let enabled = !std::env::var("VICTORY_PANEL").is_ok_and(|v| v.trim() == "0");
        Self {
            enabled,
            last_frame: None,
            dts: VecDeque::with_capacity(240),
            last_refresh: Instant::now(),
            cached_text: String::new(),
            cached_size: (0, 0),
            cached_eh: 0,
        }
    }

    /// Records a presented frame and returns `Some(text_changed)` when ready to draw.
    pub(super) fn record_frame(&mut self) -> Option<bool> {
        if !self.enabled {
            return None;
        }
        let now = Instant::now();
        if let Some(prev) = self.last_frame.replace(now) {
            let dt = now.duration_since(prev).as_secs_f64();
            if dt > 0.0 && dt <= 2.0 {
                if self.dts.len() >= 240 {
                    self.dts.pop_front();
                }
                self.dts.push_back(dt);
            }
        }
        if self.dts.len() < 2 {
            return None;
        }
        let need_refresh = self.cached_text.is_empty() || now.duration_since(self.last_refresh).as_millis() >= 250;
        if need_refresh {
            self.last_refresh = now;
            let mut sum_1s = 0.0f64;
            let mut count_1s = 0usize;
            for &dt in self.dts.iter().rev().take(60) {
                sum_1s += dt;
                count_1s += 1;
                if sum_1s >= 1.0 {
                    break;
                }
            }
            let avg_dt = (sum_1s / count_1s as f64).max(1e-6);
            let avg_fps = 1.0 / avg_dt;
            let avg_ms = avg_dt * 1000.0;

            let mut sorted: Vec<f64> = self.dts.iter().copied().collect();
            sorted.sort_by(|a, b| b.total_cmp(a));
            let top_k = ((sorted.len() as f64) * 0.01).ceil().max(1.0) as usize;
            let mean_slow = sorted[..top_k].iter().sum::<f64>() / top_k as f64;
            let low1_fps = 1.0 / mean_slow.max(1e-6);

            let new_text = format!("FPS {avg_fps:.1} | 1% LOW {low1_fps:.1} | {avg_ms:.1}ms");
            let changed = new_text != self.cached_text;
            self.cached_text = new_text;
            Some(changed)
        } else {
            Some(false)
        }
    }
}

impl Presenter {
    /// Records the line "`text`" with its bar at `done`/`total` over `dst` (TRANSFER_DST_OPTIMAL,
    /// left so). Nothing when the window is too small for the panel or the blend draw is missing.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_line(&mut self, d: &Dev, cb: vk::CommandBuffer, idx: usize, dst: vk::Image, text: &str, done: usize, total: usize) -> Result<(), String> {
        let (ew, eh) = (self.extent.width, self.extent.height);
        let (pw, ph, px) = overlay::panel(text, done, total, eh);
        let (Some((x, y)), Some(bl)) = (overlay::place(pw, ph, ew, eh), self.blend.as_ref()) else {
            return Ok(());
        };
        let bytes = px.len() as u64 * 4;
        if self.panel.as_ref().is_none_or(|b| b.size < bytes) {
            if let Some(b) = self.panel.take() {
                d.free_buf(b);
            }
            self.panel = Some(d.buffer(bytes, vk::BufferUsageFlags::STORAGE_BUFFER, true)?);
        }
        let b = self.panel.as_ref().unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(px.as_ptr().cast::<u8>(), b.ptr, bytes as usize);
            // What was recorded before wrote dst; the draw reads and blends it.
            bl.record(cb, idx, dst, (ew, eh), b.addr, (x, y, pw, ph));
        }
        Ok(())
    }

    /// Blends the top-left FPS and 1% low HUD into `dst` (TRANSFER_DST_OPTIMAL, left so).
    pub(super) unsafe fn draw_fps(&mut self, d: &Dev, cb: vk::CommandBuffer, idx: usize, dst: vk::Image) -> Result<(), String> {
        let (ew, eh) = (self.extent.width, self.extent.height);
        let eh_changed = eh != self.fps_hud.cached_eh;
        let Some(changed) = self.fps_hud.record_frame() else {
            return Ok(());
        };
        let need_upload = changed || self.fps_panel.is_none() || eh_changed;
        if need_upload {
            let (pw, ph, px) = overlay::text_panel(&self.fps_hud.cached_text, eh);
            let bytes = px.len() as u64 * 4;
            if self.fps_panel.as_ref().is_none_or(|b| b.size < bytes) {
                if let Some(b) = self.fps_panel.take() {
                    d.free_buf(b);
                }
                self.fps_panel = Some(d.buffer(bytes, vk::BufferUsageFlags::STORAGE_BUFFER, true)?);
            }
            let b = self.fps_panel.as_ref().unwrap();
            unsafe {
                std::ptr::copy_nonoverlapping(px.as_ptr().cast::<u8>(), b.ptr, bytes as usize);
            }
            self.fps_hud.cached_size = (pw, ph);
            self.fps_hud.cached_eh = eh;
        }
        let (pw, ph) = self.fps_hud.cached_size;
        let (Some((x, y)), Some(bl), Some(b)) = (overlay::place_top_left(pw, ph, ew, eh), self.blend.as_ref(), self.fps_panel.as_ref()) else {
            return Ok(());
        };
        unsafe {
            bl.record(cb, idx, dst, (ew, eh), b.addr, (x, y, pw, ph));
        }
        Ok(())
    }
}
