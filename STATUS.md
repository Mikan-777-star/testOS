# Kernel Architecture & Status (`seiji-rust-kernel`)

## Build & Constraints
- **Target:** `x86_64-unknown-none` (`no_std`, zero external crates).
- **Verify:** `./test.sh` (runs inside `rust-os-builder` Docker; requires exit code `0`, `✅ TEST PASSED`, and zero compiler warnings).
- **Safety:** Isolate `unsafe` inside `src/arch/` and `src/mm/` with `// SAFETY:` comments.

## Virtual Memory Map
- `0x0000_0000_0000_0000 ..` : Unmapped (guard against null pointer dereference).
- `hhdm_offset ..` : Higher Half Direct Map (Limine physical memory direct mapping).
- `0xffff_9000_0000_0000` : 4 KiB paging verification test page.
- `0xffff_a000_0000_0000 .. +1 MiB` (growable up to `+4 MiB`) : Kernel Heap (`HEAP_START`, initial 256 mapped 4 KiB frames, dynamically expanded on demand).
- `0xffff_ffff_8000_0000 ..` : Kernel `.text`, `.rodata`, `.data` (including `.requests`), `.bss`.

## CPU, Interrupts & Timer (`src/arch/x86_64/`)
- **GDT (`gdt.rs`):** Null (`0x00`), Kernel Code (`0x08`), Kernel Data (`0x10`), User Data (`0x18`), User Code (`0x20`), 16-byte TSS (`0x28`, `IST[0]` = 16 KiB Double Fault stack).
- **IDT (`idt.rs`):** 256 entries via assembly trampoline. Handles `#BP` (vec 3, resumes), `#DF` (vec 8, `IST=1`, halts), `#PF` (vec 14, prints `CR2`, halts), and IRQ0 timer (vec 32).
- **PIC / PIT / Timer (`pic.rs`, `pit.rs`, `timer.rs`, `interrupts.rs`):** Dual 8259 PIC remapped (`0x20` / `0x28`), PIT ch0 at 100 Hz, `hlt`-based `sleep_ms`, and `without_interrupts` interrupt-safe guard.
- **I/O (`port.rs`, `serial.rs`, `qemu.rs`):** Port I/O primitives, COM1 serial output, and QEMU `isa-debug-exit`.

## Memory Management (`src/mm/`)
- **Frame Allocator (`frame.rs`):** `BumpFrameAllocator` consuming Limine `USABLE` memory map entries.
- **Paging (`paging.rs`):** `OffsetPageTable` managing 4-level page tables via `CR3` + `hhdm_offset`.
- **Free List (`free_list.rs`):** Intrusive address-ordered `FreeList` with first-fit allocation, front/back splitting (`MIN_BLOCK` = 16 B), and bidirectional coalescing on `deallocate`.
- **Heap (`heap.rs`):** `LockedHeap` (`GlobalAlloc`, `without_interrupts` + `AtomicBool` spinlock) backed by `FreeList`, with single-lock dynamic heap expansion (`OffsetPageTable` + `BumpFrameAllocator`) up to 4 MiB.

## Passed Serial Tests (`./test.sh` order)
1. `[TEST] memmap_ok` — Limine HHDM & memory map parsing + physical frame allocation.
2. `[TEST] heap_ok` — `GlobalAlloc` initialization (`Box` / `Vec` assertions).
3. `[TEST] heap_1mib_ok` — 1 MiB mapped heap stress test (10,000-element `Vec`).
4. `[TEST] heap_free_ok` — Reclaim & reuse verification (1,000x 4 KiB churn + same-address reuse).
5. `[TEST] heap_coalesce_ok` — Bidirectional adjacent free-block coalescing (`A -> C -> B`).
6. `[TEST] heap_align_ok` — 64/256/4096 B alignment with front-gap handling, 0/1 B edges, and 2 MiB OOM null return.
7. `[TEST] heap_grow_ok` — On-demand heap growth beyond 1 MiB (1.5 MiB `Vec`) and 4 MiB cap enforcement.
8. `[TEST] idt_ok` — GDT/TSS load + `int3` (`#BP`) exception recovery.
9. `[TEST] pic_ok` — 8259 PIC remap and IMR mask/unmask verification.
10. `[TEST] timer_ok` — PIT 100 Hz IRQ0 tick progression.
11. `[TEST] sleep_ok` — `hlt`-based `sleep_ms(50)` tick accuracy and IF restoration.
12. `[TEST] irq_safe_ok` — Heap allocation under enabled interrupts & `without_interrupts` IF preservation.
13. `[TEST] paging_ok` — `OffsetPageTable::map_to` & volatile read/write verification.
14. `KERNEL_BOOT_OK` — Clean QEMU exit via `isa-debug-exit`.

## Next Milestone
- Keyboard / PS/2 IRQ1 input OR cooperative/preemptive kernel task switching & scheduler.
