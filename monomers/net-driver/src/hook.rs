//! Datapath hooks — insertion points for verified packet processing
//!
//! Future libdatapath crates will provide fn(&mut [u8]) -> Verdict functions
//! proven correct by Kani. For now, hooks are compiled-in and optional.

/// Verdict returned by a datapath hook
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Drop,
    Modified(u16),
}

/// Datapath hook function signature
pub type DatapathHook = fn(pkt: &mut [u8]) -> Verdict;

static mut RX_HOOK: Option<DatapathHook> = None;
static mut TX_HOOK: Option<DatapathHook> = None;

/// Packet counter (for testing)
static mut RX_COUNT: u64 = 0;
static mut TX_COUNT: u64 = 0;

pub fn set_rx_hook(hook: DatapathHook) {
    unsafe { RX_HOOK = Some(hook); }
}

pub fn set_tx_hook(hook: DatapathHook) {
    unsafe { TX_HOOK = Some(hook); }
}

pub fn run_rx_hook(pkt: &mut [u8]) -> Verdict {
    unsafe { RX_COUNT += 1; }
    match unsafe { RX_HOOK } {
        Some(hook) => hook(pkt),
        None => Verdict::Pass,
    }
}

pub fn run_tx_hook(pkt: &mut [u8]) -> Verdict {
    unsafe { TX_COUNT += 1; }
    match unsafe { TX_HOOK } {
        Some(hook) => hook(pkt),
        None => Verdict::Pass,
    }
}

pub fn rx_count() -> u64 {
    unsafe { RX_COUNT }
}

pub fn tx_count() -> u64 {
    unsafe { TX_COUNT }
}
