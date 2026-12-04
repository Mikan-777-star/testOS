# Kernel Architecture & Status (`seiji-rust-kernel`)

## Build & Constraints
- **Target:** `x86_64-unknown-none` (`no_std`, zero external crates).
- **Verify:** `./test.sh` (runs inside `rust-os-builder` Docker; requires exit code `0`, `✅ TEST PASSED`, and zero compiler warnings).
- **Safety:** Isolate `unsafe` inside `src/arch/` and `src/mm/` with `// SAFETY:` comments.

## Virtual Memory Map
- `0x0000_0000_0000_0000 ..` : Unmapped (guard against null pointer dereference).
- `hhdm_offset ..` : Higher Half Direct Map (Limine physical memory direct mapping).
- `0xffff_9000_0000_0000` : 4 KiB paging verification test page.
- `0xffff_a000_0000_0000 .. +1 MiB` : Kernel Heap (`HEAP_START`, 256 virtually mapped 4 KiB frames).
- `0xffff_ffff_8000_0000 ..` : Kernel `.text`, `.rodata`, `.data` (including `.requests`), `.bss`.

## CPU & Interrupts (`src/arch/x86_64/`)
- **GDT (`gdt.rs`):** Null (`0x00`), Kernel Code (`0x08`), Kernel Data (`0x10`), User Data (`0x18`), User Code (`0x20`), 16-byte TSS (`0x28`, `IST[0]` = 16 KiB Double Fault stack).
- **IDT (`idt.rs`):** 256 entries via assembly trampoline. Handles `#BP` (vec 3, resumes), `#DF` (vec 8, `IST=1`, halts), `#PF` (vec 14, prints `CR2`, halts).

## Memory Management (`src/mm/`)
- **Frame Allocator:** `BumpFrameAllocator` consuming Limine `USABLE` memory map entries.
- **Paging (`paging.rs`):** `OffsetPageTable` managing 4-level page tables via `CR3` + `hhdm_offset`.
- **Heap (`heap.rs`):** `LockedBumpHeap` (`GlobalAlloc`, spin-locked, non-deallocating bump allocator over 1 MiB virtual heap).

## Passed Serial Tests (`./test.sh` order)
1. `[TEST] memmap_ok` — Limine HHDM & memory map parsing + physical frame allocation.
2. `[TEST] heap_ok` — `GlobalAlloc` initialization (`Box` / `Vec` assertions).
3. `[TEST] idt_ok` — GDT/TSS load + `int3` (`#BP`) exception recovery.
4. `[TEST] paging_ok` — `OffsetPageTable::map_to` & volatile read/write verification.
5. `[TEST] heap_1mib_ok` — 1 MiB virtually mapped heap stress test (10,000-element `Vec`).
6. `KERNEL_BOOT_OK` — Clean QEMU exit via `isa-debug-exit`.

## Next Milestone
- Implement `LinkedListAllocator` (reclaimable `dealloc`) OR 8259 PIC + PIT timer interrupts (`vec 32`).
