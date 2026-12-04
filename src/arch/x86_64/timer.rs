//! Global tick counter driven by PIT IRQ0, plus tick-based sleeping.

use super::{interrupts, pit};
use core::sync::atomic::{AtomicU64, Ordering};

/// Number of timer interrupts received since IRQ0 was enabled.
static TICKS: AtomicU64 = AtomicU64::new(0);

/// Called from the IRQ0 handler. Must stay minimal: no I/O, no allocation, no locks.
pub fn on_tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Returns the number of timer ticks since boot (at `pit::TICK_HZ` per second).
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Sleeps for at least `ms` milliseconds (rounded up to whole ticks, minimum 1 tick).
///
/// When other ready tasks exist in the scheduler, yields cooperatively so they can run;
/// otherwise halts the CPU with `sti; hlt` until the next tick.
pub fn sleep_ms(ms: u64) {
    let wait_ticks = ms.saturating_mul(pit::TICK_HZ as u64).div_ceil(1000).max(1);
    let target = ticks().saturating_add(wait_ticks);

    let was_enabled = interrupts::save_and_disable();
    while ticks() < target {
        if crate::task::scheduler::has_ready_tasks() {
            interrupts::restore(true);
            crate::task::scheduler::yield_now();
            interrupts::disable();
        } else {
            // Interrupts are disabled here, so the check above cannot race with `hlt`.
            interrupts::enable_and_hlt();
            interrupts::disable();
        }
    }
    interrupts::restore(was_enabled);
}
