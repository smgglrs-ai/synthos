/* SynthOS Catalyst Kernel Linker Script */
OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

SECTIONS
{
    /* Kernel virtual base: 2MB (0x200000)
     * - Avoids NULL guard pages (0-4KB)
     * - Avoids low memory (< 1MB)
     * - Safe for most architectures
     * Bootloader maps these virtual addresses to actual physical frames */
    . = 0x200000;

    .text : ALIGN(4K) { *(.text .text.*) }
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) }
    .data : ALIGN(4K) { *(.data .data.* .data.rel.ro .data.rel.ro.*) }

    /* Init array for coverage instrumentation (minicov) */
    .init_array : ALIGN(8) {
        __init_array_start = .;
        KEEP(*(.init_array))
        KEEP(*(SORT(.init_array.*)))
        __init_array_end = .;
    }

    /* BSS section - follows naturally after data sections
     * Note: Phase 4F fixed addresses are no longer needed - all statics
     * use const-initialized Mutex::new() which doesn't require relocations */
    .bss : ALIGN(4K) { *(.bss .bss.*) *(COMMON) }

    /* SYNTHOS-086 slice (c2b): CELL-IMAGE INFO — the entry ABI the
     * OLD kernel uses to learn the NEW image's AP entry address.
     * FIXED virtual address, page-aligned, clear of the kernel
     * image (< 6MB, the PT pool starts there), far above the user
     * region (USER_MAX_VADDR = 48MB), and below 1GB (the
     * bootloader maps kernel sections through PD0, whose index
     * space ends at 1GB — 0x6000_0000 from the design note would
     * exceed it). The old kernel finds this section in a staged
     * .poly's section table by this vaddr (loader/cell_image.rs).
     * Exists in BOTH builds; only the gen2 build's copy is ever
     * consumed (a staged image is always a gen2 build). */
    .cell_info 0x3F000000 : {
        KEEP(*(.cell_info))
        KEEP(*(.cell_info.*))
    }

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment)
    }
}
