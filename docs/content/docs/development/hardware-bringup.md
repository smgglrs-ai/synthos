+++
title = "Real-Hardware Bring-Up"
description = "Booting SynthOS on physical machines (SYNTHOS-071, phase 0)"
date = 2026-11-06
weight = 30
+++

# Real-Hardware Bring-Up

Everything in the test suite runs under QEMU/OVMF. This page covers
booting SynthOS on real hardware — currently **phase 0: serial-only
boot**. The goal is to prove the kernel reaches the scheduler and
prints a hardware inventory on COM1.

## What works on real hardware

| Subsystem | Status on real HW | Notes |
|-----------|-------------------|-------|
| UEFI boot chain | ✅ expected to work | Standard removable-media path (`\EFI\BOOT\BOOTX64.EFI`) |
| GOP framebuffer | ✅ passthrough | Any UEFI video mode; compositor CPU pipeline works without a GPU driver |
| Serial console (COM1) | ✅ | All kernel diagnostics go to 0x3F8 |
| PCI enumeration | ✅ | Recursive bridge walk behind root ports (SYNTHOS-071) |
| NVMe (blk-driver) | ✅ driver is real-hardware | Needs testing on real SSDs |
| igb NIC | ✅ driver is real-hardware | PHY autonegotiation needs testing on real switches |
| ACPI/SMP | ✅ expected | Real firmware has more tables; watch for surprises |
| **Keyboard/mouse** | ❌ **virtio-input only** | Real machines need the xHCI/USB driver (phase 1). Until then the desktop is display-only. |
| **GPU (virtio-GPU)** | ❌ QEMU-only | Use the GOP framebuffer + CPU compositor instead |
| RDRAND entropy | ✅ | Present on all modern Intel/AMD |

**Phase 0 is serial-driven on purpose**: no input drivers are needed
to validate boot, memory, SMP, PCI, NVMe, and NIC bring-up.

## Building the boot image

```bash
./scripts/build-monomers.sh        # monomers + programs → .poly
./scripts/make-boot-usb.sh         # → synthos-boot.img
```

Write to a USB stick (destructive — double-check the device):

```bash
sudo dd if=synthos-boot.img of=/dev/sdX bs=4M status=progress conv=fsync
```

The image is a bare FAT32 filesystem (no partition table), so UEFI
finds it via the removable-media boot path on any x86-64 machine
with UEFI boot enabled and Secure Boot **disabled**.

## Serial console setup

Kernel diagnostics go to COM1 (0x3F8, 115200 8N1):

- **Desktop board**: connect a USB-TTL (3.3V!) adapter to the
  motherboard serial header. TX of the board → RX of the adapter.
- **Laptop/SBC-style**: a USB serial adapter on an external port
  works if the port is wired to COM1.
- Capture on the host: `screen /dev/ttyUSB0 115200` or
  `cat /dev/ttyUSB0 | tee bringup.log`.

**Ground the adapter and the machine together.** Floating serial
links produce garbage bytes that look like kernel bugs.

## Expected boot output

```
SynthOS Catalyst Microkernel v0.1.0
System limits: max_shm_pages=2048, max_frames_per_process=4096
RamFS: Initialized (max 128 files, 64KB max per file)
TypedPool: Testing...
POOL_OK
Scheduler: Initializing...
Scheduler initialized
ACPI: Parsing RSDP at ...
ACPI: Found N CPU(s)
PCI: Enumerating (bridge walk from bus 0)...
PCI: Found N devices
  0:0.0 vendor=... device=... class=...
  ...
PCI: bridge 0:x.y -> bus N        <- only on machines with root ports
Bring-up: cpus=N mem_free=... mem_used=... pci=N fb=WxH@32
Per-CPU: BSP initialized (APIC ID 0, ...)
SMP: Starting N-1 application processor(s)
...
Starting scheduler (M processes)
```

The **`Bring-up:` line is the phase-0 checkpoint** — it proves init
completed with a sane view of the hardware. If boot stalls later,
this line tells you exactly what the kernel saw.

## Troubleshooting matrix

| Symptom | Likely cause | Action |
|---------|--------------|--------|
| No serial output at all | COM1 not wired / wrong port | Verify with a loopback; check BIOS "serial port" enable |
| Garbage characters | Baud mismatch, missing ground | 115200 8N1, tie grounds |
| Bootloader banner, no kernel banner | Kernel load/Polyber verify failure | Was the kernel signed? (`make-boot-usb.sh` warns if unsigned) |
| Bootloader banner, kernel banner, then stall | Memory map or ACPI quirk | Note the last line; RSDP parse and memory init are before `PCI:` |
| `PCI: Found 0 devices` or far too few | Config mechanism disabled by firmware | Try another slot; check I/O port access settings |
| `Bring-up:` missing after `PCI:` | Stall in framebuffer or per-CPU init | fb=none in QEMU is normal (headless); on HW check GOP mode |
| APs don't start (`SMP: AP N not ready`) | Real SMI/SMM interference with the SIPI trampoline | Report — this is exactly the class of bug QEMU hides |
| Kernel panics after scheduler starts | Driver hits unexpected hardware | NVMe/igb init paths; capture the trace |

## Field-test log

Record every physical boot attempt in
`.lean/watches/YYYY-MM-DD-SYNTHOS-071.yml`:

- Machine model, CPU, firmware version
- Full serial log
- `Bring-up:` line values
- Which phase-0 criterion passed/failed

## Next phases

1. **Phase 1** — xHCI/USB keyboard driver (enables input on real HW)
2. **Phase 2** — GPU: GOP-only compositor mode, then native drivers
3. **Phase 3** — NIC/NVme on real network/storage topology
