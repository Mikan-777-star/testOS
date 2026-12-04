//! ヒープアロケータ関連のテスト (heap_ok, heap_1mib_ok, heap_free_ok, heap_coalesce_ok, heap_align_ok, heap_grow_ok)

use crate::arch::x86_64::qemu::qemu_exit;
use crate::{serial_println, ALLOCATOR};
use alloc::alloc::{alloc, dealloc, Layout};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::hint::black_box;

/// 固定 1 MiB ヒープ状態で行う全テストを実行する
pub fn run_fixed_heap_tests() {
    test_heap_basic();
    test_heap_1mib();
    test_heap_free();
    test_heap_coalesce();
    test_heap_align();
}

/// 動的拡張を有効化した状態でヒープ拡張テストを実行する
pub fn run_grow_test(initial_size: usize, max_size: usize) {
    test_heap_grow(initial_size, max_size);
}

fn test_heap_basic() {
    let b = Box::new(0xdead_beef_cafe_babe_u64);
    if *b != 0xdead_beef_cafe_babe_u64 {
        serial_println!("[ERROR] Box value mismatch!");
        qemu_exit(1);
    }

    let mut v = Vec::new();
    for i in 0..10 {
        v.push(i);
    }
    if v.len() != 10 || v[9] != 9 {
        serial_println!("[ERROR] Vec length or element mismatch!");
        qemu_exit(1);
    }
    let sum: i32 = v.iter().sum();
    if sum != 45 {
        serial_println!("[ERROR] Vec sum mismatch!");
        qemu_exit(1);
    }

    serial_println!("[TEST] heap_ok");
}

fn test_heap_1mib() {
    let mut large_vec: Vec<u64> = Vec::new();
    for i in 0..10_000u64 {
        large_vec.push(i * 3);
    }
    if large_vec.len() != 10_000 {
        serial_println!("[ERROR] Large Vec length mismatch!");
        qemu_exit(1);
    }
    for (i, &val) in large_vec.iter().enumerate() {
        if val != (i as u64) * 3 {
            serial_println!("[ERROR] Large Vec value mismatch at index {}", i);
            qemu_exit(1);
        }
    }
    serial_println!("[TEST] heap_1mib_ok");
}

fn test_heap_free() {
    let free_before = ALLOCATOR.free_bytes();
    {
        let big = Box::new([0xA5u8; 4096]);
        black_box(&big);
        if ALLOCATOR.free_bytes() >= free_before {
            serial_println!("[ERROR] free_bytes did not decrease after Box allocation!");
            qemu_exit(1);
        }
    }
    let free_after = ALLOCATOR.free_bytes();
    if free_after != free_before {
        serial_println!(
            "[ERROR] free_bytes not restored after drop: before={}, after={}",
            free_before,
            free_after
        );
        qemu_exit(1);
    }

    const CHURN_ROUNDS: usize = 1000;
    const CHURN_BYTES: usize = 4096;
    for i in 0..CHURN_ROUNDS {
        let mut v: Vec<u8> = Vec::with_capacity(CHURN_BYTES);
        v.push(i as u8);
        black_box(&v);
    }
    let free_churn = ALLOCATOR.free_bytes();
    if free_churn != free_before {
        serial_println!(
            "[ERROR] free_bytes not restored after churn: before={}, after={}",
            free_before,
            free_churn
        );
        qemu_exit(1);
    }

    let a = Box::new([1u8; 256]);
    let b = Box::new([2u8; 256]);
    let a_addr = &*a as *const [u8; 256] as usize;
    black_box(&a);
    black_box(&b);
    drop(a);
    let c = Box::new([3u8; 256]);
    let c_addr = &*c as *const [u8; 256] as usize;
    black_box(&c);
    if c_addr != a_addr {
        serial_println!(
            "[ERROR] Freed block not reused: a={:#x}, c={:#x}",
            a_addr,
            c_addr
        );
        qemu_exit(1);
    }
    if b[0] != 2 || b[255] != 2 || c[0] != 3 || c[255] != 3 {
        serial_println!("[ERROR] Block contents corrupted after reuse!");
        qemu_exit(1);
    }
    drop(b);
    drop(c);

    let free_end = ALLOCATOR.free_bytes();
    if free_end != free_before {
        serial_println!(
            "[ERROR] free_bytes not restored at end: before={}, after={}",
            free_before,
            free_end
        );
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Heap free after test: {} bytes in {} block(s)",
        free_end,
        ALLOCATOR.block_count()
    );
    serial_println!("[TEST] heap_free_ok");
}

fn test_heap_coalesce() {
    const PIECE: usize = 1024;
    let piece_layout = match Layout::from_size_align(PIECE, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid piece layout!");
            qemu_exit(1);
        }
    };
    let whole_layout = match Layout::from_size_align(PIECE * 3, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid whole layout!");
            qemu_exit(1);
        }
    };

    let blocks_before = ALLOCATOR.block_count();
    let bytes_before = ALLOCATOR.free_bytes();

    // SAFETY: whole_layout のサイズは非ゼロ。戻り値の null は直後に検査する。
    let base = unsafe { alloc(whole_layout) };
    if base.is_null() {
        serial_println!("[ERROR] Failed to allocate 3 KiB region!");
        qemu_exit(1);
    }
    let base = black_box(base);
    let base_addr = base as usize;

    if ALLOCATOR.free_bytes() != bytes_before - PIECE * 3 {
        serial_println!("[ERROR] free_bytes mismatch after 3 KiB allocation!");
        qemu_exit(1);
    }

    // SAFETY: base から 3 KiB は直前に確保した有効な書き込み可能領域。
    unsafe {
        base.add(100).write(0xA1);
        base.add(PIECE + 100).write(0xB2);
        base.add(PIECE * 2 + 100).write(0xC3);
    }

    // SAFETY: 3 つのピースはすべて base 領域内にあり、互いに重ならない。
    let (a, b, c) = unsafe { (base, base.add(PIECE), base.add(PIECE * 2)) };

    // SAFETY: 上で書き込んだ有効な領域の読み出し。
    let pattern_ok = unsafe {
        a.add(100).read() == 0xA1
            && b.add(100).read() == 0xB2
            && c.add(100).read() == 0xC3
    };
    if !pattern_ok {
        serial_println!("[ERROR] Piece contents corrupted before free!");
        qemu_exit(1);
    }

    // SAFETY: a, c は base 領域内の PIECE バイトで、まだ解放されておらず二重解放にならない。
    unsafe {
        dealloc(black_box(a), piece_layout);
        dealloc(black_box(c), piece_layout);
    }
    let blocks_mid = ALLOCATOR.block_count();

    // SAFETY: b は base 領域内の PIECE バイトで、まだ解放されていない。
    unsafe {
        dealloc(black_box(b), piece_layout);
    }
    let blocks_after_b = ALLOCATOR.block_count();

    if blocks_after_b + 1 != blocks_mid {
        serial_println!(
            "[ERROR] Freeing the middle block did not merge both sides: mid={}, after={}",
            blocks_mid,
            blocks_after_b
        );
        qemu_exit(1);
    }

    if blocks_after_b != blocks_before || ALLOCATOR.free_bytes() != bytes_before {
        serial_println!(
            "[ERROR] Heap not restored: blocks {} -> {}, bytes {} -> {}",
            blocks_before,
            blocks_after_b,
            bytes_before,
            ALLOCATOR.free_bytes()
        );
        qemu_exit(1);
    }

    // SAFETY: whole_layout のサイズは非ゼロ。戻り値は直後に検査する。
    let again = unsafe { alloc(whole_layout) };
    if again.is_null() {
        serial_println!("[ERROR] Failed to re-allocate merged 3 KiB block!");
        qemu_exit(1);
    }
    let again = black_box(again);
    if (again as usize) > base_addr {
        serial_println!(
            "[ERROR] Merged block not used: base={:#x}, again={:#x}",
            base_addr,
            again as usize
        );
        qemu_exit(1);
    }
    // SAFETY: again は直前に whole_layout で確保した領域で、二重解放ではない。
    unsafe {
        dealloc(again, whole_layout);
    }

    if ALLOCATOR.block_count() != blocks_before || ALLOCATOR.free_bytes() != bytes_before {
        serial_println!("[ERROR] Heap not restored after final free!");
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Coalesce: blocks before={}, mid={}, after={}",
        blocks_before,
        blocks_mid,
        blocks_after_b
    );
    serial_println!("[TEST] heap_coalesce_ok");
}

fn test_heap_align() {
    let bytes_before = ALLOCATOR.free_bytes();
    let blocks_before = ALLOCATOR.block_count();

    let anchor_layout = match Layout::from_size_align(16, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid anchor layout!");
            qemu_exit(1);
        }
    };
    // SAFETY: anchor_layout はサイズ 16 の有効なレイアウト。null チェックを直後に行う。
    let anchor = black_box(unsafe { alloc(anchor_layout) });
    if anchor.is_null() {
        serial_println!("[ERROR] Failed to allocate alignment anchor!");
        qemu_exit(1);
    }

    for &align in &[64usize, 256, 4096] {
        let layout = match Layout::from_size_align(100, align) {
            Ok(l) => l,
            Err(_) => {
                serial_println!("[ERROR] Invalid align layout ({})!", align);
                qemu_exit(1);
            }
        };
        // SAFETY: layout はサイズ 100 の有効なレイアウト。null チェックを直後に行う。
        let ptr = black_box(unsafe { alloc(layout) });
        if ptr.is_null() {
            serial_println!("[ERROR] Failed to allocate 100 bytes with align {}!", align);
            qemu_exit(1);
        }
        if (ptr as usize) % align != 0 {
            serial_println!(
                "[ERROR] Address {:#x} is not aligned to {}!",
                ptr as usize,
                align
            );
            qemu_exit(1);
        }
        // SAFETY: ptr は直前に 100 バイト確保した有効な書き込み可能領域。
        unsafe {
            ptr.write(0x5A);
            if ptr.read() != 0x5A {
                serial_println!("[ERROR] Aligned block readback mismatch!");
                qemu_exit(1);
            }
            dealloc(ptr, layout);
        }
    }

    // SAFETY: anchor は anchor_layout で確保した未解放のポインタ。
    unsafe {
        dealloc(anchor, anchor_layout);
    }

    if ALLOCATOR.free_bytes() != bytes_before || ALLOCATOR.block_count() != blocks_before {
        serial_println!(
            "[ERROR] Leak after aligned alloc/dealloc: bytes {} -> {}, blocks {} -> {}",
            bytes_before,
            ALLOCATOR.free_bytes(),
            blocks_before,
            ALLOCATOR.block_count()
        );
        qemu_exit(1);
    }

    for &size in &[0usize, 1] {
        let layout = match Layout::from_size_align(size, 1) {
            Ok(l) => l,
            Err(_) => {
                serial_println!("[ERROR] Invalid edge layout (size={})!", size);
                qemu_exit(1);
            }
        };
        // SAFETY: FreeList::size_align がサイズ 0 も MIN_BLOCK (16B) として扱うため安全。
        let ptr = black_box(unsafe { alloc(layout) });
        if ptr.is_null() {
            serial_println!("[ERROR] Edge allocation (size={}) returned null!", size);
            qemu_exit(1);
        }
        if size == 1 {
            // SAFETY: ptr は 1 バイト以上確保された有効領域。
            unsafe {
                ptr.write(0x7F);
                if ptr.read() != 0x7F {
                    serial_println!("[ERROR] 1-byte block readback mismatch!");
                    qemu_exit(1);
                }
            }
        }
        // SAFETY: ptr は同じ layout で alloc から返された未解放ポインタ。
        unsafe {
            dealloc(ptr, layout);
        }
        if ALLOCATOR.free_bytes() != bytes_before || ALLOCATOR.block_count() != blocks_before {
            serial_println!("[ERROR] Heap not restored after size={} dealloc!", size);
            qemu_exit(1);
        }
    }

    let oversized_layout = match Layout::from_size_align(2 * 1024 * 1024, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid oversized layout!");
            qemu_exit(1);
        }
    };
    // SAFETY: 枯渇時は null を返す仕様の検証。返却値は直後に null であることを確認する。
    let oversized = black_box(unsafe { alloc(oversized_layout) });
    if !oversized.is_null() {
        serial_println!("[ERROR] Oversized 2 MiB allocation unexpectedly succeeded!");
        qemu_exit(1);
    }

    if ALLOCATOR.free_bytes() != bytes_before || ALLOCATOR.block_count() != blocks_before {
        serial_println!("[ERROR] Heap state changed after failed oversized allocation!");
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Align & boundary checks passed (free={} bytes, blocks={})",
        ALLOCATOR.free_bytes(),
        ALLOCATOR.block_count()
    );
    serial_println!("[TEST] heap_align_ok");
}

fn test_heap_grow(initial_size: usize, max_size: usize) {
    let size_before = ALLOCATOR.heap_size();
    let free_before = ALLOCATOR.free_bytes();
    if size_before != initial_size {
        serial_println!(
            "[ERROR] Unexpected initial heap_size: expected={}, got={}",
            initial_size,
            size_before
        );
        qemu_exit(1);
    }

    const GROW_BYTES: usize = 1536 * 1024;
    {
        let mut big: Vec<u8> = vec![0x5Au8; GROW_BYTES];
        big[0] = 0x11;
        big[GROW_BYTES - 1] = 0x99;
        black_box(&big);

        if big[0] != 0x11 || big[GROW_BYTES / 2] != 0x5A || big[GROW_BYTES - 1] != 0x99 {
            serial_println!("[ERROR] Grown heap memory contents mismatch!");
            qemu_exit(1);
        }
    }

    let size_after = ALLOCATOR.heap_size();
    if size_after <= size_before {
        serial_println!(
            "[ERROR] Heap did not grow: before={}, after={}",
            size_before,
            size_after
        );
        qemu_exit(1);
    }

    let expected_free = free_before + (size_after - size_before);
    let free_after = ALLOCATOR.free_bytes();
    if free_after != expected_free {
        serial_println!(
            "[ERROR] Free bytes mismatch after grow/drop: expected={}, got={}",
            expected_free,
            free_after
        );
        qemu_exit(1);
    }

    let over_max_layout = match Layout::from_size_align(max_size + 4096, 16) {
        Ok(l) => l,
        Err(_) => {
            serial_println!("[ERROR] Invalid over_max layout!");
            qemu_exit(1);
        }
    };
    // SAFETY: 上限超過時は null を返す仕様の検証。直後に null であることを確認する。
    let over_max = black_box(unsafe { alloc(over_max_layout) });
    if !over_max.is_null() {
        serial_println!("[ERROR] Allocation exceeding max heap size unexpectedly succeeded!");
        qemu_exit(1);
    }

    serial_println!(
        "[MM] Heap grew: {} KiB -> {} KiB (free={} bytes, blocks={})",
        size_before / 1024,
        size_after / 1024,
        free_after,
        ALLOCATOR.block_count()
    );
    serial_println!("[TEST] heap_grow_ok");
}
