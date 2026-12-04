# AGENTS.md — All-Rust x86_64 Kernel Development Rules

This repository is a freestanding (`#![no_std]`, `#![no_main]`) 64-bit x86_64 OS kernel written from scratch in Rust, booted via the Limine protocol and verified automatically inside QEMU.

Every AI coding agent operating in this repository MUST strictly obey the architecture boundaries, safety invariants, and verification loops defined below.

---

## 1. Environment & Verification Loop (MANDATORY)

* **Target Triple:** `x86_64-unknown-none` (Red Zone disabled, soft-float enabled, kernel code model).
* **Zero External Crates Policy:** Do NOT add external `crates.io` dependencies to `Cargo.toml` unless explicitly instructed by the user. Implement hardware protocols, data structures, and allocators directly using `core` and `alloc`.
* **Verification Command:** Do NOT run `cargo` directory on the host. After ANY code or linker modification, you MUST execute the automated QEMU test harness:
```bash
  ./test.sh

```

*(If running from the host outside the container, execute via `docker run --rm -v "$(pwd):/workspace" rust-os-builder ./test.sh`.)*

* **Definition of Done:**
1. `cargo build --release` succeeds with **zero compiler warnings**.
2. `./test.sh` exits with status `0` (`✅ TEST PASSED`), confirming `KERNEL_BOOT_OK` was emitted over `COM1` (`0x3F8`) and QEMU terminated cleanly via `isa-debug-exit` (`0xF4`) without triple-faulting, hanging, or panicking.
3. Never delete or bypass existing serial assertions in `src/main.rs` just to make `./test.sh` pass.



---

## 2. Architecture & `unsafe` Isolation Rules (Framekernel Principle)

To prevent AI-generated memory corruption and undefined behavior in kernel space, strictly separate **low-level hardware abstractions** from **kernel logic**:

* **Isolate `unsafe` in `src/arch/` and `src/hal/`:**
* Raw pointer dereferences, inline assembly (`core::arch::asm!`), port I/O (`inb`/`outb`), MSR access, page table manipulation, and MMIO MUST be encapsulated inside dedicated modules under `src/arch/x86_64/` or `src/hal/`.
* Every `unsafe` block MUST have a `// SAFETY:` comment explaining the exact hardware or invariant guarantees that make it sound.


* **Safe Kernel Subsystems (`src/mm/`, `src/sched/`, `src/fs/`, `src/drivers/`):**
* Subsystems above the HAL layer MUST be written in **100% Safe Rust** (`#![forbid(unsafe_code)]` at the module level wherever possible).
* Expose safe RAII wrappers (e.g., `SpinLock<T>`, `PhysAddr`, `VirtAddr`, `PageFrame`) rather than raw `usize` addresses or `*mut u8` pointers.



---

## 3. Freestanding Kernel Constraints

* **No Panic on Recoverable Errors:** `panic = "abort"` halts the entire system. Never use `.unwrap()` or `.expect()` on runtime inputs, hardware responses, or memory allocations. Propagate errors via `Result<T, KernelError>`.
* **Fallible Allocations Only:** Once `alloc` is enabled, always prefer `try_reserve()` / fallible allocation patterns over panicking OOM paths.
* **Interrupt & Lock Safety:**
* Never acquire a sleeping lock or allocate heap memory inside an interrupt handler (IDT) or while holding a `SpinLock`.
* Disable interrupts (`cli` / `without_interrupts`) while holding spinlocks shared with interrupt handlers to prevent deadlocks.


* **Stack Discipline:** Kernel stack size is strictly limited (typically 16 KiB–64 KiB). Never allocate large arrays or buffers on the stack; place them in static `.bss` or heap-allocated structures.

---

## 4. Incremental Development Workflow

When implementing a new subsystem or feature, follow this exact sequence:

1. **Plan:** State the module layout, memory ownership model, and new serial test checkpoint (`[TEST] <feature>_ok`) before writing code.
2. **Implement Minimal Vertical Slice:** Write the smallest compiling unit first (e.g., struct definitions + safe wrapper API).
3. **Instrument Serial Log:** Print clear, structured diagnostic output to `COM1` (`serial_print`) so failures in QEMU are immediately observable without a GUI.
4. **Verify:** Run `./test.sh`. If QEMU hangs (timeout) or triple-faults, inspect `target/serial.log`, bisect the faulting instruction, fix it, and re-run `./test.sh` until green.
5. **Refactor & Document:** Remove dead code, ensure zero warnings, and update module comments.

---

## 5. Forbidden Actions

* Do NOT modify `linker.ld` section alignments or the `-2GB` higher-half base (`0xffffffff80000000`) unless explicitly required for a documented memory layout change.
* Do NOT enable SSE/AVX/MMX registers in kernel mode without implementing full FPU/SIMD context save/restore (`fxsave`/`xsave`) across interrupts and context switches.
* Do NOT leave unverified code or failing `./test.sh` states at the end of a turn.


