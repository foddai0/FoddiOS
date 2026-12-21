# ADR-0056: Containers (OCI images)

- Status: accepted (2026-12-17, start of milestone V7 "Containers" in the VM track)

## Context
Valerio asked for containers inside FoddiOS, the way people use container engines on Linux, Windows and macOS today: pull a ready-made image of a service (a database, a web server, a development tool) from a public registry and run it isolated from the rest of the system, with its own files, network ports and limits.

Almost every image people use is a **Linux** image: a stack of file-system layers holding Linux programs that make Linux system calls. FoddiOS has its own microkernel and its own system calls, so it cannot run those programs directly. Container engines on Windows and macOS meet the same problem and solve it with a small Linux virtual machine that hosts the containers. FoddiOS now has a hypervisor (ADR-0015, V1) and a monitor that boots Linux guests (V3), so the same route is open.

The formats are open standards, published by the Open Container Initiative under the Apache License 2.0, and we implement them from their text, not from any engine's code:

- OCI Image Format Specification v1.1 (image index, image manifest, image configuration, layers, descriptors, digests);
- OCI Distribution Specification v1.1 (the registry HTTP API: pulling manifests and blobs);
- OCI Runtime Specification v1.2 (the run-time configuration a container is started with), as a model for our own settings;
- the token authentication flow that public registries use (an HTTP `401` with a `WWW-Authenticate: Bearer realm=...,service=...,scope=...` challenge, RFC 6750), and the media types of the older image manifest format that registries still serve, which have the same structure as the OCI ones.

No code from Docker Engine, Moby, containerd, runc, crun, Podman, Buildah, BuildKit, LXC or any other engine or runtime is used.

## Decision

### Two kinds of containers, one image format
1. **Linux containers (V7)**: OCI images for `linux/amd64` run inside one shared, lightweight Linux virtual machine, the *container host*. The Linux kernel in that VM is meant to give the isolation that the images expect (namespaces, cgroups, an overlay of the layers; see "The container host today" for what is in place now); FoddiOS pulls and stores the images, starts and stops the VM, and forwards ports, logs and files.
2. **Native FoddiOS containers (V8)**: FoddiOS programs packaged as OCI images with the platform `foddios/amd64`, run directly on FoddiOS without a VM. Isolation comes from capabilities (ADR-0005), which FoddiOS already uses everywhere: a contained program receives a vfs capability rooted at its own unpacked file tree, a network badge limited by its own firewall rules (ADR-0021), and nothing else. Memory and CPU limits come from new per-process-group quotas in the kernel.

Both kinds share the image format, the image store, the registry client and the user interface, so a user sees one list of images and containers.

### Components
- **`libc/oci` (`foddi-oci`)**, host-tested: image references (`alpine`, `ghcr.io/owner/name:tag`, `name@sha256:...`) with the usual short-name rules, digests (SHA-256 and SHA-512, verified with `foddi-crypto`), descriptors, image indexes, image manifests and configurations (also the older media types), platform selection, the registry token challenge, and layer application: tar (ustar, pax, GNU long names) of gzip or uncompressed layers applied onto a file tree with the OCI whiteout rules. Every length is checked and every path is cleaned so that nothing from a layer can land outside the container's tree (`..`, absolute paths, links that point out).
- **`servers/containersd`**: owns the image store and the containers. The store lives on the data disk under `FoddiOS/containers/` (`blobs/sha256/<hex>`, content-addressed and re-verified when read; `images` maps names to manifest digests; one folder per container with its settings and logs). It pulls over HTTPS with `foddi-tls`, anonymously by default or with the user's registry credentials (kept like the Claude key, never logged). Stored credentials are sent only to the registry they were saved for and to the realm host the user confirmed when saving them; a challenge that names another realm host gets an anonymous token request, never the credentials. It talks to the VM manager to run the container host and to `netd` for port forwarding.
- **The container host VM**: a small Linux kernel and our own guest agent, `ct-agent`, written from scratch in Rust as a static Linux program. The agent is the VM's first process: it receives commands from `containersd` over a virtio console, unpacks layers into the guest's disk, sets up an overlay file system, namespaces and cgroups through the Linux system calls, starts the container's entrypoint with its environment, user and working directory, and streams its output back. No third-party userland runs in the VM.
- **User interface**: a `containers` command in the Terminal (`pull`, `images`, `run`, `ps`, `logs`, `stop`, `rm`, `rmi`) first, then a Containers app and a Settings page (registry credentials, VM memory). Claude gets tools to list and start containers through the agent, with the usual confirmation for removals (ADR-0012).

### The Linux kernel of the container host
The repository stays MIT and from scratch: the Linux kernel is **not** stored in the repository. The build fetches a pinned kernel source package (today Ubuntu 24.04 `linux-source-6.8.0`, 6.8.0-31.31, checked by SHA-256; a kernel.org release with its signature may replace it later) and builds it with a small FoddiOS configuration (virtio, overlayfs, namespaces, cgroup v2, no modules). Images we distribute that contain that kernel carry its GPL-2.0 licence text in `NOTICES.txt`, and every release that ships the kernel publishes, next to the ISO on the same release page, the exact kernel source package or tarball the shipped kernel was built from, its FoddiOS `.config` and the build script used (GPL-2.0 section 3(a)); `docs/THIRD_PARTY.md` lists the kernel with its version. Until that build exists, tests use a kernel fetched at build time, as the V3 tests do; those test images are not published as releases. Test images for containers are made by our own test tools; no third-party image is committed as a fixture.

### Networking
The container host is one VM on the NAT switch of V4. Published ports (`-p 8080:80`) become port forwarding rules in `netd` from FoddiOS's address to the VM, and the agent forwards them on to the container inside the VM. Published ports are reachable from the local network only, unless the user opens them in the firewall, like every other service (ADR-0021).

### Limits and safety
Images are pulled only over HTTPS, and every blob is checked against its digest before use; a mismatch throws the blob away. Uncompressed layer size, file count and path length are capped. Containers never see the `FoddiOS` folder of the disk.

A short name such as `alpine` means `docker.io/library/alpine` on Docker Hub, run by Docker, Inc. Before the first pull from a registry, the Terminal command and the Containers app show the full name and the registry host, say that the pull is subject to that registry's terms and pull limits (Docker Hub: about 100 pulls per 6 hours per IP address without an account) and that the registry sees the computer's IP address. The default registry is a setting; there is no hidden or background pull. Cached blobs are reused so the same image is not pulled twice. These texts go through the `locale/` catalogs (English and Italian). A container's folders shared from the host (`-v`) are limited to the user's own folders.

### Names
The feature is called **Containers** ("Container" in Italian) everywhere in FoddiOS; programs and services use `containers` and `containersd`. We do not use other companies' product names or logos in the user interface or in our own names. Documentation may mention other products and registries by name only to describe compatibility in plain words (for example, that FoddiOS pulls OCI images from public registries such as Docker Hub or the GitHub Container Registry), without suggesting any endorsement. Pulling from a registry is subject to that registry's own terms and rate limits; the documentation says so.

## Steps
V7 (Linux containers):
1. `foddi-oci`: references, digests, manifests, configurations, platforms, token challenges, layer application. Host tests on images made by the test tools. Done 2026-12-18 (PR #33).
2. Registry pulls: `containersd` with the store, pulling from a stand-in registry in `tools/nethelper.py` (token flow, index → manifest → config → layers) in the boot test. Done 2026-12-20; the endpoint's protocol comes with step 4.
3. The container host: `ct-agent`, the job disk, the kernel build; a container prints its output in the boot test. Done 2026-12-21 (see "The container host today" below).
4. Ports, volumes, logs, `stop`/`rm`; the Terminal command.
5. The Containers app and Claude tools.

V8 (native containers): the `foddios` platform, process-group quotas in the kernel, contained programs with a rooted vfs and their own network badge.

### The container host today (step 3)
The first working host is simpler than the plan above in three places; steps 4 and 5 grow it where needed.
- **One container per VM, a job disk instead of a console protocol.** To run an image, containersd writes a *job disk* (`libc/ctjob`, `foddi-ctjob`, shared by both sides and host-tested): a header, the run spec (host name, user, working folder, arguments, environment, as `key=value` lines) and the image's layer blobs copied from the store and checked against their digests again. It starts one `vmm` for the host (machine 30 on the NAT switch, outside vmmd's numbers; 512 MiB) with `FoddiOS/containers/host` as its folder, waits for it and reads the outcome the agent wrote in the disk's last sector (exit code, or why it could not prepare or start the container); then it removes the disk. A virtio console for long-running containers, `logs` and `stop` comes with step 4.
- **`ct-agent`** (`userland/ct-host`, with `linux-rt`, our own minimal runtime for static Linux programs: raw system calls, an `mmap` allocator, start-up code) is the initramfs's only file. It mounts `/proc`, `/dev` and a tmpfs, applies the layers onto `/ct/root` with `foddi-oci` (a tree implementation over the `*at` system calls that never follows a final link; device nodes from images are left out), then starts the command in new PID, mount, UTS and IPC namespaces: a private mount tree, its own `/proc`, a small tmpfs `/dev` (null, zero, full, random, urandom, tty), `chroot` into the tree, the image's user and group (names looked up in the image's own `/etc/passwd` and `/etc/group`), no supplementary groups, the working folder, `PATH` lookup, `execve`. Standard input is empty; output goes to the serial console, which the monitor logs as `vm30: ...`. Overlay file systems, cgroups and a network namespace are not used yet: the unpacked tree lives in the guest's memory and the VM is thrown away after each run, so nothing is shared between containers. Inside the container host a container is not confined the way Linux container engines confine it: there is no user namespace, capability drop or seccomp filter, and an image that runs as root can leave the `chroot`, reach the guest's devices (including the job disk) and use the guest's network through the NAT switch. The boundary that protects FoddiOS is the virtual machine. This is experimental code; do not run images you do not trust. `chroot` rather than `pivot_root` is enough while the container's process is the only one besides the agent.
- **The kernel** is built by `tools/mkct-host.sh` from the same pinned Ubuntu `linux-source-6.8.0` package as the V3 test guest, with `tools/ct-host/kernel.config` (the test guest's options without the screen, plus namespaces and System V IPC). It is not in the ISO: the boot test copies `bzImage`, `initramfs.gz` and `cmdline` to the test disk, and without them containersd says the container host is not installed. Shipping it (with the GPL source publication above) is part of the release work of V7.

The test image `test/hello` of the stand-in registry carries our own test program `ct-hello` (also in `userland/ct-host`), which prints what it sees from inside the container; the boot test checks its process number (1), host name, user, arguments, environment, the upper layer's file and whiteout, and its exit code.

## Alternatives considered
- **Only native containers**: no virtual machine, but no existing image would run; users want the images that already exist.
- **A Linux system-call layer in FoddiOS** (as WSL 1 did): every Linux program would need a large and never-finished translation of Linux's system calls, file systems and `/proc`. The VM route gives full compatibility now; a translation layer can still come later for native speed.
- **One VM per container**: stronger isolation but much more memory per container. One shared container host is what users of container engines on other systems expect; per-container VMs can be offered later as an option for untrusted images.
- **Bundling an existing guest distribution and engine in the VM**: faster to reach a first container, but it would ship a large third-party userland and engine; our own agent keeps FoddiOS's code from scratch and the VM small.

## Consequences
- V7 depends on V3 (Linux guests) and V4 (NAT switch); step 1 and the registry client do not, so they start now.
- The image store needs disk space and large-file performance: FAT32's 4 GiB file limit is fine for layers today, and S5 (own file system) will lift it.
- Registry credentials are personal data: they stay on the user's disk and are never sent to Claude or logged.
