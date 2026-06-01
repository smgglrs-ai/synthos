use getrandom::Error;

#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(dest: *mut u8, len: usize) -> Result<(), Error> {
    let buf = unsafe { core::slice::from_raw_parts_mut(dest, len) };

    for chunk in buf.chunks_mut(8) {
        let val: u64;
        unsafe {
            core::arch::asm!(
                "2:",
                "rdrand {val}",
                "jnc 2b",
                val = out(reg) val,
                options(nostack),
            );
        }
        let bytes = val.to_le_bytes();
        for (i, &byte) in bytes.iter().enumerate() {
            if i < chunk.len() {
                chunk[i] = byte;
            }
        }
    }
    Ok(())
}
