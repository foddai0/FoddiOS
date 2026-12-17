# Pinned build environment for FoddiOS.
# Usage from the repository root: `make docker-iso`, `make docker-test`.
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl git make \
        clang lld llvm nasm mtools xorriso gcc-mingw-w64-x86-64-win32 g++-mingw-w64-x86-64-win32 \
        qemu-system-x86 ovmf openssl \
        flex bison bc libelf-dev libssl-dev cpio \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none \
    && chmod -R a+w /opt/rustup /opt/cargo

# The exact toolchain is installed on first use from rust-toolchain.toml.
WORKDIR /src
