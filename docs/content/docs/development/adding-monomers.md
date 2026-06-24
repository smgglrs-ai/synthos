+++
title = "Adding monomers"
weight = 30
+++

A monomer is a user-space service that runs as its own process. Monomers communicate with the kernel and other monomers through typed IPC messages and register themselves with the service registry so other processes can discover them.

## Existing monomers

| Monomer | Description |
|---------|-------------|
| `blk-driver` | NVMe block device driver |
| `console-server` | Framebuffer terminal with structured IPC protocol |
| `credential-store` | Credential storage and verification |
| `kbd-driver` | Keyboard input driver |
| `login-service` | Session lifecycle manager (login prompt, credential verification, shell spawning) |
| `net-driver` | Network device driver |
| `policy-server` | Dynamic policy enforcement (approves/rejects process spawns) |
| `storage-server` | Content-addressed filesystem with B-tree indexes and crash recovery |

All monomers live under `monomers/` in the project root.

## Directory structure

Each monomer is a standalone Cargo workspace:

```
monomers/
  my-service/
    Cargo.toml
    src/
      main.rs
```

## Creating a new monomer

### Cargo.toml

Create `monomers/my-service/Cargo.toml`:

```toml
[package]
name = "my_service"
version = "0.1.0"
edition = "2021"

[dependencies]
libsynthos = { path = "../../libsynthos" }

[profile.release]
panic = "abort"
lto = true
opt-level = "z"

[workspace]
```

Key points:

- The `[workspace]` line makes this a standalone workspace, separate from the main kernel workspace.
- `libsynthos` provides the syscall wrappers, IPC helpers, and service registry client.
- Release profile uses `opt-level = "z"` (optimize for size) and LTO to minimize binary size.

### Entry point

Create `monomers/my-service/src/main.rs`:

```rust
#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, print};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Register with the service registry
    services::register("my-service");

    // Main service loop
    loop {
        let msg = ipc::receive();
        // Handle messages...
    }
}
```

Monomers are `no_std` and `no_main`. The entry point is `_start` with the `extern "C"` calling convention.

### Registering as a service

Call `services::register("name")` at startup to make the monomer discoverable. Other processes find it with `services::lookup("name")`, which returns the monomer's PID for IPC.

### IPC protocol

Define command constants and message structures for your service. Each monomer owns its protocol -- there is no shared IDL. Messages are sent and received through `ipc::send()`, `ipc::receive()`, `ipc::call()`, and `ipc::reply()`.

## Building a monomer

Monomers build with the same custom target as the kernel. From the monomer directory:

```bash
cd monomers/my-service
cargo build --release
```

### Converting to Polymer format

After building, convert the ELF binary to `.poly` using polymer-link:

```bash
../../tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
    link target/x86_64-synthos-catalyst/release/my_service \
    -o my_service.poly \
    --sign ../../examples/test.key
```

If the monomer has a manifest file (`.toml`), pass it with `--manifest`:

```bash
polymer-link link target/x86_64-synthos-catalyst/release/my_service \
    -o my_service.poly \
    --sign ../../examples/test.key \
    --manifest manifest.toml
```

### Including in boot tests

The `test-catalyst-boot.sh` script looks for `.poly` files at known paths under `monomers/` and copies them into the ESP image. To include your monomer, place the `.poly` output where the script expects it and add a copy block to the script.
