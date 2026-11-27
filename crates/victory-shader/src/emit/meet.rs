//! Meetings of a console wave's two host waves, each other alone ([`super::with_pair_meetings`]).
//!
//! A console wave64 program on a host of 32-lane waves runs each console wave as two host
//! waves, which exchange what one needs of the other (a lane's value, a mask's other half, the
//! wave's decision of a branch) through dwords of shared memory, and must both be at the
//! exchange: they meet. In a thread group of one console wave a group barrier is that
//! meeting. In a group of several, a console wave may be in a branch the others do not take,
//! where a group barrier would wait for threads that never come: there each console wave has a
//! counter of its own in shared memory, each host wave's first lane adds 1 to it on arriving
//! and both wait until it says both came.
//!
//! A wait is a loop, so a meeting ends the block it is in ([`Lower::meet_halves`] gives the
//! block to go on in): it can only be put in the block being made. What needs a meeting must
//! therefore be made where its block is the one being made; lane masks read as numbers (the
//! two halves' ballots) are exchanged where they are made ([`Lower::masks_made`]).

use super::{Attr, Bin, Fields, Inst, Lower, NULL, Operand, Reg, Rmw, Term, V, Value, flags, pred};

impl Lower<'_> {
    /// The two host waves of this thread's console wave meet in `block`: with pair meetings
    /// ([`with_pair_meetings`]) at a counter of their own ([`Self::pair_meet`]), else at a group
    /// barrier with a shared-memory fence. Returns the block to go on in (`self.cur` when that
    /// was `block`).
    pub(super) fn meet_halves(&mut self, block: usize) -> usize {
        if self.meet_pairs.is_none() {
            self.group_sync(block);
            return block;
        }
        if block != self.cur {
            // (a wait cannot be put in a block made before)
            self.meet_refused = true;
            return block;
        }
        let after = self.pair_meet(block);
        self.cur = after;
        after
    }

    /// The console waves' meeting counters at zero before any meets: every thread of the group
    /// zeroes one in the entry block, which every thread runs, and the group meets there.
    /// Returns the LDS index of this thread's console wave's counter and of its second pair of
    /// exchange dwords (made there too, once).
    pub(super) fn pair_zeroed(&mut self) -> (V, V) {
        let (slot, waves) = self.meet_pairs.expect("pair meetings");
        if let Some(made) = self.meet_ready {
            return made;
        }
        let (e, i32t) = (self.s.entry, self.s.t.i32);
        let thread = self.console_thread();
        let six = self.s.m.i32(6);
        let wave = self.s.m.bin(e, Bin::LShr, thread, six);
        let base = self.s.m.i32(slot);
        let counter = self.s.m.bin(e, Bin::Add, base, wave);
        let one = self.s.m.i32(1);
        let twice = self.s.m.bin(e, Bin::Shl, wave, one);
        let base = self.s.m.i32(slot + waves);
        let second = self.s.m.bin(e, Bin::Add, base, twice);
        self.meet_ready = Some((counter, second));
        let flat = self.s.op(
            e,
            "flattenedThreadIdInGroup.i32",
            Attr::ReadNone,
            i32t,
            96,
            &[],
        );
        let last = self.s.m.i32(waves - 1);
        let inside = self.s.m.cmp(e, pred::IULT, flat, last);
        let which = self.s.m.select(e, inside, flat, last);
        let base = self.s.m.i32(slot);
        let k = self.s.m.bin(e, Bin::Add, base, which);
        let lds = self.s.lds();
        let ptr = self.s.m.element(e, lds, k);
        let zero = self.s.m.i32(0);
        self.s.m.store(e, ptr, zero);
        self.group_sync(e);
        (counter, second)
    }

    /// The two host waves of this thread's console wave meet each other alone: each one's first
    /// lane adds 1 to the console wave's counter, and both wait until it reaches the end of
    /// this meeting (two arrivals a meeting, so the even number above what one found), with a
    /// shared-memory fence before and after. A meeting takes some 0.12 microseconds where one
    /// group runs (an RTX 3050). Both host waves of a console wave come to every
    /// meeting (branches are taken wave-wide); the other console waves need not. A host wave
    /// that waits does not hold the other up: their threads go on side by side (on the GPUs
    /// of the last years, NVIDIA's since Volta). Returns the block after the wait.
    pub(super) fn pair_meet(&mut self, block: usize) -> usize {
        if self.meet_pairs.is_none() {
            return block;
        }
        let (k, _) = self.pair_zeroed();
        let (i32t, i1t, void) = (self.s.t.i32, self.s.t.i1, self.s.t.void);
        let fence = self.s.m.i32(8);
        self.s
            .op(block, "barrier", Attr::NoDuplicate, void, 80, &[fence]);
        let lds = self.s.lds();
        let ptr = self.s.m.element(block, lds, k);
        let first = self
            .s
            .op(block, "waveIsFirstLane", Attr::NoUnwind, i1t, 110, &[]);
        let (one, zero) = (self.s.m.i32(1), self.s.m.i32(0));
        self.s.flags |= flags::WAVE_OPS;
        let (even, two) = (self.s.m.i32(!1), self.s.m.i32(2));
        // The first lane alone adds, and alone reads the counter in the wait; the other lanes
        // take its answers. (With every lane at the counter, an add of 0 by the others and an
        // atomic read each in the wait, 1,024 groups of 8,000 meetings took 113 ms on an RTX
        // 3050; so, 24: `what_a_pair_meeting_costs`.)
        let (arrive, arrived) = (self.s.m.new_block(), self.s.m.new_block());
        self.s
            .m
            .terminate(block, Term::CondBr(first, arrive, arrived));
        let found = self.s.m.atomic(arrive, Rmw::Add, ptr, one);
        self.s.m.terminate(arrive, Term::Br(arrived));
        let joined = self.s.m.phi(arrived, i32t);
        self.s
            .m
            .set_phi(joined, vec![(zero, block), (found, arrive)]);
        let found = self.s.op(
            arrived,
            "waveReadLaneFirst.i32",
            Attr::NoUnwind,
            i32t,
            118,
            &[joined],
        );
        let round = self.s.m.bin(arrived, Bin::And, found, even);
        let end = self.s.m.bin(arrived, Bin::Add, round, two);
        let (wait, poll, polled, after) = (
            self.s.m.new_block(),
            self.s.m.new_block(),
            self.s.m.new_block(),
            self.s.m.new_block(),
        );
        self.s.m.terminate(arrived, Term::Br(wait));
        self.s.m.terminate(wait, Term::CondBr(first, poll, polled));
        let ptr = self.s.m.element(poll, lds, k);
        let now = self.s.m.atomic(poll, Rmw::Or, ptr, zero);
        self.s.m.terminate(poll, Term::Br(polled));
        let joined = self.s.m.phi(polled, i32t);
        self.s.m.set_phi(joined, vec![(zero, wait), (now, poll)]);
        let now = self.s.op(
            polled,
            "waveReadLaneFirst.i32",
            Attr::NoUnwind,
            i32t,
            118,
            &[joined],
        );
        let met = self.s.m.cmp(polled, pred::IUGE, now, end);
        self.s.m.terminate(polled, Term::CondBr(met, after, wait));
        self.s
            .op(after, "barrier", Attr::NoDuplicate, void, 80, &[fence]);
        after
    }

    /// [`Self::exchange_halves`] with pair meetings: at one meeting, not two. The console wave
    /// has two pairs of exchange dwords (`pair`, and a second one) and takes them in turn by
    /// the number of the meeting, which its counter tells before either half arrives (2 m, or
    /// 2 m + 1 once the other has). A host wave writes a pair again two meetings later at the
    /// soonest, so after the meeting in between; the other half came to that one after it had
    /// read the pair. (With one pair a second meeting had to keep the slots: half of a
    /// program's meetings.)
    pub(super) fn exchange_at_one_meeting(&mut self, at: usize, pair: V, mine: V) -> (V, V) {
        if at != self.cur {
            // (a wait cannot be put in a block made before)
            self.meet_refused = true;
            let z = self.s.m.i32(0);
            return (mine, z);
        }
        let (counter, second) = self.pair_zeroed();
        let lds = self.s.lds();
        let (zero, one, two) = (self.s.m.i32(0), self.s.m.i32(1), self.s.m.i32(2));
        let ptr = self.s.m.element(at, lds, counter);
        let seen = self.s.m.atomic(at, Rmw::Or, ptr, zero);
        let turn = self.s.m.bin(at, Bin::And, seen, two);
        let odd = self.s.m.cmp(at, pred::NE, turn, zero);
        let base = self.s.m.select(at, odd, second, pair);
        let cl = self.console_lane();
        let five = self.s.m.i32(5);
        let half = self.s.m.bin(at, Bin::LShr, cl, five);
        let index = self.s.m.bin(at, Bin::Add, base, half);
        let ptr = self.s.m.element(at, lds, index);
        self.s.m.store(at, ptr, mine);
        let at = self.meet_halves(at);
        let k1 = self.s.m.bin(at, Bin::Add, base, one);
        let p0 = self.s.m.element(at, lds, base);
        let p1 = self.s.m.element(at, lds, k1);
        let lo = self.s.m.load(at, p0);
        let hi = self.s.m.load(at, p1);
        (lo, hi)
    }

    /// With pair meetings: the lane masks an instruction names as operands, as numbers, made
    /// before the instruction is. Their halves' exchange is a meeting, which goes on in a block
    /// after it ([`Self::meet_halves`]), and an instruction's lowering takes the block it makes
    /// the instruction in first (`sop`'s `c`); made here, the lowering finds them made
    /// (`ballots`) and takes the block after the meetings. (Mostly they were exchanged where
    /// they were made, [`Self::masks_made`]: this is for the ones that could not be there.)
    pub(super) fn masks_first(&mut self, inst: &Inst) {
        let st = self.x.st;
        let ops: &[Operand] = match &inst.fields {
            Fields::Sop { src, .. } => src,
            Fields::Valu(v) => &v.src,
            _ => return,
        };
        let mut seen: Vec<Value> = Vec::new();
        for op in ops {
            let &Operand::Scalar { code, dwords } = op else {
                continue;
            };
            if code == NULL {
                continue;
            }
            for h in 0..dwords.max(1) {
                let Some(v) = code.checked_add(h).and_then(|r| inst.read(Reg::S(r))) else {
                    continue;
                };
                if !seen.contains(&v) && (st.masks.contains_key(&v) || st.highs.contains_key(&v)) {
                    seen.push(v);
                    // (not every instruction reads its mask operands as numbers: these are
                    // not noted as asked for, and with the set of an earlier lowering only
                    // those in it are made)
                    let lo = st.highs.get(&v).copied().unwrap_or(v);
                    if self
                        .meet_only
                        .as_ref()
                        .is_none_or(|only| only.contains(&lo))
                    {
                        self.meet_making = true;
                        let _ = self.i32_of(v);
                        self.meet_making = false;
                    }
                }
            }
        }
    }

    /// With pair meetings: the lane masks an instruction made, exchanged at once: a mask's
    /// ballot is made in the block where the mask was made ([`Self::i32_of`]), and once that
    /// block is left a wait cannot be put in it (a mask's lanes are the same then and later).
    pub(super) fn masks_made(&mut self, inst: &Inst) {
        let made: Vec<Value> = inst.writes.iter().map(|&(_, v)| v).collect();
        for v in made {
            self.mask_made(v);
        }
    }

    /// [`Self::masks_made`] of one value: its ballot, if it is a lane mask read as a number
    /// somewhere (the structure's active masks) and has none yet.
    pub(super) fn mask_made(&mut self, v: Value) {
        let st = self.x.st;
        if st.masks.contains_key(&v)
            && !self.ballots.contains_key(&v)
            && self.meet_only.as_ref().is_none_or(|only| only.contains(&v))
        {
            // (one that cannot be made here is asked for again where it is read)
            self.meet_making = true;
            let _ = self.i32_of(v);
            self.meet_making = false;
        }
    }
}
