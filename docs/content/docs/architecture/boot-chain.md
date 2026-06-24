+++
title = "Boot Chain"
description = "The full boot sequence from UEFI firmware to user-space services."
weight = 20
+++

SynthOS boots through a chain of trust from UEFI firmware to user-space services. Each stage validates the next before transferring control.

```
UEFI firmware → synthos-boot.efi → catalyst.poly → user programs (.poly)
```

## Stage 1: UEFI Firmware

The system requires UEFI firmware (no legacy BIOS support). The firmware loads `synthos-boot.efi` from the EFI System Partition (ESP) as a standard UEFI application. UEFI provides boot services -- memory allocation, filesystem access, and the `ConOut` console -- that the bootloader uses during this stage.

SynthOS uses OVMF (the UEFI firmware implementation for virtual machines) for testing and development. The boot test script (`scripts/test-catalyst-boot.sh`) automates the full sequence in QEMU with OVMF.

## Stage 2: Bootloader (`synthos-boot.efi`)

The bootloader is a standalone UEFI application built from the `bootloader-uefi` crate. It performs five tasks before handing off to the kernel:

### Loading Polymer Binaries

The bootloader reads `.poly` files from the ESP filesystem. Polymer is the custom binary format used by SynthOS for both the kernel and user programs (see the [Component Map](@/docs/architecture/component-map.md) for details on the Polymer format). The bootloader loads `catalyst.poly` (the kernel) and all user program `.poly` files into memory.

Each Polymer binary can carry an ML-DSA-44 (post-quantum) signature. The bootloader verifies these signatures before proceeding, establishing the root of a cryptographic trust chain.

### Constructing Page Tables

The bootloader builds the initial page table hierarchy (PML4 → PDPT → PD → PT) while UEFI boot services are still available. This is done before exiting boot services because page table construction requires memory allocation, which is only available through UEFI during this stage.

The kernel uses a custom linker script (`catalyst/linker.ld`) with its base address at `0x200000`. The bootloader maps the kernel sections according to the Polymer section headers and sets up identity-mapped regions for the transition.

### Preparing BootInfo

The bootloader assembles a `BootInfo` structure (defined in the `interfaces` crate) containing everything the kernel needs to initialize:

- Physical memory map from UEFI
- Kernel entry point address
- Page table root (PML4 physical address)
- User program locations and sizes
- ACPI RSDP address
- Framebuffer information (if available)
- Physical memory offset for direct mapping

A known issue: the `BootInfo` setup logic is inlined directly into `efi_main` rather than factored into a separate function. Calling it as a function corrupts UEFI pool state due to an interaction with the `uefi` crate (version 0.37). This is a workaround, not a design choice.

### Exiting Boot Services

The bootloader calls `exit_boot_services()`, which is a one-way transition. After this call:

- UEFI memory allocation is no longer available
- UEFI console output (`ConOut`) stops working
- The firmware's page tables are still active but about to be replaced
- No Rust code that allocates or uses UEFI services can execute

All serial output after this point goes directly to COM1 (I/O port `0x3F8`).

### The CR3 Trampoline

Immediately after exiting boot services, the bootloader executes a **naked assembly trampoline** that performs the critical page table switch. This function:

1. Loads the new PML4 address into the CR3 register, activating the kernel's page tables
2. Jumps to the kernel entry point with the `BootInfo` pointer as an argument

The trampoline is written in inline assembly (`naked_asm!`) because no Rust code can safely execute between exiting boot services and switching CR3 -- the UEFI page tables may not map the same addresses as the kernel page tables, and any Rust-generated memory access could fault.

## Stage 3: Kernel Initialization

The kernel entry point in `catalyst/src/main.rs` receives the `BootInfo` structure and initializes subsystems in a fixed order:

1. **Serial** -- direct I/O to COM1 (`0x3F8`) for early debug output
2. **Memory** -- page frame allocator initialized from the UEFI memory map
3. **System limits** -- resource limits configured from boot info
4. **Paging** -- kernel page table management initialized with physical memory offset
5. **IPC** -- message queues and capability tables allocated
6. **RamFS** -- in-kernel RAM filesystem initialized
7. **Scheduler** -- process table and run queue set up
8. **Trace** -- runtime trace channel configured from boot flags (off by default)
9. **ACPI** -- MADT parsed for CPU topology discovery
10. **PCI** -- bus enumeration for device discovery
11. **Framebuffer** -- initialized if a graphical framebuffer is present in BootInfo
12. **Per-CPU data** -- BSP (bootstrap processor) per-CPU structures initialized with APIC ID
13. **Syscall infrastructure** -- GDT, TSS, and syscall/sysret MSRs configured
14. **IDT** -- Interrupt Descriptor Table loaded (must follow GDT setup)

The initialization order matters. The IDT must be loaded after the GDT because the syscall infrastructure creates the GDT. Memory must be initialized before anything that allocates. Serial must be first so that all subsequent stages can log.

## Stage 4: Loading User Programs

After kernel initialization, the `load_user_programs` function iterates over the user program entries in `BootInfo`. For each program:

1. A new process is created in the scheduler with Ring 3 (user) privilege
2. Per-process resource pools are initialized (file descriptors, VMAs, memory capabilities, I/O capabilities)
3. An initial capability is granted to the process
4. The Polymer binary is loaded via `loader::polymer::load_binary`, which parses the Polymer headers and maps the program sections into the process's address space

Each user process gets its own page tables (CR3), ensuring kernel memory isolation. The process's `console_pid` is inherited from the spawning context, enabling dual output: serial always, plus console IPC if a console server is registered.

## Stage 5: Entering the Scheduler

The final step is `start_first_process()`, which transfers control to the scheduler. This function never returns. It:

1. Selects the first ready process from the run queue
2. Loads the process's CR3 into the register
3. Restores the process's saved register state
4. Executes `sysretq` to drop from Ring 0 to Ring 3

From this point, the kernel only runs in response to syscalls, interrupts, or exceptions. The scheduler uses preemptive round-robin scheduling with timer interrupts driving context switches.

## Stage 6: User-Space Service Startup

User-space services (monomers) start as regular processes loaded from `.poly` binaries on the ESP. Key services include:

- **PolicyServer** -- enforces manifest-based mandatory access control. Registers itself via `register_service` and receives spawn notifications. New processes can be held in `HeldForPolicy` state until the PolicyServer approves them.
- **LoginService** -- manages session creation and authentication.
- **CredentialStore** -- secure credential storage for session management.
- **Console server** -- provides structured console I/O using typed IPC commands rather than VT100 escape sequences.

Services discover each other through the kernel's service registry (`register_service` / `lookup_service` subcommands of the `get_info` syscall). There is no service manager or init system in the traditional sense -- services register themselves and other processes find them by name.

## Debugging Boot Issues

If the system hangs during boot:

- **No serial output at all:** the bootloader's panic handler writes to COM1. If nothing appears, the UEFI firmware may not be loading the bootloader. Check that `synthos-boot.efi` is in the correct ESP path.
- **Bootloader output stops after "Exiting boot services":** the CR3 trampoline or kernel entry point is failing. Build with `--features debug-log` to get hardware setup details from the kernel.
- **Kernel initializes but no user processes run:** check that `.poly` user programs are present on the ESP and that `readelf -S` on the source ELF matches what `polymer-link` produces.

The full boot test runs in headless QEMU and expects exit code 33 (a specific value the kernel writes to indicate successful boot):

```bash
./scripts/test-catalyst-boot.sh --headless
```
