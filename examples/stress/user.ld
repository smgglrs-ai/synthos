/* Linker script for SynthOS user programs
 * Base address: 0x800000000 (32GB)
 * Phase 7D: High address avoids huge page splitting issues
 * This avoids conflicts with kernel (0x200000-0x300000)
 */

ENTRY(_start)

SECTIONS
{
    . = 0x800000000;

    .rodata : ALIGN(4K) {
        *(.rodata .rodata.*)
    }

    .text : ALIGN(4K) {
        *(.text .text.*)
    }

    .data : ALIGN(4K) {
        *(.data .data.*)
    }

    .bss : ALIGN(4K) {
        *(.bss .bss.*)
        *(COMMON)
    }

    /DISCARD/ : {
        *(.comment)
        *(.gnu.hash)
        *(.eh_frame)
        *(.eh_frame_hdr)
    }
}
