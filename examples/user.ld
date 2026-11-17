/* User-space linker script - proper section separation */
OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)

SECTIONS {
    /* Base at 4MB to avoid kernel (kernel is at 0x200000) */
    . = 0x2000000;

    /* Code section */
    .text : ALIGN(4K) { *(.text .text.*) }

    /* Read-only data - on separate page from code */
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) }

    /* Dynamic linking (minimal) */
    .dynamic : ALIGN(8) { *(.dynamic) }
    .dynsym : ALIGN(8) { *(.dynsym) }
    .dynstr : ALIGN(8) { *(.dynstr) }
    .hash : ALIGN(8) { *(.hash) }
    .gnu.hash : ALIGN(8) { *(.gnu.hash) }

    /* Data sections */
    .data : ALIGN(4K) { *(.data .data.*) }
    .bss : ALIGN(4K) { *(.bss .bss.*) *(COMMON) }

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
        *(.comment)
    }
}
