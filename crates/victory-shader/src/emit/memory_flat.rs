//! Loads of title memory by address that share one view over the title window.
//!
//! [`Lower::memory`] picks a view over the title window by an address's 2 GiB slice (a heap handle
//! with each lane's own index). Console code reads a node's fields with a run of
//! `global_load_dword* v, v[a:a+1], off offset:N` from one register pair; one handle per load gave
//! each its own waterfall loop on RADV (`f22a76fc`, the frame's costliest ray walker). Here a run
//! takes one view at its first load's address and reads every load at that byte plus its offset's
//! difference. A lane whose load lies in another slice than the first's takes that load again
//! through its own view, exactly as before, after all loads of the run: fix-ups between the loads
//! would split them into one waterfall each again. Every lane reads the same bytes as with one
//! view per load: in the first load's slice, `(lo + off) & MASK` is `(lo + off0) & MASK + (off -
//! off0)`. (Since a flat view reaches 64 KiB past its slice, the fix-up is all but never taken;
//! it keeps the run exact at a slice's end.)

use super::super::shader::FLAT_SLICE_BITS;
use super::{Attr, Bin, Lower, V, Why, pred};
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{Inst, Reg};
use crate::resource::MEMORY;

/// Dwords of a `global_load_dword*`.
fn dwords(name: &str) -> Option<u8> {
    match name.strip_prefix("global_load_")? {
        "dword" => Some(1),
        "dwordx2" => Some(2),
        "dwordx3" => Some(3),
        "dwordx4" => Some(4),
        _ => None,
    }
}

/// A load by address in the shape a run takes: `(address VGPR, offset, dwords, first result VGPR)`.
fn plain_load(inst: &Inst) -> Option<(u8, i32, u8, u8)> {
    let Fields::Flat {
        dst: Some(Operand::Vector { reg: dst, .. }),
        addr: Some(Operand::Vector { reg: addr, .. }),
        saddr,
        offset,
        lds: false,
        ..
    } = &inst.fields
    else {
        return None;
    };
    if !matches!(saddr, None | Some(Operand::Scalar { code: NULL, .. })) {
        return None;
    }
    Some((*addr, i32::from(*offset), dwords(inst.name())?, *dst))
}

impl<'a> Lower<'a> {
    /// The loads by address that share the view of the one at `(b, i)`: it and the
    /// `global_load_*` right after it (only `s_nop` and waits between) that read the same values
    /// of the same kind of address register pair, under the same guard, outside whole-wave
    /// sections. Loads move up to the first one; nothing between them reads or writes memory.
    pub(super) fn flat_load_run(&self, b: usize, i: usize) -> Vec<usize> {
        let insts = &self.x.p.blocks[b].insts;
        let address = |inst: &Inst| {
            let (reg, ..) = plain_load(inst)?;
            Some((inst.read(Reg::V(reg))?, inst.read(Reg::V(reg + 1))?))
        };
        let Some(first) = address(&insts[i]) else {
            return vec![i];
        };
        let guard = self.x.st.guards[b][i];
        let sections = self.idx.sections.get(&b);
        let mut run = vec![i];
        for (j, inst) in insts.iter().enumerate().skip(i + 1) {
            let name = inst.name();
            if name == "s_nop" || name.starts_with("s_waitcnt") {
                continue;
            }
            let member = address(inst) == Some(first)
                && self.scalar.get(&(b, j)).is_some_and(|a| a.param == MEMORY)
                && self.x.st.guards[b][j] == guard
                && sections.is_none_or(|s| !s.contains_key(&j));
            if !member {
                break;
            }
            run.push(j);
        }
        run
    }

    /// Lowers the run of loads `run` (in block `b`, [`Self::flat_load_run`]) at its first load:
    /// one view ([`Self::memory_loads`]), then each load's results written in order.
    pub(super) fn memory_load_run(&mut self, b: usize, run: &[usize]) -> Result<(), Why> {
        let insts: &'a [Inst] = &self.x.p.blocks[b].insts;
        let first = &insts[run[0]];
        let (areg, ..) = plain_load(first).ok_or("a global load")?;
        let word = |l: &mut Self, k: u8| -> Result<V, Why> {
            let v = first.read(Reg::V(areg + k)).ok_or("a global address")?;
            l.i32_of(v)
        };
        let (lo, hi) = (word(self, 0)?, word(self, 1)?);
        let guard = self.memory_guard(b, run[0])?;
        let parts: Vec<(i32, u8)> = run
            .iter()
            .map(|&j| plain_load(&insts[j]).map(|(_, off, n, _)| (off, n)).ok_or("a global load"))
            .collect::<Result<_, _>>()?;
        for &j in &run[1..] {
            self.flat_done.insert((b, j));
        }
        let words = self.memory_loads(lo, hi, &parts, guard);
        for (&j, words) in run.iter().zip(words) {
            let inst = &insts[j];
            let (.., dst) = plain_load(inst).ok_or("a global load")?;
            for (k, x) in words.into_iter().enumerate() {
                self.write(inst, Reg::V(dst + k as u8), x, guard);
            }
        }
        Ok(())
    }

    /// Loads of `n` dwords each at title address `lo`, `hi` plus `off`, for each `(off, n)` of
    /// `parts`, through one view at the first part's address: every part at that byte plus its
    /// offset's difference, all in one block; then, for each later part, the lanes whose address
    /// lies in another slice than the first part's load it again through their own view (as
    /// [`Self::memory`] per part does). `guard`: the lanes that run, for the past-the-window count.
    pub(super) fn memory_loads(&mut self, lo: V, hi: V, parts: &[(i32, u8)], guard: Option<V>) -> Vec<Vec<V>> {
        let (i32t, res) = (self.s.t.i32, self.s.t.res_ret);
        let (iu, align) = (self.s.m.undef(i32t), self.s.m.i32(4));
        let load = |l: &mut Self, h: V, byte: V, n: u8| -> Vec<V> {
            let c = l.cur;
            let mask = l.s.m.i8((1u8 << n) - 1);
            let r = l.s.op(c, "rawBufferLoad.f32", Attr::ReadOnly, res, 139, &[h, byte, iu, mask, align]);
            (0..n)
                .map(|k| {
                    let x = l.s.m.extract(c, r, u32::from(k));
                    l.as_int(x)
                })
                .collect()
        };
        let off0 = parts[0].0;
        let (lo0, hi0) = self.address_plus(lo, hi, off0);
        let (h, byte) = self.memory(lo0, hi0, guard, false);
        self.memory_shared += parts.len() as u32 - 1;
        let mut words = Vec::with_capacity(parts.len());
        for &(off, n) in parts {
            let byte = match off - off0 {
                0 => byte,
                d => {
                    let k = self.s.m.i32(d as u32);
                    self.s.m.bin(self.cur, Bin::Add, byte, k)
                }
            };
            words.push(load(self, h, byte, n));
        }
        let records_flat =
            !super::host_vkback() && super::flat_memory() && super::super::shader::records() != 0;
        let slice_bits: u32 = if super::host_vkback() {
            FLAT_SLICE_BITS
        } else if records_flat {
            31
        } else {
            16
        };
        let mask = self.s.m.i32(((1u64 << slice_bits) - 1) as u32);
        let base_lo = if records_flat {
            let space = self.s.m.i32(super::super::shader::RECORDS_SPACE);
            self.s.m.bin(self.cur, Bin::Sub, lo0, space)
        } else {
            lo0
        };
        let within = self.s.m.bin(self.cur, Bin::And, base_lo, mask);
        for (k, &(off, n)) in parts.iter().enumerate().skip(1) {
            let d = off - off0;
            if d == 0 {
                continue;
            }
            // Off the first part's slice/page: the byte in it is below 0 (wraps) or past 1 << slice_bits.
            let c = self.cur;
            let kd = self.s.m.i32(d as u32);
            let at = self.s.m.bin(c, Bin::Add, within, kd);
            let slice = self.s.m.i32(1u32 << slice_bits);
            let off_page = self.s.m.cmp(c, pred::IUGE, at, slice);
            let fix = self.begin_guarded(Some(off_page));
            let (lo_k, hi_k) = self.address_plus(lo, hi, off);
            let (h_k, byte_k) = self.memory(lo_k, hi_k, guard, false);
            let own = load(self, h_k, byte_k, n);
            let pairs: Vec<(V, V)> = own.into_iter().zip(words[k].iter().copied()).collect();
            words[k] = self.end_guarded(fix, &pairs);
        }
        words
    }
}
