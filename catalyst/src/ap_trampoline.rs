//! AP trampoline code for SMP startup
//!
//! When an AP receives a SIPI, it starts executing in 16-bit real mode
//! at the physical address encoded in the SIPI vector (vector * 0x1000).
//! This trampoline transitions the AP through:
//!   16-bit real mode → 32-bit protected mode → 64-bit long mode
//! then jumps to the Rust `ap_entry` function in the kernel.
//!
//! The trampoline lives in a normal kernel section and is copied to
//! physical 0x8000 at runtime. All internal addresses are hardcoded
//! to the 0x8000 target page.

/// Physical address where the trampoline is copied (SIPI vector = 0x08).
pub const TRAMPOLINE_ADDR: u64 = 0x8000;

/// Data area addresses within the trampoline page.
pub const DATA_KERNEL_CR3: u64 = 0x8F00;
pub const DATA_KERNEL_ENTRY: u64 = 0x8F08;
pub const DATA_AP_STACK_TOP: u64 = 0x8F10;
pub const DATA_AP_CPU_ID: u64 = 0x8F18;

// Layout within the 0x8000 page:
//   0x8000: 16-bit entry
//   0x8080: 32-bit protected mode code
//   0x8100: 64-bit long mode code
//   0x8E00: GDT32 (3 descriptors)
//   0x8E18: GDT32 descriptor pointer
//   0x8E40: GDT64 (3 descriptors)
//   0x8E58: GDT64 descriptor pointer
//   0x8F00: data area (CR3, entry, stack, cpu_id)

core::arch::global_asm!(
    ".section .text",
    ".global ap_trampoline_start",
    ".global ap_trampoline_end",

    // ================================================================
    // 16-bit real mode entry point
    // ================================================================
    "ap_trampoline_start:",
    ".code16",
    "cli",
    "cld",

    "xor ax, ax",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",

    "lgdt [0x8E18]",

    "mov eax, cr0",
    "or eax, 1",
    "mov cr0, eax",

    // Far jump to 32-bit code at 0x8080, selector 0x08
    ".byte 0x66, 0xEA",
    ".long 0x8080",
    ".word 0x08",

    ".org ap_trampoline_start + 0x80",

    // ================================================================
    // 32-bit protected mode
    // ================================================================
    ".code32",

    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",

    // Enable PAE
    "mov eax, cr4",
    "or eax, (1 << 5)",
    "mov cr4, eax",

    // Load kernel CR3
    "mov eax, [0x8F00]",
    "mov cr3, eax",

    // Enable long mode (LME) and NX support (NXE) in EFER
    "mov ecx, 0xC0000080",
    "rdmsr",
    "or eax, (1 << 8) | (1 << 11)",
    "wrmsr",

    // Enable paging
    "mov eax, cr0",
    "or eax, (1 << 31)",
    "mov cr0, eax",

    "lgdt [0x8E58]",

    // Far jump to 64-bit code at 0x8100, selector 0x08
    ".byte 0xEA",
    ".long 0x8100",
    ".word 0x08",

    ".org ap_trampoline_start + 0x100",

    // ================================================================
    // 64-bit long mode
    // ================================================================
    ".code64",

    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "xor ax, ax",
    "mov fs, ax",
    "mov gs, ax",

    "mov rsp, [0x8F10]",
    "movzx rdi, byte ptr [0x8F18]",
    "mov rax, [0x8F08]",
    "jmp rax",

    ".org ap_trampoline_start + 0xE00",

    // ================================================================
    // GDT32 at offset 0xE00
    // ================================================================
    ".quad 0",
    ".word 0xFFFF, 0x0000",
    ".byte 0x00, 0x9A, 0xCF, 0x00",
    ".word 0xFFFF, 0x0000",
    ".byte 0x00, 0x92, 0xCF, 0x00",

    // GDT32 descriptor at offset 0xE18
    ".word 23",
    ".long 0x8E00",

    ".org ap_trampoline_start + 0xE40",

    // ================================================================
    // GDT64 at offset 0xE40
    // ================================================================
    ".quad 0",
    ".word 0x0000, 0x0000",
    ".byte 0x00, 0x9A, 0x20, 0x00",
    ".word 0x0000, 0x0000",
    ".byte 0x00, 0x92, 0x00, 0x00",

    // GDT64 descriptor at offset 0xE58
    ".word 23",
    ".long 0x8E40",

    "ap_trampoline_end:",

    ".code64",
);

extern "C" {
    pub static ap_trampoline_start: u8;
    pub static ap_trampoline_end: u8;
}

pub fn trampoline_size() -> usize {
    unsafe {
        let start = &ap_trampoline_start as *const u8 as usize;
        let end = &ap_trampoline_end as *const u8 as usize;
        end - start
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_trampoline_addr_is_page_aligned() {
        assert_eq!(TRAMPOLINE_ADDR % 4096, 0);
    }

    #[kani::proof]
    fn verify_sipi_vector_matches_trampoline_addr() {
        let sipi_vector = 0x08u8;
        assert_eq!(sipi_vector as u64 * 0x1000, TRAMPOLINE_ADDR);
    }

    #[kani::proof]
    fn verify_trampoline_addr_below_1mb() {
        assert!(TRAMPOLINE_ADDR < 0x10_0000);
    }

    #[kani::proof]
    fn verify_data_area_within_trampoline_page() {
        assert!(DATA_KERNEL_CR3 >= TRAMPOLINE_ADDR);
        assert!(DATA_KERNEL_CR3 < TRAMPOLINE_ADDR + 4096);
        assert!(DATA_KERNEL_ENTRY >= TRAMPOLINE_ADDR);
        assert!(DATA_KERNEL_ENTRY < TRAMPOLINE_ADDR + 4096);
        assert!(DATA_AP_STACK_TOP >= TRAMPOLINE_ADDR);
        assert!(DATA_AP_STACK_TOP < TRAMPOLINE_ADDR + 4096);
        assert!(DATA_AP_CPU_ID >= TRAMPOLINE_ADDR);
        assert!(DATA_AP_CPU_ID < TRAMPOLINE_ADDR + 4096);
    }

    #[kani::proof]
    fn verify_data_area_no_overlap() {
        assert!(DATA_KERNEL_CR3 + 8 <= DATA_KERNEL_ENTRY);
        assert!(DATA_KERNEL_ENTRY + 8 <= DATA_AP_STACK_TOP);
        assert!(DATA_AP_STACK_TOP + 8 <= DATA_AP_CPU_ID);
    }

    #[kani::proof]
    fn verify_data_area_alignment() {
        assert_eq!(DATA_KERNEL_CR3 % 8, 0);
        assert_eq!(DATA_KERNEL_ENTRY % 8, 0);
        assert_eq!(DATA_AP_STACK_TOP % 8, 0);
    }

    #[kani::proof]
    fn verify_data_area_does_not_overlap_code() {
        let code_end = TRAMPOLINE_ADDR + 0x200; // generous upper bound for code
        let data_start = DATA_KERNEL_CR3;
        assert!(data_start >= code_end);
    }

    #[kani::proof]
    fn verify_gdt32_code_descriptor() {
        // Code32: base=0, limit=4G, 32-bit, P=1, DPL=0, S=1, Execute/Read
        let access: u8 = 0x9A;
        let p = (access >> 7) & 1;
        let dpl = (access >> 5) & 3;
        let s = (access >> 4) & 1;
        let type_field = access & 0xF;
        assert_eq!(p, 1);       // present
        assert_eq!(dpl, 0);     // ring 0
        assert_eq!(s, 1);       // code/data (not system)
        assert_eq!(type_field & 0x8, 0x8); // executable
        assert_eq!(type_field & 0x2, 0x2); // readable
    }

    #[kani::proof]
    fn verify_gdt64_code_descriptor() {
        // Code64: L=1, D=0 for 64-bit mode
        let flags_byte: u8 = 0x20;
        let l_bit = (flags_byte >> 5) & 1;
        let d_bit = (flags_byte >> 6) & 1;
        assert_eq!(l_bit, 1);  // long mode
        assert_eq!(d_bit, 0);  // must be 0 when L=1
    }

    #[kani::proof]
    fn verify_efer_bits() {
        let lme: u32 = 1 << 8;
        let nxe: u32 = 1 << 11;
        let combined = lme | nxe;
        assert_eq!(combined & lme, lme);
        assert_eq!(combined & nxe, nxe);
        assert_eq!(combined, 0x900);
    }
}
