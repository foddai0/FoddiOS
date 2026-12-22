# Pinned build environment for FoddiOS.
# Usage from the repository root: `make docker-iso`, `make docker-test`, or
# `tools/docker-gate.sh` for the full merge gate (docs/LOCAL-GATE.md).
# The package list matches the one in .github/workflows/ci.yml.
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl git make \
        clang lld llvm nasm mtools dosfstools gdisk xorriso \
        gcc-mingw-w64-x86-64-win32 g++-mingw-w64-x86-64-win32 gcc-mingw-w64-i686-win32 \
        qemu-system-x86 ovmf openssl \
        python3 python3-pip zbar-tools smbclient libnfs-utils \
        flex bison bc libelf-dev libssl-dev cpio \
    && rm -rf /var/lib/apt/lists/*

# Newer than the Ubuntu packages: the TLS tests need cryptography >= 42.
RUN pip3 install --no-cache-dir --break-system-packages cryptography==44.0.3 pillow==11.2.1

# The Intel PC of `make test-vmx`.
COPY build-bochs.sh /tmp/
RUN bash /tmp/build-bochs.sh /opt/bochs && rm /tmp/build-bochs.sh

ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none \
    && chmod -R a+w /opt/rustup /opt/cargo

# The exact toolchain is installed on first use from rust-toolchain.toml.
WORKDIR /src
