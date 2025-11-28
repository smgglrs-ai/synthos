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

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment)
    }
}
