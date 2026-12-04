//! タスク・スケジューラ関連テスト (task_yield_ok, task_exit_ok, task_preempt_ok)

use crate::arch::x86_64::qemu::qemu_exit;
use crate::task::scheduler;
use crate::{serial_println, ALLOCATOR};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static COUNT_A: AtomicUsize = AtomicUsize::new(0);
static COUNT_B: AtomicUsize = AtomicUsize::new(0);
static EXIT_COUNT: AtomicUsize = AtomicUsize::new(0);

static PREEMPT_A: AtomicUsize = AtomicUsize::new(0);
static PREEMPT_B: AtomicUsize = AtomicUsize::new(0);
static PREEMPT_STOP: AtomicBool = AtomicBool::new(false);
static PREEMPT_EXITED: AtomicUsize = AtomicUsize::new(0);

pub fn run_all() {
    test_task_yield();
    test_task_exit();
    test_task_preempt();
}

fn worker_a() {
    for _ in 0..5 {
        COUNT_A.fetch_add(1, Ordering::Relaxed);
        scheduler::yield_now();
    }
}

fn worker_b() {
    for _ in 0..5 {
        COUNT_B.fetch_add(1, Ordering::Relaxed);
        scheduler::yield_now();
    }
}

fn exit_worker() {
    EXIT_COUNT.fetch_add(1, Ordering::Relaxed);
}

fn preempt_worker_a() {
    while !PREEMPT_STOP.load(Ordering::Relaxed) {
        PREEMPT_A.fetch_add(1, Ordering::Relaxed);
        core::hint::spin_loop();
    }
    PREEMPT_EXITED.fetch_add(1, Ordering::Relaxed);
}

fn preempt_worker_b() {
    while !PREEMPT_STOP.load(Ordering::Relaxed) {
        PREEMPT_B.fetch_add(1, Ordering::Relaxed);
        core::hint::spin_loop();
    }
    PREEMPT_EXITED.fetch_add(1, Ordering::Relaxed);
}

fn test_task_yield() {
    COUNT_A.store(0, Ordering::Relaxed);
    COUNT_B.store(0, Ordering::Relaxed);

    scheduler::init();
    scheduler::spawn(worker_a);
    scheduler::spawn(worker_b);

    for _ in 0..20 {
        if COUNT_A.load(Ordering::Relaxed) >= 5 && COUNT_B.load(Ordering::Relaxed) >= 5 {
            break;
        }
        scheduler::yield_now();
    }
    scheduler::yield_now();
    scheduler::reap_finished();

    let a = COUNT_A.load(Ordering::Relaxed);
    let b = COUNT_B.load(Ordering::Relaxed);
    if a < 5 || b < 5 {
        serial_println!("[ERROR] Cooperative yield failed: A={}, B={}", a, b);
        qemu_exit(1);
    }

    serial_println!("[TASK] Cooperative yield: A={}, B={}", a, b);
    serial_println!("[TEST] task_yield_ok");
}

fn test_task_exit() {
    const BATCH_SIZE: usize = 4;
    const ROUNDS: usize = 3;

    EXIT_COUNT.store(0, Ordering::Relaxed);
    for _ in 0..BATCH_SIZE {
        scheduler::spawn(exit_worker);
    }
    while EXIT_COUNT.load(Ordering::Relaxed) < BATCH_SIZE {
        scheduler::yield_now();
    }
    scheduler::reap_finished();

    let free_baseline = ALLOCATOR.free_bytes();

    for round in 0..ROUNDS {
        let target = (round + 1) * BATCH_SIZE;
        EXIT_COUNT.store(round * BATCH_SIZE, Ordering::Relaxed);
        for _ in 0..BATCH_SIZE {
            scheduler::spawn(exit_worker);
        }
        for _ in 0..32 {
            if EXIT_COUNT.load(Ordering::Relaxed) >= target {
                break;
            }
            scheduler::yield_now();
        }
        scheduler::reap_finished();

        if EXIT_COUNT.load(Ordering::Relaxed) != target {
            serial_println!(
                "[ERROR] Exit worker round {} did not complete: count={}",
                round,
                EXIT_COUNT.load(Ordering::Relaxed)
            );
            qemu_exit(1);
        }
    }

    let free_after = ALLOCATOR.free_bytes();
    if free_after != free_baseline {
        serial_println!(
            "[ERROR] Stack memory leaked after task exits: baseline={}, after={}",
            free_baseline,
            free_after
        );
        qemu_exit(1);
    }

    serial_println!(
        "[TASK] Reclaimed {} exited tasks (free={} bytes)",
        ROUNDS * BATCH_SIZE,
        free_after
    );
    serial_println!("[TEST] task_exit_ok");
}

fn test_task_preempt() {
    PREEMPT_A.store(0, Ordering::Relaxed);
    PREEMPT_B.store(0, Ordering::Relaxed);
    PREEMPT_STOP.store(false, Ordering::Relaxed);
    PREEMPT_EXITED.store(0, Ordering::Relaxed);

    scheduler::spawn(preempt_worker_a);
    scheduler::spawn(preempt_worker_b);

    // yield_now() を一切呼ばず、PIT IRQ0 によるプリエンプションのみで両タスクが進むのを待つ
    const MAX_SPINS: usize = 500_000_000;
    let mut spins = 0usize;
    while PREEMPT_A.load(Ordering::Relaxed) < 100 || PREEMPT_B.load(Ordering::Relaxed) < 100 {
        if spins >= MAX_SPINS {
            serial_println!(
                "[ERROR] Preemptive task switch timed out: A={}, B={}",
                PREEMPT_A.load(Ordering::Relaxed),
                PREEMPT_B.load(Ordering::Relaxed)
            );
            qemu_exit(1);
        }
        spins += 1;
        core::hint::spin_loop();
    }

    PREEMPT_STOP.store(true, Ordering::Relaxed);
    for _ in 0..64 {
        if PREEMPT_EXITED.load(Ordering::Relaxed) >= 2 {
            break;
        }
        scheduler::yield_now();
    }
    scheduler::reap_finished();

    if PREEMPT_EXITED.load(Ordering::Relaxed) < 2 {
        serial_println!("[ERROR] Preempted workers did not exit cleanly!");
        qemu_exit(1);
    }

    serial_println!(
        "[TASK] Preemptive switch: A={}, B={}",
        PREEMPT_A.load(Ordering::Relaxed),
        PREEMPT_B.load(Ordering::Relaxed)
    );
    serial_println!("[TEST] task_preempt_ok");
}
