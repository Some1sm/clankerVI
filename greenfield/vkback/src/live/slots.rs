//! Live's slot reads (`SlotRead`s an Execute or a list call brings): the slot cache, the resolve and
//! `write_view`. Moved out of live.rs (AGENTS.md
//! rule 4).

use super::*;

impl Live {
    /// The slots the backend did not write as their words say leave the cache (`uncache`); those
    /// nulled by a supersede leave it too and their words are remembered (`stale_words`).
    #[inline]
    fn forget_slots(&mut self) {
        if self.be.superseded.is_empty() && self.be.uncache.is_empty() {
            return;
        }
        // (Those first: their words are read from the cache.)
        for a in self.be.superseded.drain(..) {
            let words = self.slot_cache.get(a);
            if words != [0; 3] {
                self.stale_words.insert(a, words);
                self.slot_cache.remove(a);
            }
        }
        for a in self.be.uncache.drain(..) {
            self.slot_cache.remove(a);
        }
    }

    /// The slots to write again at this Execute, with the words title memory holds now: those
    /// refused for want of texture room now there is room, those held back for a new image, and
    /// those left null for a cause that can pass whose retry is due
    /// (`VulkanBackend::take_retry_slots`).
    pub(super) fn retry_slot_reads(&mut self) -> Vec<SlotRead> {
        let retry = self
            .be
            .take_retry_slots()
            .into_iter()
            .filter_map(|addr| {
                let mut b = [0u8; 12];
                if !peek_small(addr, &mut b) {
                    // Counted (rule 5; dropped without a word until 2026-11-28).
                    self.be.retry_dropped(addr, "slot to write again is no longer readable title memory (left as it is)");
                    return None;
                }
                Some(SlotRead { addr, words: std::array::from_fn(|i| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap())) })
            })
            .collect();
        // (The retries that came due are uncached by `take_retry_slots`: out of the cache before
        // they are read, or the read is a cache hit and writes nothing.)
        self.forget_slots();
        retry
    }

    pub(super) fn slot_reads(&mut self, slots: &[SlotRead], seq: u64) {
        if slots.is_empty() {
            return;
        }
        let t0 = crate::tick::Tick::now();
        // Latency trace: the split of a slot read pass that made images (`imgbatch`, image-create).
        let before = (crate::lat::on() && self.be.index_slots).then(|| (self.be.prof_snap(), crate::lat::thread_usage()));
        self.slot_reads_inner(slots, seq);
        if let Some((snap, use0)) = before {
            let wall = t0.elapsed();
            crate::lat::split_line("imgbatch", "be:  of which placed image creation (write_view)", 20, slots.len(), &snap, &self.be.prof_snap(), wall, use0);
        }
        // (Two labels: the slots an Execute brings, picked by index, are most of the writes.)
        self.be.pf(if self.be.index_slots { "live: slot_reads at Execute (index slots)" } else { "live: slot_reads in lists (resolve, cache, write_view)" }, t0);
    }

    pub(super) fn slot_reads_inner(&mut self, slots: &[SlotRead], seq: u64) {
        if slots.is_empty() {
            return;
        }
        self.ev_counts[4] += slots.len() as u64;
        let (ps, pe) = self.be.primary_view_heap();
        self.slot_cache.set_primary(ps, pe);
        let tracing = self.trace.is_some();
        let index_slots = self.be.index_slots;
        let mut has_hooks = self.be.has_slot_hooks();
        let need_cur_reads = self.be.precise && !self.be.direct;
        let view_align = self.be.view_align();
        let texel_align = self.be.texel_align();
        let limit = crate::SLOT_STRIDES_COUNT.min(u64::from(self.be.cfg.heap_slots)) as u32;
        let fast_aside = !tracing
            && self.be.live
            && !need_cur_reads
            && self.be.collecting()
            && self.be.strides.is_some()
            && self.be.stride_owed.is_none()
            && self.be.watch.is_none()
            && !crate::tlcap::on()
            && self.be.slot_dbg.is_empty()
            && crate::envc!("VKB_WATCH_BIND").is_err()
            && crate::envc!("VKB_COVER").is_err()
            && crate::envc!("VKB_WATCH_SHADER").is_err();
        let mut aside_guard: Option<std::cell::RefMut<'_, crate::descjob::Aside>> = None;
        let (mut hits, mut not_view, mut written) = (0u64, 0u64, 0u64);
        for r in slots {
            let known_index = if !tracing && r.addr >= ps && r.addr < pe && (r.addr & 31) == 0 {
                let index = ((r.addr - ps) >> 5) as u32;
                if let Some(cached) = self.slot_cache.primary_slot_mut(index)
                    && *cached == r.words
                {
                    hits += 1;
                    if need_cur_reads {
                        aside_guard = None;
                        self.be.slot_read_at_index(r.addr, index);
                    } else if has_hooks
                        && u64::from(index) < crate::SLOT_STRIDES_COUNT
                        && (self.be.slot_flags.get(index) & crate::slotcache::FLAG_HOOK) != 0
                    {
                        aside_guard = None;
                        self.be.slot_read_hook(index);
                    }
                    continue;
                }
                Some(index)
            } else if r.addr & DEDUPED != 0 {
                // A read the PE side left out (`VICTORY_VKBACK_DEDUPE=check`, address bit 63): not
                // processed (as with the dedupe on), only checked: it must neither change the slot
                // nor touch a depth twin.
                let a = r.addr & !DEDUPED;
                crate::tlcap::slot_read(a);
                self.dedupe_check[0] += 1;
                if !self.slot_cache.holds(a, r.words) {
                    self.dedupe_check[1] += 1;
                }
                if self.be.twin_relevant(a) {
                    self.dedupe_check[2] += 1;
                }
                continue;
            } else {
                if !tracing
                    && let Some(cached) = self.slot_cache.slot_mut(r.addr)
                    && *cached == r.words
                {
                    hits += 1;
                    aside_guard = None;
                    self.be.slot_read_at(r.addr);
                    continue;
                }
                None
            };
            // A slot nulled because its placed texture was superseded, read with the words it had
            // then: left null at the index slots, written again when a list reads it (a draw's
            // table), as victory-gpu makes such a record's texture only at its first use
            // (`VulkanBackend::supersede_placed`). Other words: an ordinary write.
            if !self.stale_words.is_empty() {
                if index_slots && self.stale_words.get(&r.addr) == Some(&r.words) {
                    aside_guard = None;
                    self.be.retry_dropped(r.addr, "slot of a superseded placed texture read with its old words at the index slots (null until a list reads it)");
                    continue;
                }
                // Counted: how often the reference's "a draw's read makes it again" happens here.
                if self.stale_words.remove(&r.addr) == Some(r.words) {
                    aside_guard = None;
                    self.be.note("slot of a superseded placed texture read by a list with its old words (written again)", || format!("{:#x}", r.addr));
                }
            }
            if !tracing
                && let Some(index) = known_index
                && r.words[0] != frame::views::VIEW_TAG
            {
                if fast_aside
                    && index < limit
                    && self.be.stride_owed.is_none()
                    && (self.be.slot_flags.get(index) & (crate::slotcache::FLAG_HOOK | crate::slotcache::FLAG_IMAGE | crate::slotcache::FLAG_RETRY)) == 0
                {
                    if self.be.is_slot_non_null(index) {
                        if let Some(w) = self.be.slot_non_null.get_mut((index as usize) >> 6) {
                            *w &= !(1u64 << (index & 63));
                        }
                        let had_buf = self.be.slot_flags.clear(index, crate::slotcache::FLAG_BUFFER);
                        aside_guard.get_or_insert_with(|| self.be.aside.borrow_mut()).push_null(index, had_buf.then_some(0));
                        written += 1;
                    }
                    if let Some(cached) = self.slot_cache.primary_slot_mut(index) {
                        *cached = r.words;
                    }
                    not_view += 1;
                    continue;
                }
                aside_guard = None;
                if has_hooks || need_cur_reads {
                    self.be.slot_read_at_index(r.addr, index);
                }
                if self.be.is_slot_non_null(index) {
                    self.be.clear_non_view_slot(index);
                    written += 1;
                }
                if let Some(cached) = self.slot_cache.primary_slot_mut(index) {
                    *cached = r.words;
                }
                not_view += 1;
                continue;
            }
            let resolved = self.table.resolve_ref(r.words);
            if fast_aside
                && let Some(index) = known_index
                && index < limit
                && self.be.stride_owed.is_none()
                && (self.be.slot_flags.get(index) & (crate::slotcache::FLAG_HOOK | crate::slotcache::FLAG_IMAGE | crate::slotcache::FLAG_RETRY)) == 0
                && let ResolvedRef::View(v) = resolved
            {
                let fast = match v {
                    frame::views::ViewRef::Constant { address, size } => {
                        Some((0u32, true, false, address, u64::from(size), 0u32, false, 0u32))
                    }
                    frame::views::ViewRef::Shader { resource, desc: Some(d) }
                        if d[1] == 1 && resource != 0 && self.known.contains(&resource) =>
                    {
                        self.be.buffers.get(&resource).map(|&(base, rsize)| {
                            let (first, num, stride, raw) = crate::viewdesc::buffer(true, d);
                            let (at, len, entry, typed) = VulkanBackend::buffer_view_layout(base, rsize, d[0], first, num, stride, raw);
                            (0u32, false, true, at, len, entry, typed, d[0])
                        })
                    }
                    frame::views::ViewRef::Unordered { resource, desc: Some(d), .. }
                        if d[1] == 1 && resource != 0 && self.known.contains(&resource) =>
                    {
                        self.be.buffers.get(&resource).map(|&(base, rsize)| {
                            let (first, num, stride, raw) = crate::viewdesc::buffer(false, d);
                            let (at, len, entry, typed) = VulkanBackend::buffer_view_layout(base, rsize, d[0], first, num, stride, raw);
                            (1u32, false, true, at, len, entry, typed, d[0])
                        })
                    }
                    frame::views::ViewRef::Placed { unordered, address, resource, desc: d, .. }
                        if resource[0] == 1 && (unordered || d[1] != crate::viewdesc::SRV_STRUCTURE) =>
                    {
                        let (first, num, stride, raw) = crate::viewdesc::buffer(!unordered, d);
                        if first == 0 {
                            let rsize = u64::from(resource[4]) | u64::from(resource[5]) << 32;
                            let raw = raw || d[0] == 39;
                            let (at, len, entry, typed) = VulkanBackend::buffer_view_layout(address, rsize, d[0], 0, num, stride, raw);
                            Some((if unordered { 1u32 } else { 0u32 }, false, true, at, len, entry, typed, d[0]))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some((kind, cbv, twin, at, len, entry, typed, format)) = fast {
                    if at == 0 {
                        if !self.be.view_addr.set_primary_slot(index, 0) {
                            self.be.view_addr.insert(r.addr, 0);
                        }
                        if entry != 0 {
                            self.be.slot_flags.set(index, crate::slotcache::FLAG_BUFFER);
                        }
                        self.be.issues.hit("buffer view of address 0 (null)", || format!("slot {index} len {len}"));
                        if let Some(w) = self.be.slot_non_null.get_mut((index as usize) >> 6) {
                            *w &= !(1u64 << (index & 63));
                        }
                        aside_guard.get_or_insert_with(|| self.be.aside.borrow_mut()).push_null(index, Some(entry));
                        self.be.slot_writes.0 += 1;
                        if let Some(cached) = self.slot_cache.primary_slot_mut(index) {
                            *cached = r.words;
                        }
                        written += 1;
                        continue;
                    }
                    if at.is_multiple_of(view_align) && (!typed || at.is_multiple_of(texel_align)) {
                        if !self.be.view_addr.set_primary_slot(index, at) {
                            self.be.view_addr.insert(r.addr, at);
                        }
                        let va = if cbv { 0 } else { at };
                        if va != 0 || entry != 0 {
                            self.be.slot_flags.set(index, crate::slotcache::FLAG_BUFFER);
                        }
                        let mut job = crate::descjob::BufJob {
                            index,
                            kind,
                            cbv,
                            twin,
                            addr: at,
                            len,
                            texel: typed.then_some((kind == 0, format)),
                            entry: Some(entry),
                            null_mask: 0,
                        };
                        aside_guard.get_or_insert_with(|| self.be.aside.borrow_mut()).push_buf(&mut job);
                        if let Some(w) = self.be.slot_non_null.get_mut((index as usize) >> 6) {
                            *w |= 1u64 << (index & 63);
                        }
                        self.be.slot_writes.0 += 1;
                        if let Some(cached) = self.slot_cache.primary_slot_mut(index) {
                            *cached = r.words;
                        }
                        written += 1;
                        continue;
                    }
                }
            }
            aside_guard = None;
            if let Some(t) = self.trace.as_mut() {
                use std::io::Write;
                let mut line = format!("    slot {:#x} {:x?} -> {:?}", r.addr, r.words, resolved);
                line.truncate(400);
                let _ = writeln!(t, "{line}");
            }
            match known_index {
                Some(index) => {
                    if has_hooks || need_cur_reads {
                        self.be.slot_read_at_index(r.addr, index);
                    }
                }
                None => self.be.slot_read_at(r.addr),
            }
            if tracing && self.slot_cache.holds(r.addr, r.words) {
                continue;
            }
            // Cached: slots that resolved, and slots whose words are no view at all (`NotAView`: the tag alone
            // says so, whatever the view table holds, and the write is the same null each time; ~11.5k index slots a
            // present were resolved and nulled again, prison30.md). A slot whose answer depends on the table (stale
            // generation, past the table, bad shape) is tried again. The backend's own writes to a slot uncache it
            // (`forget_slots`), as for views.
            let cache_words = match resolved {
                ResolvedRef::View(v) => {
                    match v {
                        frame::views::ViewRef::Constant { .. } | frame::views::ViewRef::Placed { .. } => {}
                        _ => {
                            for res in v.resources() {
                                if res != 0 && !self.known.contains(&res) {
                                    ensure_obj(&self.objects, &mut self.known, &mut self.created, &mut self.stats, &mut self.be, res, seq);
                                }
                            }
                        }
                    }
                    true
                }
                ResolvedRef::NotAView(_) => {
                    not_view += 1;
                    true
                }
                _ => {
                    not_view += 1;
                    false
                }
            };
            if let Some(index) = known_index {
                if let Some(cached) = self.slot_cache.primary_slot_mut(index) {
                    *cached = if cache_words { r.words } else { [0; 3] };
                }
            } else {
                match (self.slot_cache.slot_mut(r.addr), cache_words) {
                    (Some(c), true) => *c = r.words,
                    // `remove`, not a zero store: an odd address's entry goes (zeros would read as a hit).
                    (Some(_), false) => self.slot_cache.remove(r.addr),
                    (None, true) => self.slot_cache.insert(r.addr, r.words),
                    (None, false) => {}
                }
            }
            self.be.write_slot_uncounted_at(r.addr, known_index, r.words, resolved);
            has_hooks = self.be.has_slot_hooks();
            written += 1;
            if !self.be.superseded.is_empty() || !self.be.uncache.is_empty() {
                self.forget_slots();
            }
        }
        self.ev_counts[6] += hits;
        self.ev_counts[7] += not_view;
        if index_slots {
            self.ev_counts[8] += not_view;
        }
        self.be.hot_write_view.set(self.be.hot_write_view.get() + written);
    }
}
