//! CPU interrupt flag (IF) control.

use core::arch::asm;

/// RFLAGS.IF bit.
const RFLAGS_IF: u64 = 1 << 9;

/// Enables maskable interrupts (`sti`).
pub fn enable() {
    // SAFETY: `sti` only sets RFLAGS.IF. The IDT and PIC must already be configured by the
    // caller so that any pending interrupt lands in a valid handler. `nomem` is intentionally
    // omitted so the instruction also acts as a compiler memory barrier.
    unsafe {
        asm!("sti", options(nostack));
    }
}

/// Disables maskable interrupts (`cli`).
pub fn disable() {
    // SAFETY: `cli` only clears RFLAGS.IF. `nomem` is omitted so it acts as a compiler barrier.
    unsafe {
        asm!("cli", options(nostack));
    }
}

/// Returns `true` if maskable interrupts are currently enabled.
pub fn are_enabled() -> bool {
    let rflags: u64;
    // SAFETY: `pushfq; pop` only reads RFLAGS through the stack and leaves flags untouched.
    unsafe {
        asm!("pushfq", "pop {}", out(reg) rflags, options(nomem, preserves_flags));
    }
    rflags & RFLAGS_IF != 0
}

/// Disables interrupts and returns whether they were enabled beforehand.
pub fn save_and_disable() -> bool {
    let was_enabled = are_enabled();
    disable();
    was_enabled
}

/// Re-enables interrupts only if `was_enabled` is `true` (pair with `save_and_disable`).
pub fn restore(was_enabled: bool) {
    if was_enabled {
        enable();
    }
}

/// Runs `f` with interrupts disabled, restoring the previous IF state afterwards.
pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    let was_enabled = save_and_disable();
    let result = f();
    restore(was_enabled);
    result
}

/// Atomically enables interrupts and halts until the next interrupt (`sti; hlt`).
///
/// `sti` takes effect after the following instruction, so no interrupt can slip in
/// between the enable and the halt and be missed.
pub fn enable_and_hlt() {
    // SAFETY: `sti; hlt` resumes on the next interrupt. Callers must have a valid IDT and an
    // armed interrupt source (e.g. the PIT), otherwise the CPU halts forever.
    unsafe {
        asm!("sti", "hlt", options(nostack));
    }
}
