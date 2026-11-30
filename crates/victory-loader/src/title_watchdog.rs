//! The title's own watchdog does not end the run.
//!
//! The title keeps a thread that looks once a second whether its main loop
//! has come round. After 30 such seconds without (on the console: the GPU
//! hangs) it calls what the waiting code has registered, then ends the
//! process on purpose: a store of zero to address 0 and a breakpoint
//! (`game_scarlett_master.exe` 1.0.2.1: 0x142215C27 and 0x142215D9B, the two
//! ends of that thread's loop). What it calls while the title waits for the
//! card ends it the same way, with a code of its own (0x1423CF683: a store
//! of 0x4D8BD421, after it has spelt "GPU Loc Sig").
//!
//! Under this layer the main loop stands still for longer than that with
//! nothing wrong, on a PC far below what the title asks for: its first world
//! frame took 30 s while host pipelines were made beside it (run R4-cmpfix,
//! 13.7 s of it one step of ours), and the frame recorder holds the title
//! for as long as it takes to copy the card's memory out (it never finished a
//! capture of the world on that PC). Each time the run ended at
//! `+0x23cf683 (write 0x0)`.
//!
//! So those instructions are stepped over, where the fault is exactly one of
//! them: the thread goes round again, and the title waits on. A title that
//! really hangs then stays up until it is stopped, instead of ending itself.
//! `VICTORY_TITLE_WATCHDOG=1`: it ends the run, as on the console.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_BREAKPOINT};
use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, ReadProcessMemory};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `mov dword ptr [0], imm32`, without the immediate.
const STORE_TO_ZERO: [u8; 7] = [0xc7, 0x04, 0x25, 0, 0, 0, 0];
/// `test rax, rax; je +2; call rax`: the call of what was registered, if
/// anything, right before the watchdog thread's own end.
const CALL_IF_ANY: [u8; 7] = [0x48, 0x85, 0xc0, 0x74, 0x02, 0xff, 0xd0];
/// What the title stores at address 0 when the card took too long.
const CARD_TOOK_TOO_LONG: u32 = 0x4d8b_d421;
/// Bytes read before the instruction: the longest form's.
const BEFORE: usize = 20;

/// What kind of fault it is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Fault {
    /// A store to address 0.
    StoreToZero,
    Breakpoint,
}

/// How many bytes to step over, if the fault is one of the watchdog's ends:
/// `at` holds the bytes of the faulting instruction, `before` those right
/// before it.
pub(crate) fn step_over(fault: Fault, before: &[u8], at: &[u8]) -> Option<usize> {
    let ends_with = |bytes: &[u8], tail: &[u8]| bytes.len() >= tail.len() && bytes[bytes.len() - tail.len()..] == *tail;
    match fault {
        Fault::StoreToZero => {
            let (store, value) = (at.get(..7)?, at.get(7..11)?);
            if store != STORE_TO_ZERO {
                return None;
            }
            let value = u32::from_le_bytes([value[0], value[1], value[2], value[3]]);
            let its_own_end = value == 0 && ends_with(before, &CALL_IF_ANY);
            (value == CARD_TOOK_TOO_LONG || its_own_end).then_some(11)
        }
        Fault::Breakpoint => {
            if at.first() != Some(&0xcc) {
                return None;
            }
            // The breakpoint follows the store of zero, at one of the two
            // ends after `xor eax, eax` (in either of its two encodings).
            let before = before
                .strip_suffix(&[0x31, 0xc0])
                .or_else(|| before.strip_suffix(&[0x33, 0xc0]))
                .unwrap_or(before);
            let rest = before.strip_suffix(&[0, 0, 0, 0])?.strip_suffix(&STORE_TO_ZERO)?;
            ends_with(rest, &CALL_IF_ANY).then_some(1)
        }
    }
}

/// Whether the watchdog is left to end the run (`VICTORY_TITLE_WATCHDOG=1`).
fn left_alone() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TITLE_WATCHDOG").is_some_and(|v| v == "1"))
}

/// Times the watchdog was stepped over, for the run's lines.
static STEPPED: AtomicU32 = AtomicU32::new(0);

/// How often the title's watchdog would have ended the run.
pub fn stepped_over() -> u32 {
    STEPPED.load(Ordering::Relaxed)
}

/// In the vectored handler: steps over the faulting instruction if it is one
/// of the watchdog's ends; whether it did.
///
/// # Safety
/// `info` comes from the system, for an exception being dispatched.
pub(crate) unsafe fn passed(info: *mut EXCEPTION_POINTERS) -> bool {
    // SAFETY: the system passes valid exception pointers.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    let fault = match record.ExceptionCode {
        // A write (1) to address 0.
        EXCEPTION_ACCESS_VIOLATION
            if record.NumberParameters >= 2
                && record.ExceptionInformation[0] == 1
                && record.ExceptionInformation[1] == 0 =>
        {
            Fault::StoreToZero
        }
        EXCEPTION_BREAKPOINT => Fault::Breakpoint,
        _ => return false,
    };
    if left_alone() {
        return false;
    }
    // The system reports a breakpoint at the breakpoint's own address.
    let at = match fault {
        Fault::Breakpoint => record.ExceptionAddress as usize,
        Fault::StoreToZero => context.Rip as usize,
    };
    let Some(from) = at.checked_sub(BEFORE) else { return false };
    let mut bytes = [0u8; BEFORE + 11];
    let mut read = 0;
    // SAFETY: reads this process's own memory into a buffer of that length;
    // fails, instead of faulting, where the bytes are not readable.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), from as *const _, bytes.as_mut_ptr().cast(), bytes.len(), &mut read) };
    if ok == 0 || read != bytes.len() {
        return false;
    }
    let Some(len) = step_over(fault, &bytes[..BEFORE], &bytes[BEFORE..]) else {
        return false;
    };
    context.Rip = (at + len) as u64;
    if fault == Fault::StoreToZero {
        let times = STEPPED.fetch_add(1, Ordering::Relaxed) + 1;
        // Each end is a store and, for the thread's own, a breakpoint; a
        // long wait brings one every second.
        if times <= 2 || times.is_multiple_of(30) {
            eprintln!(
                "VIctory: the title's watchdog would end the run here (its main loop has not come round for 30 s; {at:#x}): stepped over, the title waits on ({times} so far; VICTORY_TITLE_WATCHDOG=1 lets it end the run)"
            );
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The end of the watchdog thread's loop, as the title has it twice
    /// (0x142215C27 and, with `xor eax, eax` before the breakpoint,
    /// 0x142215D9B).
    fn loop_end(with_xor: bool) -> (Vec<u8>, usize, usize) {
        let mut code = vec![
            0x48, 0x8b, 0x05, 0x1a, 0x07, 0xfa, 0x04, // mov rax, [registered]
            0x48, 0x85, 0xc0, // test rax, rax
            0x74, 0x02, // je +2
            0xff, 0xd0, // call rax
        ];
        let store = code.len();
        code.extend([0xc7, 0x04, 0x25, 0, 0, 0, 0, 0, 0, 0, 0]); // mov dword ptr [0], 0
        if with_xor {
            code.extend([0x31, 0xc0]); // xor eax, eax
        }
        let breakpoint = code.len();
        code.extend([0xcc, 0x4c, 0x89, 0xf8, 0x8a, 0x0d, 0, 0, 0, 0, 0]); // int 3; what follows
        (code, store, breakpoint)
    }

    #[test]
    fn the_watchdog_threads_own_end_is_stepped_over() {
        for with_xor in [false, true] {
            let (code, store, breakpoint) = loop_end(with_xor);
            assert_eq!(step_over(Fault::StoreToZero, &code[..store], &code[store..]), Some(11));
            assert_eq!(step_over(Fault::Breakpoint, &code[..breakpoint], &code[breakpoint..]), Some(1));
            // Not the other way round, and not a breakpoint elsewhere.
            assert_eq!(step_over(Fault::Breakpoint, &code[..store], &code[store..]), None);
            assert_eq!(step_over(Fault::StoreToZero, &code[..breakpoint], &code[breakpoint..]), None);
            assert_eq!(step_over(Fault::Breakpoint, &code[..breakpoint + 1], &code[breakpoint + 1..]), None);
        }
    }

    #[test]
    fn the_end_of_a_wait_for_the_card_is_stepped_over() {
        // 0x1423CF683: mov dword ptr [0], 4D8BD421h; add rsp, 48h; ret
        let code = [0xc7, 0x04, 0x25, 0, 0, 0, 0, 0x21, 0xd4, 0x8b, 0x4d, 0x48, 0x83, 0xc4, 0x48, 0xc3];
        assert_eq!(step_over(Fault::StoreToZero, &[0x75, 0x11, 0x48, 0xff, 0xc0, 0x75, 0xf6], &code), Some(11));
    }

    #[test]
    fn other_deliberate_ends_are_left_alone() {
        let before = [0x48, 0x83, 0xec, 0x28, 0x90, 0x90, 0x90];
        // Another code, and a store of zero that no call of a registered
        // function comes before: the title's own fatal errors.
        let other = [0xc7, 0x04, 0x25, 0, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 0xcc];
        let zero = [0xc7, 0x04, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0xcc];
        assert_eq!(step_over(Fault::StoreToZero, &before, &other), None);
        assert_eq!(step_over(Fault::StoreToZero, &before, &zero), None);
        // A store to another address, and code cut short.
        let elsewhere = [0xc7, 0x04, 0x25, 8, 0, 0, 0, 0x21, 0xd4, 0x8b, 0x4d];
        assert_eq!(step_over(Fault::StoreToZero, &before, &elsewhere), None);
        assert_eq!(step_over(Fault::StoreToZero, &before, &other[..9]), None);
        // An assertion's breakpoint.
        assert_eq!(step_over(Fault::Breakpoint, &before, &[0xcc, 0x90]), None);
        assert_eq!(step_over(Fault::Breakpoint, &[], &[0xcc]), None);
    }
}
