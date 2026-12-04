FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH

RUN apt-get update && apt-get install -y \
    curl \
    build-essential \
    git \
    xorriso \
    mtools \
    qemu-system-x86 \
    ovmf \
    && rm -rf /var/lib/apt/lists/*

# Rust Nightly とベアメタルビルド用の rust-src / llvm-tools を導入
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain nightly \
    && rustup component add rust-src llvm-tools-preview \
    && rustup target add x86_64-unknown-none

# Limine ブートローダ（バイナリリリースブランチ）を取得してビルド
RUN git clone https://github.com/limine-bootloader/limine.git --branch=v8.x-binary --depth=1 /opt/limine \
    && make -C /opt/limine

WORKDIR /workspace
