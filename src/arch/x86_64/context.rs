//! x86_64 タスクコンテキストとアセンブリ・コンテキストスイッチ
//!
//! System V AMD64 ABI に従い、callee-saved レジスタ (`r15`, `r14`, `r13`, `r12`, `rbp`, `rbx`)
//! とスタックポインタ (`rsp`) のみを退避・復元する。

use core::arch::global_asm;

/// タスク切り替え時に保存・復元される CPU レジスタ状態
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CpuContext {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub rsp: u64,
}

const _: () = assert!(core::mem::size_of::<CpuContext>() == 0x38);

global_asm!(
    r#"
.section .text
.code64

.global switch_context
switch_context:
    mov [rdi + 0x00], r15
    mov [rdi + 0x08], r14
    mov [rdi + 0x10], r13
    mov [rdi + 0x18], r12
    mov [rdi + 0x20], rbp
    mov [rdi + 0x28], rbx
    mov [rdi + 0x30], rsp

    mov r15, [rsi + 0x00]
    mov r14, [rsi + 0x08]
    mov r13, [rsi + 0x10]
    mov r12, [rsi + 0x18]
    mov rbp, [rsi + 0x20]
    mov rbx, [rsi + 0x28]
    mov rsp, [rsi + 0x30]
    ret

// 新規タスク用トランポリン:
// プリエンプティブ切り替え (IF == 0) から初回到着した場合でも割り込みを有効化できるよう
// `sti` を実行してから `r12` (entry) を呼び出し、return 後に `r13` (on_exit) を呼ぶ。
.global task_trampoline
task_trampoline:
    sti
    sub rsp, 8
    call r12
    call r13
"#
);

extern "C" {
    /// 現在のコンテキストを `old` に保存し、`new` のコンテキストへ切り替える。
    ///
    /// # Safety
    /// - `old` は有効で書き込み可能な `CpuContext` を指していること。
    /// - `new` は有効な `CpuContext` を指しており、その `rsp` 先に有効なスタックと
    ///   リターンアドレスが積まれていること。
    pub fn switch_context(old: *mut CpuContext, new: *const CpuContext);

    fn task_trampoline();
}

/// 新規タスク用のカーネルスタックを初期化し、最初の `CpuContext` を返す。
///
/// `entry` が終了して `return` すると、トランポリン経由で `on_exit` が呼ばれる。
pub fn init_context(stack: &mut [u8], entry: fn(), on_exit: fn() -> !) -> CpuContext {
    let raw_top = stack.as_ptr() as usize + stack.len();
    let aligned_top = raw_top & !0xF;
    let entry_slot = (aligned_top - 16) as *mut u64;
    let guard_slot = (aligned_top - 8) as *mut u64;

    // SAFETY: `aligned_top - 16` および `aligned_top - 8` は 8 バイト境界に整列した
    // `stack` スライス内の有効な書き込み可能領域である。
    unsafe {
        guard_slot.write(0);
        entry_slot.write(task_trampoline as *const () as usize as u64);
    }

    CpuContext {
        r12: entry as usize as u64,
        r13: on_exit as usize as u64,
        rsp: entry_slot as u64,
        ..CpuContext::default()
    }
}
