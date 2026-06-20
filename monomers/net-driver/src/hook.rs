//! Datapath hooks — insertion points for verified packet processing
//!
//! Hooks accept Kani-proven fn(&mut [u8]) -> Verdict functions from libdatapath.

pub use libdatapath::Verdict;
pub use libdatapath::DatapathFn as DatapathHook;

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
