//! The title's buffer copies, done on the card at their place in the list
//! (`VICTORY_COPIES_IN_PLACE`, on by default; `0`: all at submission, on the
//! CPU, as before).
//!
//! A buffer copy was done in title memory when its list was submitted, before
//! any draw of the submission ran, and the host copies refreshed after it.
//! That is another order than the list's: draws ahead of the copy read what
//! it put; of two copies to the same bytes with a draw behind each, both
//! draws read the second; a source that a dispatch of the same submission
//! writes first was read as it was before it; and a destination the
//! submissions in the air still read changed under them (where its host copy
//! has one side only, `crate::shadow::card_all`).
//!
//! Now the list copies, in the destination's host copy: out of the source's
//! host copy where shaders write that one, else out of upload memory of the
//! list that takes the source's bytes when the list is submitted (a source
//! shaders never wrote is the title's CPU's, or a copy's put there earlier in
//! the submission). What is written there is a shader's write from then on:
//! the bytes are declared, and what the card made of them is put into title
//! memory before the title is told of the submission.
//!
//! Title memory takes the copy at submission as well, as it did: fills of
//! upload memory, textures and host copies that lie over the same bytes read
//! it there. The reference of the destination's host copy takes the same
//! bytes ([`Shadow::placed_copy`]), so what the landing finds is what the card
//! made of them afterwards (a counter copied to zero and counted up; a source
//! that a shader wrote in between), and nothing is sent up over it. Where
//! flights in the air may write the source or the destination this is left to
//! the landing: what they wrote is not in title memory yet, and what they
//! will put there must not stand over this copy's bytes. If a step of the
//! submission reads the destination on the CPU, it waits for them instead
//! ([`Placed::waits`]).
//!
//! Copies to memory that has no host copy yet are done as before: nothing on
//! the card has read or written it. So are those of more than 8 MiB out of
//! memory shaders do not write (streaming).

use super::*;
use crate::shadow::Shadow;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COPIES_IN_PLACE").is_none_or(|v| v != "0"))
}

/// The most bytes copied out of memory shaders do not write.
const MOST: usize = 8 << 20;

/// Since the last frame-rate line: copies at their place, their bytes, those
/// out of a host copy, and texture copies out of one.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What the CPU does at submission for a copy at its place in a list.
pub(super) struct Placed {
    pub(super) dst: usize,
    pub(super) src: usize,
    pub(super) len: usize,
    /// The destination's host copy.
    pub(super) shadow: std::sync::Arc<Shadow>,
    /// Upload memory the list copies from, to be given the source's bytes.
    from: Option<usize>,
}

impl Placed {
    /// Whether flights that write `written` are waited for.
    pub(super) fn waits(&self, written: &[(usize, usize)]) -> Waits {
        let source = touches(written, self.src, self.src + self.len);
        if source && self.from.is_some() {
            return Waits::Yes;
        }
        match source || touches(written, self.dst, self.dst + self.len) {
            true => Waits::ForReaders,
            false => Waits::No,
        }
    }

    /// At submission, in the order of the steps: the list's upload memory
    /// takes the source's bytes and, if `free` (no flight in the air may write
    /// source or destination), title memory at the destination does. Gives
    /// the bytes if it took them.
    pub(super) fn prepare(&self, free: bool) -> Option<Vec<u8>> {
        if !free && self.from.is_none() {
            return None;
        }
        let mut bytes = vec![0u8; self.len];
        // (What is not there reads as zeros, as any copy's source.)
        copy_mapped(bytes.as_mut_ptr(), self.src as *const u8, self.len, false);
        if let Some(to) = self.from {
            // SAFETY: the list's own upload memory of that many bytes.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, self.len) };
        }
        if !free {
            return None;
        }
        copy_mapped(self.dst as *mut u8, bytes.as_ptr(), self.len, true);
        crate::watch::wrote(self.dst, self.len);
        // Title memory that is not all there was left alone.
        let mut there = vec![0u8; self.len];
        (read_into(self.dst as *const u8, &mut there) && there == bytes).then_some(bytes)
    }
}

/// Whether a fill of upload memory that reads what a copy at its place in
/// the same list wrote takes the bytes from that copy's own upload memory
/// (on by default; `VICTORY_FORWARD_PLACED=0`: from title memory when the
/// list is submitted, as before).
///
/// The title copies 32 bytes into its heap and binds them as a constant
/// buffer with the next call, once in each of its big submissions. The copy
/// is done on the card at its place in the list; the fill of the constant
/// buffer read title memory at submission, where the copy's bytes are only
/// if no flight in the air may write source or destination. With the
/// skinning passes' flights over the whole heap there always is one: the
/// fill was a read of title memory flights write, and it could not be done
/// on the card in front of the lists either, since it stands behind the copy
/// whose bytes it reads ([`super::card_steps`] refuses the whole submission
/// for it, "a copy at its place in a list writes what it reads"). So the
/// submitting thread stood until the flights had landed: 0.25 to 0.67
/// submissions a frame, 110 to 125 ms of a 450 ms frame on an RTX 3050
/// (runs F1-line to H2-why).
///
/// What the fill reads is known without title memory: the card's copy puts
/// the bytes of the list's upload memory there ([`Placed::prepare`] gives
/// that memory the source's bytes, in the steps' order), and nothing between
/// the two in the list writes them ([`Forward`]). The fill takes them from
/// that upload memory: the value the console's draw reads behind its copy,
/// whatever is in the air.
pub(super) fn forward() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_FORWARD_PLACED") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FORWARD_PLACED").is_none_or(|v| v != "0"))
}

/// Since the last frame-rate line: fills that took their bytes from a copy
/// at its place in their own list ([`forward`]), and their bytes; then those
/// that took them from one in a list ahead of theirs ([`forward_across`]).
pub(super) static FORWARDED: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// [`forward`] for a fill in another list of the submission than the copy:
/// the title copies 240 bytes into its heap in one list and binds them as a
/// constant buffer in the lists behind it (run J1-forward-ab: what was left
/// refused with the fills of the copy's own list taken care of, "same_list
/// false"). Which list comes behind which is known when the submission is
/// prepared: there the lists' steps are gone through in the order they are
/// done in, and a fill that reads title memory all of which a copy at its
/// place ahead of it wrote, with nothing written there in between, reads
/// that copy's upload memory instead. The copy's list is prepared first and
/// lives as long as the fill's (one flight).
///
/// What an earlier call made of a list is undone first: the lists beside it
/// may be others now (a submission cut in two, [`super::card_steps::cut_for`]).
/// Not where the submission names a list twice: its steps are done twice,
/// and a fill ahead of the list's own copy would read, the first time, upload
/// memory that the copy's step has not filled yet.
pub(super) fn forward_across(runs: &[&HostList]) {
    let mut copies = false;
    for list in runs {
        let mut deferred = list.deferred();
        let deferred = &mut *deferred;
        for (i, src) in deferred.forwarded.drain(..) {
            if let Some(Step::Fill(_, from, _, _)) = deferred.copies.get_mut(i) {
                *from = src;
            }
        }
        copies |= deferred.copies.iter().any(|s| matches!(s, Step::Placed(p) if p.from.is_some()));
    }
    // (Most submissions have no such copy.)
    if !copies || !forward() {
        return;
    }
    let twice = runs.iter().enumerate().any(|(n, a)| runs[..n].iter().any(|b| std::ptr::eq(*a, *b)));
    if twice {
        return;
    }
    let mut known = Forward::default();
    let (mut fills, mut bytes) = (0u64, 0u64);
    for list in runs {
        let mut deferred = list.deferred();
        let deferred = &mut *deferred;
        for (i, step) in deferred.copies.iter_mut().enumerate() {
            match step {
                Step::Placed(p) => match p.from {
                    Some(from) => known.placed(p.dst, p.len, from),
                    None => known.written(p.dst, p.dst + p.len),
                },
                Step::Copy(dst, _, len) => known.written(*dst, *dst + *len),
                Step::GpuWrite(_, at, len) => known.written(*at, *at + *len),
                Step::Run(_) => known.clear(),
                Step::Fill(_, src, len, _) => {
                    if let Some(held) = known.source(*src, *len) {
                        deferred.forwarded.push((i, *src));
                        *src = held;
                        fills += 1;
                        bytes += *len as u64;
                    }
                }
                Step::Refresh(..) | Step::Host(..) | Step::Texture(_) | Step::Plane(..) => {}
            }
        }
    }
    FORWARDED[2].fetch_add(fills, Ordering::Relaxed);
    FORWARDED[3].fetch_add(bytes, Ordering::Relaxed);
}

/// Of one list's recording: the title memory that copies at their place
/// wrote out of the list's upload memory, where nothing recorded behind them
/// has written since. Each: from, to (title addresses), and the host address
/// of the upload memory that holds the bytes of `from` once the list's steps
/// have come to the copy.
#[derive(Default)]
pub(super) struct Forward(Vec<(usize, usize, usize)>);

impl Forward {
    /// A copy at its place writes `len` bytes at `dst` out of upload memory
    /// at `from`.
    pub(super) fn placed(&mut self, dst: usize, len: usize, from: usize) {
        self.written(dst, dst + len);
        if len > 0 {
            self.0.push((dst, dst + len, from));
        }
    }

    /// Something recorded now writes `[from, to)`, or may (a buffer copy, a
    /// shader, a copy at its place out of a host copy): what is known of
    /// those bytes is not any more; the rest of a copy's bytes stay known.
    pub(super) fn written(&mut self, from: usize, to: usize) {
        if from >= to || !self.0.iter().any(|&(a, b, _)| a < to && from < b) {
            return;
        }
        let mut kept = Vec::with_capacity(self.0.len() + 1);
        for &(a, b, at) in &self.0 {
            if b <= from || to <= a {
                kept.push((a, b, at));
                continue;
            }
            if a < from {
                kept.push((a, from, at));
            }
            if to < b {
                kept.push((to, b, at + (to - a)));
            }
        }
        self.0 = kept;
    }

    /// A step that may write title memory anywhere was recorded.
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    /// The host address of upload memory that holds `[src, src + len)` as
    /// the copies at their place leave it, if one of them wrote all of it.
    pub(super) fn source(&self, src: usize, len: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        self.0.iter().find(|&&(a, b, _)| a <= src && src + len <= b).map(|&(a, _, at)| at + (src - a))
    }
}

/// Whether a copy waits for flights before its submission is prepared: not;
/// yes, as it takes a source on the CPU that they may write; or only if
/// another step of the submission reads its destination on the CPU.
pub(super) enum Waits {
    No,
    ForReaders,
    Yes,
}

/// Whether a step of `runs` reads on the CPU what one of their copies at its
/// place, ahead of it, waits for its readers ([`Waits::ForReaders`]) with. (A
/// reader ahead of the copy wants what was there before it, and the steps are
/// done in this order: `VICTORY_PLACED_READERS=0` counts those as well, as
/// before.)
pub(super) fn read_by(runs: &[&HostList], written: &[(usize, usize)]) -> bool {
    static ALL: OnceLock<bool> = OnceLock::new();
    let all = *ALL.get_or_init(|| std::env::var_os("VICTORY_PLACED_READERS").is_some_and(|v| v == "0"));
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let waits = |p: &Placed| matches!(p.waits(written), Waits::ForReaders);
    if all {
        for list in runs {
            let steps = &list.deferred().copies;
            let placed = steps.iter().filter_map(|s| if let Step::Placed(p) = s { Some(p) } else { None });
            let placed: Vec<_> = placed.filter(|p| waits(p)).map(|p| (p.dst, p.dst + p.len)).collect();
            join_ranges(&mut ranges, placed);
        }
    }
    runs.iter().any(|list| {
        list.deferred().copies.iter().any(|step| {
            // What reads, by kind ([`READERS`]).
            let (read, kind) = match step {
                Step::Placed(p) => {
                    let read = p.from.is_some() && touches(&ranges, p.src, p.src + p.len);
                    if !all && waits(p) {
                        join_ranges(&mut ranges, [(p.dst, p.dst + p.len)]);
                    }
                    (read, 0)
                }
                _ if ranges.is_empty() => (false, 0),
                &Step::Copy(_, src, len) => (touches(&ranges, src, src + len), 1),
                &Step::Fill(_, src, len, _) => (touches(&ranges, src, src + len), 2),
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    (touches(&ranges, at, at + len), 3)
                }
                Step::Host(_, (from, to)) => (touches(&ranges, *from, *to), 4),
                &Step::Plane((at, len), _) => (touches(&ranges, at, at.saturating_add(len)), 4),
                _ => (false, 0),
            };
            #[cfg(feature = "diagnostics")]
            if read {
                READERS[kind].fetch_add(1, Ordering::Relaxed);
            }
            let _ = kind;
            read
        })
    })
}

/// Diagnostics: the steps found reading what a copy at its place writes
/// ([`read_by`]) since the last frame line: another such copy, a buffer copy,
/// a fill, a texture, a step of ours.
#[cfg(feature = "diagnostics")]
pub(super) static READERS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Everything recorded so far is done, and seen, before what follows.
///
/// # Safety
/// An open list.
unsafe fn wait_for_all(host: &Host, list: &ID3D12GraphicsCommandList) {
    static ENHANCED: OnceLock<bool> = OnceLock::new();
    let enhanced = *ENHANCED.get_or_init(|| {
        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        // SAFETY: a feature structure of its size.
        let known = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut o).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        };
        known.is_ok() && o.EnhancedBarriersSupported.as_bool()
    });
    // SAFETY: the caller's.
    unsafe {
        if enhanced && let Ok(list) = list.cast::<ID3D12GraphicsCommandList7>() {
            let all = [D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            }];
            list.Barrier(&[D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 {
                    pGlobalBarriers: all.as_ptr(),
                },
            }]);
            return;
        }
        let alias = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    pResourceAfter: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        list.ResourceBarrier(&[alias, uav]);
    }
}

/// The host copy of `[src, src + len)` if shaders write it: what it holds at
/// a place in a list is not what title memory holds at submission.
fn shaders_own(src: usize, len: usize) -> Option<std::sync::Arc<Shadow>> {
    crate::shadow::peek(src as u64, len as u64).filter(|s| s.written() && !s.in_place())
}

impl HostList {
    /// Copies `len` bytes of title memory at `src` to `dst`, at this place of
    /// the list (see the file). `false` if it is to be done at submission.
    pub(crate) fn place_copy(&self, dst: usize, src: usize, len: usize) -> bool {
        if !on() {
            return false;
        }
        let Some(host) = host() else {
            return false;
        };
        let Some(to) = crate::shadow::peek(dst as u64, len as u64).filter(|s| !s.in_place()) else {
            return false;
        };
        let own = shaders_own(src, len);
        let scratch = match &own {
            Some(_) => None,
            None if len <= MOST => match self.scratch_at(len as u64) {
                Some(scratch) => Some(scratch),
                None => return false,
            },
            None => return false,
        };
        let at = to.offset(dst as u64);
        // What the title's CPU wrote around and under it so far goes first.
        to.refresh(self, dst as u64, len as u64);
        // SAFETY (both): an open list; live buffers (the list holds the
        // copies and its scratch memory), ranges inside them.
        unsafe { wait_for_all(host, &self.list) };
        match (&own, &scratch) {
            (Some(from), _) => {
                from.refresh(self, src as u64, len as u64);
                let offset = from.offset(src as u64);
                if from.buffer.as_raw() == to.buffer.as_raw() {
                    let Some(between) = self.between(host, len as u64) else {
                        return false;
                    };
                    unsafe {
                        self.list.CopyBufferRegion(&between, 0, &from.buffer, offset, len as u64);
                        self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                        wait_for_all(host, &self.list);
                        self.list.CopyBufferRegion(&to.buffer, at, &between, 0, len as u64);
                    }
                } else {
                    unsafe { self.list.CopyBufferRegion(&to.buffer, at, &from.buffer, offset, len as u64) };
                }
                STATS[2].fetch_add(1, Ordering::Relaxed);
            }
            (None, Some((from, offset, _))) => unsafe {
                self.list.CopyBufferRegion(&to.buffer, at, from, *offset, len as u64);
            },
            (None, None) => return false,
        }
        unsafe { wait_for_all(host, &self.list) };
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(len as u64, Ordering::Relaxed);
        to.gpu_writes(self, dst as u64, len as u64);
        let from = scratch.map(|s| s.2 as usize);
        let mut deferred = self.deferred();
        deferred.copies.push(Step::Placed(Placed { dst, src, len, shadow: to, from }));
        deferred.title_written();
        // What a fill behind it reads of these bytes ([`forward`]): out of
        // upload memory the CPU has them; out of a host copy only the card.
        match from {
            Some(from) => deferred.forward.placed(dst, len, from),
            None => deferred.forward.written(dst, dst + len),
        }
        drop(deferred);
        self.changed_something();
        true
    }

    /// For a copy of `[src, src + len)` into a texture: a buffer (readable by
    /// copies) that holds what shaders wrote there, at this place of the list.
    /// `None` where shaders do not write it.
    pub(crate) fn place_source(&self, src: usize, len: usize) -> Option<ID3D12Resource> {
        if !on() {
            return None;
        }
        let host = host()?;
        let from = shaders_own(src, len)?;
        let between = self.between(host, len as u64)?;
        from.refresh(self, src as u64, len as u64);
        STATS[3].fetch_add(1, Ordering::Relaxed);
        // SAFETY: an open list; live buffers, ranges inside them.
        unsafe {
            wait_for_all(host, &self.list);
            self.list.CopyBufferRegion(&between, 0, &from.buffer, from.offset(src as u64), len as u64);
            self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            wait_for_all(host, &self.list);
        }
        Some(between)
    }

    /// A buffer on the card for this recording alone.
    fn between(&self, host: &Host, len: u64) -> Option<ID3D12Resource> {
        let buffer = host.uav_buffer(len.next_multiple_of(1 << 16))?;
        name(&buffer, || "bytes between copies".into());
        self.keep(&buffer);
        Some(buffer)
    }
}

#[cfg(test)]
mod tests {
    /// What a copy at its place wrote out of upload memory is known until
    /// something recorded behind it writes there, byte for byte: a read
    /// wholly inside what is known takes the upload memory, any other does
    /// not.
    #[test]
    fn what_a_copy_at_its_place_wrote_is_known_until_something_writes_there() {
        let mut f = super::Forward::default();
        assert_eq!(f.source(0x1000, 32), None);
        f.placed(0x1000, 32, 0x9000);
        assert_eq!(f.source(0x1000, 32), Some(0x9000));
        assert_eq!(f.source(0x1008, 16), Some(0x9008), "a part of it");
        assert_eq!(f.source(0x1000, 0), None, "nothing is read");
        assert_eq!(f.source(0x0ff8, 16), None, "bytes ahead of the copy's are title memory's");
        assert_eq!(f.source(0x1010, 32), None, "bytes behind the copy's too");
        // Writes beside it change nothing; one inside leaves what lies around it.
        f.written(0x0f00, 0x1000);
        f.written(0x1020, 0x2000);
        f.written(0x1008, 0x1008);
        assert_eq!(f.source(0x1000, 32), Some(0x9000));
        f.written(0x1008, 0x1010);
        assert_eq!(f.source(0x1000, 32), None);
        assert_eq!(f.source(0x1000, 8), Some(0x9000));
        assert_eq!(f.source(0x1010, 16), Some(0x9010));
        assert_eq!(f.source(0x1008, 8), None);
        // A later copy over a part of it is what stands there.
        f.placed(0x1004, 16, 0x7000);
        assert_eq!(f.source(0x1004, 16), Some(0x7000));
        assert_eq!(f.source(0x1000, 4), Some(0x9000));
        assert_eq!(f.source(0x1014, 12), Some(0x9014));
        assert_eq!(f.source(0x1000, 8), None, "bytes of two copies");
        // A write over all of them, and a step that may write anywhere.
        f.written(0, usize::MAX);
        assert_eq!(f.source(0x1004, 16), None);
        f.placed(0x1000, 32, 0x9000);
        f.clear();
        assert_eq!(f.source(0x1000, 32), None);
    }

    /// The title's pattern (runs F1-line to H2-why): a copy of 32 bytes into
    /// its heap, done at its place in the list, and with the next call a
    /// constant buffer of those bytes. With a flight in the air that may
    /// write the destination, the fill is not a read of title memory that
    /// waits for the flight (it was: `blocked_by` said so, and the steps on
    /// the card were refused for it), and it takes the bytes the card's copy
    /// puts there although title memory is left to the landing. A fill beside
    /// the copy's bytes, and one behind a shader's write of them, read title
    /// memory as before.
    #[test]
    fn a_fill_behind_a_copy_at_its_place_takes_the_copys_bytes() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(host) = super::host() else {
            return;
        };
        if !super::on() {
            return;
        }
        const LEN: usize = 1 << 16;
        const D: usize = 0x4000;
        // SAFETY (all blocks): memory of the test's own, never freed; the
        // lists' upload memory of the sizes asked for.
        let (title, source) = unsafe {
            let title = VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) as usize;
            let source = VirtualAlloc(std::ptr::null(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as usize;
            assert!(title != 0 && source != 0);
            std::ptr::write_bytes((title + D) as *mut u8, 0x11, 64);
            std::ptr::write_bytes(source as *mut u8, 0xa5, 32);
            (title, source)
        };
        crate::shadow::register(0x70_1ace, title as u64, LEN as u64);
        let shadow = crate::shadow::find(title as u64, 64).expect("a host copy");
        // A fill of `len` bytes of title memory at `at`: its upload memory,
        // and where its bytes come from.
        let fill = |list: &super::HostList, at: usize, len: usize| {
            let (_, to) = list.scratch(len as u64).unwrap();
            list.defer_fill(to, (title + at) as *const u8, len);
            let steps = list.deferred();
            let Some(&super::Step::Fill(dst, src, n, _)) = steps.copies.last() else {
                panic!("a fill was recorded");
            };
            assert_eq!((dst, n), (to as usize, len));
            (to as usize, src)
        };
        // The upload memory the list's copy at its place copies from.
        let held = |list: &super::HostList| {
            let steps = list.deferred();
            let from = steps.copies.iter().find_map(|s| if let super::Step::Placed(p) = s { p.from } else { None });
            from.expect("the copy is out of the list's upload memory")
        };
        // A flight in the air may write the destination.
        let air = [(title + D, title + D + 32)];
        let list = host.new_list().unwrap();
        assert!(list.place_copy(title + D, source, 32), "done at its place");
        let (whole, whole_src) = fill(&list, D, 32);
        let (_, part_src) = fill(&list, D + 8, 16);
        assert_eq!(whole_src, held(&list), "the copy's upload memory, not title memory");
        assert_eq!(part_src, held(&list) + 8);
        assert_eq!(super::blocked_by(&air, &[&list], false), None, "nothing of the list waits for the flight");
        // What the submission does for the two steps, in their order.
        {
            let steps = list.deferred();
            let placed = steps.copies.iter().find_map(|s| if let super::Step::Placed(p) = s { Some(p) } else { None }).unwrap();
            assert!(matches!(placed.waits(&air), super::Waits::ForReaders));
            assert!(placed.prepare(false).is_none(), "title memory is the landing's");
        }
        super::copy_mapped(whole as *mut u8, whole_src as *const u8, 32, false);
        let read = |at: usize, len: usize| unsafe { std::slice::from_raw_parts(at as *const u8, len) };
        assert_eq!(read(whole, 32), &[0xa5; 32], "the bytes the card's copy puts there");
        assert_eq!(read(title + D, 32), &[0x11; 32], "title memory under the flight's writes is left alone");
        // A fill that reads more than the copy wrote reads title memory, and
        // waits for the flight, as before.
        let (_, beside_src) = fill(&list, D + 16, 32);
        assert_eq!(beside_src, title + D + 16);
        assert_eq!(super::blocked_by(&air, &[&list], false), Some(super::WHY_READ));
        // Behind a shader's write of the bytes they are the shader's.
        let other = host.new_list().unwrap();
        assert!(other.place_copy(title + D, source, 32));
        shadow.gpu_writes(&other, (title + D + 4) as u64, 8);
        assert_eq!(fill(&other, D, 32).1, title + D);
        assert_eq!(fill(&other, D, 4).1, held(&other), "what lies ahead of the shader's bytes is still the copy's");
        assert_eq!(super::blocked_by(&air, &[&other], false), Some(super::WHY_READ));
    }

    /// The copy in one list of a submission, the constant buffer of its bytes
    /// in the lists behind it (run J1-forward-ab): the fill takes the copy's
    /// upload memory once the submission's order is known, and reads title
    /// memory again when its list is submitted without the copy's, or behind
    /// a list whose shaders write the bytes. A list named twice is left alone.
    #[test]
    fn a_fill_takes_the_bytes_of_a_copy_at_its_place_in_a_list_ahead() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(host) = super::host() else {
            return;
        };
        if !super::on() {
            return;
        }
        const LEN: usize = 1 << 16;
        const D: usize = 0x8000;
        // SAFETY (all blocks): memory of the test's own, never freed; the
        // lists' upload memory of the sizes asked for.
        let (title, source) = unsafe {
            let title = VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) as usize;
            let source = VirtualAlloc(std::ptr::null(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as usize;
            assert!(title != 0 && source != 0);
            std::ptr::write_bytes((title + D) as *mut u8, 0x22, 240);
            std::ptr::write_bytes(source as *mut u8, 0x5a, 240);
            (title, source)
        };
        crate::shadow::register(0x70_1acf, title as u64, LEN as u64);
        let shadow = crate::shadow::find(title as u64, 64).expect("a host copy");
        let fill_src = |list: &super::HostList| {
            let steps = list.deferred();
            steps.copies.iter().rev().find_map(|s| if let &super::Step::Fill(_, src, ..) = s { Some(src) } else { None }).unwrap()
        };
        let air = [(title + D, title + D + 240)];
        let copies = host.new_list().unwrap();
        assert!(copies.place_copy(title + D, source, 240), "done at its place");
        let held = {
            let steps = copies.deferred();
            steps.copies.iter().find_map(|s| if let super::Step::Placed(p) = s { p.from } else { None }).unwrap()
        };
        let draws = host.new_list().unwrap();
        let (_, to) = draws.scratch(240).unwrap();
        draws.defer_fill(to, (title + D) as *const u8, 240);
        assert_eq!(fill_src(&draws), title + D, "which list is ahead is not known while it is recorded");
        assert_eq!(super::blocked_by(&air, &[&copies, &draws], false), Some(super::WHY_READ), "as it was: it waits for the flight");
        // The submission: the copy's list, then the fill's.
        super::forward_across(&[&copies, &draws]);
        assert_eq!(fill_src(&draws), held, "the copy's upload memory");
        assert_eq!(super::blocked_by(&air, &[&copies, &draws], false), None, "nothing waits for the flight");
        {
            let steps = copies.deferred();
            let placed = steps.copies.iter().find_map(|s| if let super::Step::Placed(p) = s { Some(p) } else { None }).unwrap();
            assert!(placed.prepare(false).is_none(), "title memory is the landing's");
        }
        super::copy_mapped(to, fill_src(&draws) as *const u8, 240, false);
        let read = |at: usize, len: usize| unsafe { std::slice::from_raw_parts(at as *const u8, len) };
        assert_eq!(read(to as usize, 240), &[0x5a; 240], "the bytes the card's copy puts there");
        assert_eq!(read(title + D, 240), &[0x22; 240]);
        // Again, and the other way round, and alone: as the order says.
        super::forward_across(&[&copies, &draws]);
        assert_eq!(fill_src(&draws), held);
        super::forward_across(&[&draws, &copies]);
        assert_eq!(fill_src(&draws), title + D, "the fill is ahead of the copy");
        super::forward_across(&[&copies, &draws]);
        super::forward_across(&[&draws]);
        assert_eq!(fill_src(&draws), title + D, "without the copy's list");
        // A list named twice; and a list between them whose shaders write the bytes.
        super::forward_across(&[&copies, &draws, &copies]);
        assert_eq!(fill_src(&draws), title + D);
        let writes = host.new_list().unwrap();
        shadow.gpu_writes(&writes, (title + D + 100) as u64, 4);
        super::forward_across(&[&copies, &writes, &draws]);
        assert_eq!(fill_src(&draws), title + D, "a shader of a list between them writes some of it");
        super::forward_across(&[&writes, &copies, &draws]);
        assert_eq!(fill_src(&draws), held, "that list is ahead of the copy");
    }

    /// What copies with two sides cost to make (ignored: a measurement for
    /// `VICTORY_CARD_ALL`): buffers of 64 KiB on the card and in the PC's
    /// memory.
    #[test]
    #[ignore]
    fn small_buffers_cost() {
        let Some(host) = super::host() else {
            return;
        };
        const N: usize = 1000;
        let used = || host.video_memory().map_or(0, |m| m[1] >> 20);
        let before = used();
        let t = std::time::Instant::now();
        let card: Vec<_> = (0..N).map(|_| host.uav_buffer(1 << 16)).collect();
        let card_us = t.elapsed().as_micros() as f64 / N as f64;
        let after = used();
        let t = std::time::Instant::now();
        let pc: Vec<_> = (0..N).map(|_| host.shared_buffer(1 << 16)).collect();
        let pc_us = t.elapsed().as_micros() as f64 / N as f64;
        println!(
            "{N} buffers of 64 KiB: on the card {card_us:.0} us each, {} MB of its memory; in the PC's memory {pc_us:.0} us each",
            after.saturating_sub(before)
        );
        drop((card, pc));
    }
}
