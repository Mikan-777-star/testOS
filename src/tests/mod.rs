pub mod arch;
pub mod heap;
pub mod pci;
pub mod task;

/// ヒープ・タイマー・ページング・PCI・タスクなどブート後の結合テストを実行する
pub fn run_post_boot_tests() {
    arch::run_all();
    pci::run_all();
    task::run_all();
}
