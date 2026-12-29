//! Network driver monomer
//!
//! Discovers a NIC via PCI, initializes the appropriate hardware backend
//! (currently igb/82576), and serves network I/O over IPC as "net0".
//! Handles ARP, ICMP echo reply, and datapath hooks internally.

#![no_std]
#![no_main]

mod igb;
mod ip;
mod ring;
mod tcp;

use libdatapath::arp as dp_arp;
use libdatapath::config as dp_config;
use libdatapath::router::{Router, RouterAction};
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::{ipc, irq, memory, pci, print, process, services};
use ring::ClientRing;

const INTEL_VENDOR: u16 = 0x8086;
const IGB_82576_DEVICE: u16 = 0x10C9;

const NET_CMD_INFO: u8 = 1;
const NET_CMD_SEND: u8 = 2;
const NET_CMD_RECV: u8 = 3;
const NET_CMD_REGISTER: u8 = 4;
const NET_CMD_TX_READY: u8 = 5;
const NET_CMD_RX_POLL: u8 = 6;
const NET_CMD_IP_SEND: u8 = 7;
const NET_CMD_ARP_TABLE: u8 = 8;
const NET_CMD_UNREGISTER: u8 = 9;

// Control-plane commands (accepted only from the kernel PolicyServer).
const NET_CMD_ROUTE_ADD: u8 = dp_config::CMD_ROUTE_ADD;
const NET_CMD_ROUTE_DEL: u8 = dp_config::CMD_ROUTE_DEL;
const NET_CMD_NAPT_ADD: u8 = dp_config::CMD_NAPT_ADD;
const NET_CMD_NAPT_DEL: u8 = dp_config::CMD_NAPT_DEL;
const NET_CMD_NAT_ADD: u8 = dp_config::CMD_NAT_ADD;
const NET_CMD_NAT_DEL: u8 = dp_config::CMD_NAT_DEL;
const NET_CMD_VLAN_ADD: u8 = dp_config::CMD_VLAN_ADD;
const NET_CMD_VLAN_DEL: u8 = dp_config::CMD_VLAN_DEL;
const NET_CMD_REDIRECT_ADD: u8 = dp_config::CMD_REDIRECT_ADD;
const NET_CMD_REDIRECT_DEL: u8 = dp_config::CMD_REDIRECT_DEL;

/// Asynchronous "net0 is ready for configuration" notification sent to
/// the policy server after service registration.
const NET_EVENT_READY: u8 = 0xA1;

// TCP commands (routed to smoltcp)
const NET_CMD_TCP_LISTEN: u8 = 0x10;
const NET_CMD_TCP_ACCEPT: u8 = 0x11;
const NET_CMD_TCP_READ: u8 = 0x12;
const NET_CMD_TCP_WRITE: u8 = 0x13;
const NET_CMD_TCP_CLOSE: u8 = 0x14;
const NET_CMD_TCP_STATUS: u8 = 0x15;
const NET_CMD_TCP_RELISTEN: u8 = 0x16;
const NET_CMD_TCP_REGISTER_NOTIFY: u8 = 0x17;
const TCP_NOTIFY_DATA: u8 = 0xA0;

static mut TCP_NOTIFY_PIDS: [u64; 4] = [0; 4];

const CLIENT_RING_BASE: u64 = 0x214_0000;
const MAX_CLIENTS: usize = 4;

const OUR_IP: [u8; 4] = [10, 0, 2, 15];
/// The router's IPv6 address. Unspecified for now (:: — no IPv6 local
/// delivery or NDP replies) until the control wire grows an address
/// configuration op; transit forwarding works regardless.
const OUR_IP6: [u8; 16] = [0; 16];

/// Enable hardware checksum insertion on the transmit paths that have
/// a verified offload plan (the ICMP echo reply). Default OFF: the
/// verified software checksum stays authoritative until the 82576
/// legacy-descriptor semantics (css/cso + the insert-checksum command
/// bit) are validated on hardware. The equivalence layer guarantees
/// that flipping this on hands the NIC exactly the contract whose
/// fulfillment reproduces the software value bit for bit.
const ENABLE_TX_CHECKSUM_OFFLOAD: bool = false;

const MAX_IRQ_SOURCES: usize = 4;

fn self_test(nic: &mut igb::IgbNic, router: &mut Router) {
    print::str(b"[NET] Self-test: ARP for 10.0.2.2\n");

    let mac = *nic.mac();
    let mut frame = [0u8; 64];
    let gw_ip = [10, 0, 2, 2];
    let len = dp_arp::build_request(&mac, &OUR_IP, &gw_ip, &mut frame).unwrap_or(0);

    match nic.send(&frame[..len]) {
        Ok(()) => {}
        Err(()) => {
            print::str(b"[NET] FAIL: ARP send\n");
            return;
        }
    }
    nic.wait_tx_done(0);

    let mut reply_buf = [0u8; 128];
    for _ in 0..500 {
        if let Some(pkt_len) = nic.recv(&mut reply_buf) {
            if let Some(arp) = dp_arp::parse(&reply_buf[..pkt_len]) {
                router.arp.learn(arp.sender_ip, arp.sender_mac);
                if arp.opcode == dp_arp::ARP_OPCODE_REPLY && arp.sender_ip == gw_ip {
                    print::str(b"[NET] Self-test PASSED\n");
                    return;
                }
            }
        }
        process::yield_now();
    }
    print::str(b"[NET] Self-test FAILED: no ARP reply\n");
}

/// Read the x86 timestamp counter (two 32-bit halves).
#[inline]
fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi) };
    ((hi as u64) << 32) | lo as u64
}

/// Benchmark the verified router core on a synthetic transit frame.
///
/// The numbers are SynthOS-VM-relative: under QEMU the TSC is
/// virtualization-derived, so this measures the emulated dataplane,
/// not bare-metal cycles. It is the profiling baseline the grout
/// evaluation said should gate the performance options (burst API,
/// multi-queue, offload) — and the calibration makes the packet rate
/// honest wall-clock even in the VM.
fn benchmark_router(router: &mut Router) {
    // Calibrate the TSC against one ~100ms scheduler tick.
    let t0 = rdtsc();
    process::sleep(1);
    let t1 = rdtsc();
    let ticks_per_sec = (t1 - t0).saturating_mul(10);

    // A default route and a compact transit frame (Ethernet + IPv4
    // header + the 8 L4 bytes conntrack reads).
    let _ = router.fib.add_route(libdatapath::fib::Route {
        network: [0, 0, 0, 0],
        prefix_len: 0,
        next_hop: [10, 0, 2, 2],
        port: 0,
        vrf: 0,
    });
    let mut buf = [0u8; 128];
    buf[12] = 0x08;
    buf[13] = 0x00;
    buf[14] = 0x45;
    buf[16] = 0x00;
    buf[17] = 28;
    buf[22] = 64;
    buf[23] = 6;
    buf[26..30].copy_from_slice(&[192, 168, 1, 10]);
    buf[30..34].copy_from_slice(&[8, 8, 8, 8]);
    buf[34] = 0xC0;
    buf[35] = 0x01;
    buf[36] = 0x00;
    buf[37] = 0x50;
    let c = libdatapath::ipv4::checksum(&buf[14..34]);
    buf[24] = (c >> 8) as u8;
    buf[25] = c as u8;

    const N: u64 = 10_000;
    let t0 = rdtsc();
    let mut i: u64 = 0;
    while i < N {
        // Reset the TTL so every iteration exercises the transit path
        // rather than decaying into the ICMP-error path.
        buf[22] = 64;
        let _ = router.process_frame_in_vrf(&mut buf, 42, 0, 0);
        i += 1;
    }
    let t1 = rdtsc();
    let dt = t1 - t0;

    let ticks_per_pkt = dt / N;
    let pps = if ticks_per_pkt > 0 {
        ticks_per_sec / ticks_per_pkt
    } else {
        0
    };
    print::str(b"[NET] BENCH router core: ");
    print::u64(ticks_per_pkt);
    print::str(b" tsc/pkt, ~");
    print::u64(pps);
    print::str(b" pkt/s (QEMU-emulated, transit path)\n");

    router.fib.remove_route(&[0, 0, 0, 0], 0, 0);
}

/// Validate the TX checksum-offload descriptor semantics against the
/// emulated NIC: build an ICMP echo reply in software (the reference
/// checksum), zero it, transmit with `send_with_checksum`, and print
/// the software value. The bench script captures the frame on the
/// QEMU wire (`filter-dump`) and checks that the NIC-inserted
/// checksum matches — if the emulator does not implement insertion,
/// the capture shows a zero checksum and the production flag stays
/// off.
fn validate_tx_offload(nic: &mut igb::IgbNic) {
    // An ICMP echo request addressed to us: Ethernet + IPv4 + 8-byte
    // ICMP echo.
    let mut frame = [0u8; 2048];
    frame[12] = 0x08;
    frame[13] = 0x00;
    frame[14] = 0x45;
    frame[16] = 0x00;
    frame[17] = 28;
    frame[22] = 64;
    frame[23] = 1;
    frame[26..30].copy_from_slice(&[10, 0, 2, 2]);
    frame[30..34].copy_from_slice(&OUR_IP);
    frame[34] = 8; // echo request
    frame[38] = 0x12;
    frame[39] = 0x34;
    frame[40] = 0x00;
    frame[41] = 0x01;
    let c = libdatapath::ipv4::checksum(&frame[14..34]);
    frame[24] = (c >> 8) as u8;
    frame[25] = c as u8;

    let reply_len = ip::build_icmp_echo_reply(&mut frame, 42);
    if reply_len == 0 {
        print::str(b"[NET] OFFLOAD FAIL: reply build\n");
        return;
    }
    print::str(b"[NET] OFFLOAD software ICMP checksum bytes: ");
    print::u64(frame[36] as u64);
    print::str(b" ");
    print::u64(frame[37] as u64);
    print::str(b" (decimal)\n");

    // Zero the checksum and let the NIC insert it: the plan is
    // css=34 (ICMP message start), cso=36 (checksum field) — the
    // Kani-proven contract.
    frame[36] = 0;
    frame[37] = 0;
    let idx = nic.tx_tail_index();
    match nic.send_with_checksum(&frame[..reply_len], 34, 36) {
        Ok(()) => {
            nic.wait_tx_done(idx);
            print::str(b"[NET] OFFLOAD frame transmitted; check the capture\n");
        }
        Err(()) => print::str(b"[NET] OFFLOAD FAIL: send\n"),
    }
}

/// Multi-queue RSS steering validation (SYNTHOS-079 slice 1).
///
/// Sends 16 ICMP echo requests to the virtual gateway (10.0.2.2),
/// each from a different spoofed source address (10.0.2.100+i) so
/// the reply tuples differ. The replies are IPv4 frames, so the NIC
/// hashes them (Toeplitz over the addresses) and steers each through
/// RETA across the queues. Prints the per-queue distribution and a
/// sample hash; PASS requires replies on at least two distinct
/// queues and a non-zero observed hash (the degenerate zero-key case
/// pins everything to bucket 0).
///
/// Emulator-relative by design: this validates the register-level
/// steering contract (MRQC/RETA/RSSRK/writeback hash) against QEMU's
/// 82576 model. Non-IP traffic (the ARP self-test) is not classified
/// and always lands on queue 0 — that is the contract, not a failure.
/// Apply a configuration op to every router instance — the control
/// plane's single-writer fan-out (SYNTHOS-079 slice 3). One op from
/// the policy server lands on every per-queue instance atomically
/// with respect to the IPC handler: no instance observes a partial
/// configuration. Copies are equal-capacity, so a TableFull failure
/// happens on the first instance and is representative.
fn apply_all(
    routers: &mut [Router],
    op: dp_config::ConfigOp,
) -> Result<(), dp_config::ConfigError> {
    let mut result = Ok(());
    for router in routers.iter_mut() {
        let r = router.apply_config(op);
        if result.is_ok() {
            result = r;
        }
    }
    result
}

/// Redirect-verdict self-test (SYNTHOS-079 slice 2) — deterministic,
/// in the style of the router benchmark rather than the slirp
/// exchange: install a rule through the control plane, then push
/// synthetic transit frames with controlled receive hashes through
/// the router and check the verdicts.
///
/// A rule matching hash class `(hash & 0x0F) == 0x05` in VRF 0 must
/// cross-connect exactly those frames (Redirect action, frame
/// byte-for-byte unchanged, redirected counter incremented) while
/// every other class continues through the pipeline (Transmit with a
/// decremented TTL). Sixty-four controlled hashes cover four full
/// class periods; the expected split is 4 redirected / 60 forwarded.
fn redirect_self_test(router: &mut Router) {
    print::str(b"[NET] REDIRECT self-test: hash-class steering\n");

    let rule = dp_config::ConfigOp::RedirectAdd(libdatapath::redirect::RedirectRule {
        mask: 0x0F,
        value: 0x05,
        port: 0,
        queue: 7,
        vrf: 0,
    });
    if router.apply_config(rule) != Ok(()) {
        print::str(b"[NET] REDIRECT self-test FAIL: rule install\n");
        return;
    }

    // A default route so non-redirected classes forward (the same
    // frame the benchmark uses).
    let _ = router.fib.add_route(libdatapath::fib::Route {
        network: [0, 0, 0, 0],
        prefix_len: 0,
        next_hop: [10, 0, 2, 2],
        port: 0,
        vrf: 0,
    });

    let mut redirected = 0usize;
    let mut forwarded = 0usize;
    let mut frame_ok = true;
    for h in 0..64u32 {
        let mut frame = [0u8; 128];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 28;
        frame[22] = 64;
        frame[23] = 6;
        frame[26..30].copy_from_slice(&[192, 168, 1, 10]);
        frame[30..34].copy_from_slice(&[8, 8, 8, 8]);
        frame[34] = 0xC0;
        frame[35] = 0x01;
        frame[36] = 0x00;
        frame[37] = 0x50;
        let c = libdatapath::ipv4::checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;

        let action = router.process_frame_in_vrf_with_hash(&mut frame, 42, 0, 0, h);
        if h & 0x0F == 0x05 {
            if action != (RouterAction::Redirect { port: 0, queue: 7 }) {
                redirected = usize::MAX;
                break;
            }
            // Cross-connect: byte-for-byte unchanged, TTL intact.
            if frame[22] != 64 {
                frame_ok = false;
            }
            redirected += 1;
        } else {
            if action != (RouterAction::Transmit { port: 0 }) {
                forwarded = usize::MAX;
                break;
            }
            if frame[22] != 63 {
                frame_ok = false;
            }
            forwarded += 1;
        }
    }

    // Clean up: remove the rule and the route so the service loop
    // starts from the policy server's view of the world.
    let _ = router.apply_config(dp_config::ConfigOp::RedirectDel {
        mask: 0x0F,
        value: 0x05,
        vrf: 0,
    });
    router.fib.remove_route(&[0, 0, 0, 0], 0, 0);

    print::str(b"[NET] REDIRECT verdicts: ");
    print::u64(redirected as u64);
    print::str(b" redirected, ");
    print::u64(forwarded as u64);
    print::str(b" forwarded\n");

    if redirected == 4 && forwarded == 60 && frame_ok && router.counters.redirected == 4 {
        print::str(b"[NET] REDIRECT self-test PASSED\n");
    } else {
        print::str(b"[NET] REDIRECT self-test FAILED\n");
    }
}

/// Shard self-test (SYNTHOS-079 slice 3): propagation and per-instance
/// independence of the per-queue router instances.
///
/// (1) Propagation: a redirect rule installed through the control
/// plane's fan-out must steer the same hash class on EVERY instance —
/// a flow's verdict may not depend on which queue (core) received it.
/// (2) Independence: a transit frame processed by instance 0 creates
/// conntrack state there and nowhere else — the shards share nothing;
/// a flow's *state* belongs to the core that first saw it (the XDP
/// per-CPU map discipline).
fn shard_self_test(routers: &mut [Router]) {
    print::str(b"[NET] SHARD self-test: propagation + per-instance state\n");

    // (1) Propagation: install via the fan-out, expect the verdict on
    // every instance.
    let rule = dp_config::ConfigOp::RedirectAdd(libdatapath::redirect::RedirectRule {
        mask: 0x0F,
        value: 0x05,
        port: 0,
        queue: 0,
        vrf: 0,
    });
    if apply_all(routers, rule) != Ok(()) {
        print::str(b"[NET] SHARD self-test FAIL: rule install\n");
        return;
    }
    let mut agreeing = 0usize;
    for router in routers.iter_mut() {
        let mut frame = make_transit_frame();
        let action = router.process_frame_in_vrf_with_hash(&mut frame, 42, 0, 0, 0x15);
        if action == (RouterAction::Redirect { port: 0, queue: 0 }) {
            agreeing += 1;
        }
    }
    let _ = apply_all(
        routers,
        dp_config::ConfigOp::RedirectDel {
            mask: 0x0F,
            value: 0x05,
            vrf: 0,
        },
    );

    // (2) Independence: forward one flow through instance 0 only.
    let _ = apply_all(
        routers,
        dp_config::ConfigOp::RouteAdd(libdatapath::fib::Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: [10, 0, 2, 2],
            port: 0,
            vrf: 0,
        }),
    );
    let mut frame = make_transit_frame();
    let action = routers[0].process_frame_in_vrf_with_hash(&mut frame, 42, 0, 0, 0x16);
    let tracked_here = match libdatapath::conntrack::extract_flow_key(&frame[..42]) {
        Some(key) => {
            routers[0].conntrack.lookup(&key).is_some()
                && routers
                    .iter()
                    .skip(1)
                    .all(|r| r.conntrack.lookup(&key).is_none())
        }
        None => false,
    };
    let forwarded = action == RouterAction::Transmit { port: 0 };

    // Clean up so the service loop starts from the policy server's
    // view of the world.
    let _ = apply_all(
        routers,
        dp_config::ConfigOp::RouteDel {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            vrf: 0,
        },
    );

    print::str(b"[NET] SHARD verdicts: ");
    print::u64(agreeing as u64);
    print::str(b"/");
    print::u64(routers.len() as u64);
    print::str(b" instances agree, forwarded=");
    print::u64(forwarded as u64);
    print::str(b", state isolated=");
    print::u64(tracked_here as u64);
    print::str(b"\n");

    if agreeing == routers.len() && forwarded && tracked_here {
        print::str(b"[NET] SHARD self-test PASSED\n");
    } else {
        print::str(b"[NET] SHARD self-test FAILED\n");
    }
}

/// A compact valid IPv4 transit frame (Ethernet + header + the 8 L4
/// bytes conntrack reads), the same shape the benchmark uses.
fn make_transit_frame() -> [u8; 128] {
    let mut frame = [0u8; 128];
    frame[12] = 0x08;
    frame[13] = 0x00;
    frame[14] = 0x45;
    frame[16] = 0x00;
    frame[17] = 28;
    frame[22] = 64;
    frame[23] = 6;
    frame[26..30].copy_from_slice(&[192, 168, 1, 10]);
    frame[30..34].copy_from_slice(&[8, 8, 8, 8]);
    frame[34] = 0xC0;
    frame[35] = 0x01;
    frame[36] = 0x00;
    frame[37] = 0x50;
    let c = libdatapath::ipv4::checksum(&frame[14..34]);
    frame[24] = (c >> 8) as u8;
    frame[25] = c as u8;
    frame
}

/// Slice-4 benchmarks (SYNTHOS-079): the sharded dataplane against
/// the single-core baseline, and the redirect fast path against the
/// full transit pipeline.
///
/// (1) Per-instance transit: the shared-nothing instances must not
///     interfere — each performs like the single-instance baseline
///     (f00f9d4: ~4000 tsc/pkt under TCG, wide run-to-run noise).
/// (2) The redirect fast path: a hash-matched frame cross-connects
///     before VLAN classification, conntrack, FIB, and the forwarding
///     rewrite — the XDP-style early-exit the multi-core fabric
///     builds on. Expected substantially cheaper than transit.
///
/// QEMU-emulated and calibrated against a scheduler tick, like
/// `benchmark_router`: the numbers are emulator-relative and the
/// honest absolute comparison waits for real hardware (SYNTHOS-071);
/// what they establish now is the *ratio* structure (no sharding
/// regression; redirect cheaper than transit).
/// Propagate learned neighbor state from the learning instance to the
/// others (SYNTHOS-079 slice 3). ARP is non-IP traffic, unclassified
/// by RSS, so it always lands on queue 0 — every learn happens on
/// instance 0. Forwarding on the other shards needs the resolved
/// MACs, so learned entries fan out like control-plane state: the
/// learning instance is the (data-plane) single writer, the copies
/// only ever receive.
fn propagate_arp(from: &Router, others: &mut [Router]) {
    for (ip, mac) in from.arp.entries() {
        for router in others.iter_mut() {
            router.arp.learn(ip, mac);
        }
    }
}

fn benchmark_sharded(routers: &mut [Router]) {
    // Calibrate the TSC against one ~100ms scheduler tick.
    let t0 = rdtsc();
    process::sleep(1);
    let t1 = rdtsc();
    let ticks_per_sec = (t1 - t0).saturating_mul(10);

    let _ = apply_all(
        routers,
        dp_config::ConfigOp::RouteAdd(libdatapath::fib::Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: [10, 0, 2, 2],
            port: 0,
            vrf: 0,
        }),
    );

    const N: u64 = 10_000;

    // (1) Transit per instance. Hash 0x10 matches no rule we install.
    let mut transit_tsc = [0u64; 8];
    for (i, router) in routers.iter_mut().enumerate() {
        let mut buf = make_transit_frame();
        buf[22] = 64;
        let expect = router.process_frame_in_vrf_with_hash(&mut buf, 42, 0, 0, 0x10);
        if expect != (RouterAction::Transmit { port: 0 }) {
            print::str(b"[NET] BENCH FAIL: shard transit setup, action=");
            print::u64(match expect {
                RouterAction::Drop => 0,
                RouterAction::Local => 1,
                RouterAction::Transmit { .. } => 2,
                RouterAction::ArpRequest { .. } => 3,
                RouterAction::ArpReply { .. } => 4,
                RouterAction::NdpRequest { .. } => 5,
                RouterAction::NdpReply { .. } => 6,
                RouterAction::IcmpError { .. } => 7,
                RouterAction::Icmpv6Error { .. } => 8,
                RouterAction::Redirect { .. } => 9,
            });
            print::str(b", arp entries=");
            print::u64(router.arp.entries().count() as u64);
            print::str(b", routes=");
            print::u64(router.fib.route_count() as u64);
            print::str(b"\n");
            return;
        }
        let t0 = rdtsc();
        let mut n = 0u64;
        while n < N {
            buf[22] = 64;
            let _ = router.process_frame_in_vrf_with_hash(&mut buf, 42, 0, 0, 0x10);
            n += 1;
        }
        let dt = rdtsc() - t0;
        let per = dt / N;
        transit_tsc[i] = per;
        print::str(b"[NET] BENCH shard");
        print::u64(i as u64);
        print::str(b" transit: ");
        print::u64(per);
        print::str(b" tsc/pkt, ~");
        print::u64(if per > 0 { ticks_per_sec / per } else { 0 });
        print::str(b" pkt/s\n");
    }

    // (2) The redirect fast path on the same instances. A rule
    // matching (hash & 0x0F) == 0x06; hash 0x16 steers.
    let _ = apply_all(
        routers,
        dp_config::ConfigOp::RedirectAdd(libdatapath::redirect::RedirectRule {
            mask: 0x0F,
            value: 0x06,
            port: 0,
            queue: 0,
            vrf: 0,
        }),
    );
    let mut buf = make_transit_frame();
    let expect = routers[0].process_frame_in_vrf_with_hash(&mut buf, 42, 0, 0, 0x16);
    if expect != (RouterAction::Redirect { port: 0, queue: 0 }) {
        print::str(b"[NET] BENCH FAIL: redirect setup\n");
        return;
    }
    let t0 = rdtsc();
    let mut n = 0u64;
    while n < N {
        let _ = routers[0].process_frame_in_vrf_with_hash(&mut buf, 42, 0, 0, 0x16);
        n += 1;
    }
    let dt = rdtsc() - t0;
    let redirect_per = dt / N;
    let _ = apply_all(
        routers,
        dp_config::ConfigOp::RedirectDel {
            mask: 0x0F,
            value: 0x06,
            vrf: 0,
        },
    );
    print::str(b"[NET] BENCH redirect fast path: ");
    print::u64(redirect_per);
    print::str(b" tsc/pkt, ~");
    print::u64(if redirect_per > 0 {
        ticks_per_sec / redirect_per
    } else {
        0
    });
    print::str(b" pkt/s\n");

    let _ = apply_all(
        routers,
        dp_config::ConfigOp::RouteDel {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            vrf: 0,
        },
    );

    // The comparison line: the fast path's cost relative to transit.
    if transit_tsc[0] > 0 && redirect_per > 0 {
        let ratio_x10 = (transit_tsc[0] * 10) / redirect_per;
        print::str(b"[NET] BENCH transit/redirect cost ratio: ");
        print::u64(ratio_x10 / 10);
        print::str(b".");
        print::u64(ratio_x10 % 10);
        print::str(b"x\n");
    }
}

fn multiqueue_self_test(nic: &mut igb::IgbNic, router: &Router) {
    print::str(b"[NET] MQ self-test: RSS steering across ");
    print::u64(igb::NUM_RX_QUEUES as u64);
    print::str(b" queues\n");

    let gw_ip = [10u8, 0, 2, 2];
    let gw_mac = match router.arp.lookup(&gw_ip) {
        Some(mac) => mac,
        None => {
            print::str(b"[NET] MQ self-test SKIPPED: no gateway MAC (ARP self-test failed)\n");
            return;
        }
    };

    let our_mac = *nic.mac();
    const FLOWS: usize = 16;
    let mut frame = [0u8; 64];
    let mut counts = [0usize; 8];
    let mut hashes_seen = 0u32;
    let mut nonzero_hash = false;
    let mut total = 0usize;
    for i in 0..FLOWS {
        let src_ip = [10, 0, 2, (100 + i) as u8];
        // Teach the virtual gateway the MAC for this source address
        // first: slirp only routes replies to IPs it can resolve, and
        // it learns guest IP->MAC pairs from ARP request senders.
        if let Some(arp_len) = dp_arp::build_request(&our_mac, &src_ip, &gw_ip, &mut frame) {
            nic.send(&frame[..arp_len]).ok();
        }
        for _ in 0..20 {
            process::yield_now();
            total += drain_mq_replies_into(nic, &mut counts, &mut hashes_seen, &mut nonzero_hash);
        }

        frame[..6].copy_from_slice(&gw_mac);
        frame[6..12].copy_from_slice(&our_mac);
        frame[12] = 0x08;
        frame[13] = 0x00;
        ip::build_ipv4_header(&mut frame, &src_ip, &gw_ip, 1, 8);
        // ICMP echo request: type 8, code 0, checksum, id, seq
        frame[34] = 8;
        frame[35] = 0;
        frame[36] = 0;
        frame[37] = 0;
        frame[38] = i as u8;
        frame[39] = 0x01;
        let c = libdatapath::ipv4::checksum(&frame[34..42]);
        frame[36] = (c >> 8) as u8;
        frame[37] = c as u8;
        if nic.send(&frame[..42]).is_err() {
            print::str(b"[NET] MQ self-test FAIL: send\n");
            return;
        }
        // Pace slightly so the 8-deep rings are not overrun before we
        // drain (the replies arrive while we poll below).
        for _ in 0..50 {
            process::yield_now();
            total += drain_mq_replies_into(nic, &mut counts, &mut hashes_seen, &mut nonzero_hash);
        }
    }

    // Top up: collect for a bounded window (same discipline as the
    // ARP self-test: poll + yield).
    for _ in 0..500 {
        let got = drain_mq_replies_into(nic, &mut counts, &mut hashes_seen, &mut nonzero_hash);
        total += got;
        if total >= FLOWS {
            break;
        }
        process::yield_now();
    }

    print::str(b"[NET] MQ replies: total ");
    print::u64(total as u64);
    let mut used = 0;
    for q in 0..igb::NUM_RX_QUEUES {
        if counts[q] > 0 {
            used += 1;
        }
    }
    for q in 0..igb::NUM_RX_QUEUES {
        print::str(b" | q");
        print::u64(q as u64);
        print::str(b": ");
        print::u64(counts[q] as u64);
    }
    print::str(b"\n");
    print::str(b"[NET] MQ hash sample: 0x");
    print_hex32(hashes_seen);
    print::str(b"\n");

    if total >= 4 && used >= 2 {
        print::str(b"[NET] MQ self-test PASSED (spread across ");
        print::u64(used as u64);
        print::str(b" queues)\n");
    } else if total >= 4 && igb::NUM_RX_QUEUES == 1 {
        print::str(b"[NET] MQ self-test PASSED (single queue)\n");
    } else if total >= 4 {
        print::str(b"[NET] MQ self-test FAILED: no spread (all traffic on one queue)\n");
    } else {
        print::str(b"[NET] MQ self-test FAILED: only ");
        print::u64(total as u64);
        print::str(b" replies (gateway did not answer the spoofed sources?)\n");
    }
    if total > 0 && !nonzero_hash {
        print::str(b"[NET] MQ WARNING: all hashes zero - RSS not classifying\n");
    }
}

/// Drain pending replies, tallying per-queue counts. Returns the
/// number of frames consumed; records a sample hash and whether any
/// non-zero hash was observed.
fn drain_mq_replies_into(
    nic: &mut igb::IgbNic,
    counts: &mut [usize; 8],
    sample: &mut u32,
    any_nonzero: &mut bool,
) -> usize {
    let mut buf = [0u8; 128];
    let mut n = 0;
    while let Some((_len, hash, queue)) = nic.recv_any(&mut buf) {
        if queue < 8 {
            counts[queue] += 1;
        }
        if hash != 0 {
            *any_nonzero = true;
            *sample = hash;
        }
        n += 1;
    }
    n
}

fn print_hex32(v: u32) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut digits = [0u8; 8];
    let mut x = v;
    for i in (0..8).rev() {
        digits[i] = HEX[(x & 0xF) as usize];
        x >>= 4;
    }
    process::debug_print(&digits).ok();
}

fn find_client(clients: &[ClientRing; MAX_CLIENTS], pid: u64) -> Option<usize> {
    clients.iter().position(|c| c.active && c.pid == pid)
}

fn allocate_client(clients: &[ClientRing; MAX_CLIENTS]) -> Option<usize> {
    clients.iter().position(|c| !c.active)
}

/// True only for the kernel-registered PolicyServer.
///
/// The identity is read from the kernel (`INFO_GET_POLICY_SERVER_PID`),
/// not from the service registry: registration is first-come, while the
/// kernel value is set by a privileged syscall and cleared on exit. A
/// missing policy server denies every control command.
fn is_control_authority(pid: u64) -> bool {
    libsynthos::policy::is_server(libsynthos::ProcessId::new(pid))
}

/// Process a received frame through the verified router, then handle
/// local delivery (TCP stack, ICMP echo, clients).
///
/// The router (libdatapath) owns forwarding: ARP, FIB lookup, TTL,
/// NAT, next-hop rewrite, ICMP errors. It returns a RouterAction; this
/// driver executes the I/O the verified core decided on.
fn process_rx_frame(
    frame: &mut [u8],
    frame_len: usize,
    nic: &mut igb::IgbNic,
    router: &mut Router,
    clients: &[ClientRing; MAX_CLIENTS],
    pending_rx: &mut [u8],
    pending_rx_len: &mut usize,
    tcp_stack: &mut tcp::TcpStack,
    rx_hash: u32,
) {
    // Pass the whole receive buffer so egress can insert a VLAN tag;
    // `frame_len` stays the logical length of the received frame.
    // The NIC's RSS hash rides in the metadata (SYNTHOS-079: hardware
    // classification consumed as data, not re-derived by parsing).
    let action = router.process_frame_in_vrf_with_hash(frame, frame_len as u16, 0, 0, rx_hash);
    // Ingress untagging may have shortened the frame; everything below
    // works on the router's logical view of it.
    let frame_len = router.frame_len() as usize;

    match action {
        RouterAction::Drop => return,
        RouterAction::Transmit { .. } => {
            // Frame was rewritten for forwarding (TTL, NAT, next-hop MAC,
            // egress VLAN tag)
            nic.send(&frame[..frame_len]).ok();
            return;
        }
        RouterAction::ArpRequest { len } => {
            nic.send(&router.out_buffer()[..len as usize]).ok();
            return;
        }
        RouterAction::ArpReply { len } => {
            nic.send(&router.out_buffer()[..len as usize]).ok();
            // Fall through to local delivery so the TCP stack and
            // clients still see the original request frame
        }
        RouterAction::NdpRequest { len } => {
            nic.send(&router.out_buffer()[..len as usize]).ok();
            return;
        }
        RouterAction::NdpReply { len } => {
            nic.send(&router.out_buffer()[..len as usize]).ok();
            return;
        }
        RouterAction::IcmpError { len } => {
            nic.send(&router.out_buffer()[..len as usize]).ok();
            return;
        }
        RouterAction::Icmpv6Error { len } => {
            nic.send(&router.out_buffer()[..len as usize]).ok();
            return;
        }
        RouterAction::Redirect { port, queue: _ } => {
            // Cross-connect: the frame is unchanged (a redirect rule
            // matched its hash class before the pipeline ran). The
            // queue target is the multi-core fabric's (SYNTHOS-079
            // slice 3); the single-instance driver transmits out the
            // port — port 0 here, the only NIC.
            let _ = port;
            nic.send(&frame[..frame_len]).ok();
            return;
        }
        RouterAction::Local => {}
    }

    if frame_len < 14 {
        return;
    }

    let ethertype = ((frame[12] as u16) << 8) | frame[13] as u16;

    match ethertype {
        0x0806 => {
            // ARP — feed to smoltcp (for TCP connections) and clients
            tcp_stack.rx_frame(&frame[..frame_len]);
            if let Some(tx_frame) = tcp_stack.poll(0) {
                nic.send(tx_frame).ok();
            }
            deliver_to_client(&frame[..frame_len], clients, pending_rx, pending_rx_len);
        }
        0x0800 => {
            // IPv4 addressed to us (router classified it Local)
            if let Some((_, dst_ip, proto, payload_off, _)) = ip::parse_ipv4(&frame[..frame_len]) {
                if dst_ip == OUR_IP && proto == 6 {
                    // TCP → route to smoltcp
                    tcp_stack.rx_frame(&frame[..frame_len]);
                    for _ in 0..8 {
                        match tcp_stack.poll(0) {
                            Some(tx_frame) => {
                                nic.send(tx_frame).ok();
                            }
                            None => break,
                        }
                    }
                    return;
                }
                if dst_ip == OUR_IP && proto == 1 && ip::is_icmp_echo_request(frame, payload_off) {
                    let mut reply = [0u8; 2048];
                    reply[..frame_len].copy_from_slice(&frame[..frame_len]);
                    let reply_len = ip::build_icmp_echo_reply(&mut reply, frame_len);
                    if reply_len > 0 {
                        print::str(b"[NET] ICMP echo reply\n");
                        if ENABLE_TX_CHECKSUM_OFFLOAD {
                            // Hardware inserts the ICMP checksum: zero
                            // it and hand the NIC the verified plan
                            // (region from the ICMP message start to
                            // the packet end — the legacy-descriptor
                            // discipline — insert at message+2). The
                            // plan's equivalence to the software
                            // checksum is Kani-proven in
                            // libdatapath::checksum_offload.
                            reply[36] = 0;
                            reply[37] = 0;
                            let plan = libdatapath::checksum_offload::plan_icmp(34, reply_len - 34)
                                .unwrap();
                            nic.send_with_checksum(
                                &reply[..reply_len],
                                plan.css as u8,
                                plan.cso as u8,
                            )
                            .ok();
                        } else {
                            nic.send(&reply[..reply_len]).ok();
                        }
                    }
                    return;
                }
            }
            deliver_to_client(&frame[..frame_len], clients, pending_rx, pending_rx_len);
        }
        _ => {
            deliver_to_client(&frame[..frame_len], clients, pending_rx, pending_rx_len);
        }
    }
}

fn deliver_to_client(
    data: &[u8],
    clients: &[ClientRing; MAX_CLIENTS],
    pending_rx: &mut [u8],
    pending_rx_len: &mut usize,
) {
    // Deliver to all registered clients (broadcast)
    let mut delivered = false;
    for client in clients {
        if client.active {
            client.write_rx_data(data);
            client.set_rx_ready(1);
            delivered = true;
        }
    }
    if !delivered {
        let copy = data.len().min(pending_rx.len());
        pending_rx[..copy].copy_from_slice(&data[..copy]);
        *pending_rx_len = copy;
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[NET] Starting network driver\n");

    let (dev_idx, regs) = if let Some(idx) = pci::find_by_id(INTEL_VENDOR, IGB_82576_DEVICE) {
        print::str(b"[NET] Found igb (82576) at PCI index ");
        print::u64(idx as u64);
        print::str(b"\n");
        let regs = pci::map_bar_auto(idx, 0, 32).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: BAR0 map\n");
            process::exit(1);
        });
        (idx, regs)
    } else {
        print::str(b"[NET] No supported NIC found\n");
        process::exit(1);
    };

    let mut nic = igb::IgbNic::init(regs, dev_idx);

    // One verified router per RX queue (SYNTHOS-079 slice 3): the
    // queue is the shard key (RSS is the hardware CPUMAP), and the
    // instances share nothing — separate FIBs, conntracks, NAT state.
    // The control plane propagates every op to all instances
    // (`apply_all`); the FIB starts empty and the policy server
    // installs boot policy over the mediated path once net0
    // registers, so routing policy lives outside the driver.
    // Non-IP traffic (ARP) is unclassified by RSS and always lands on
    // queue 0, so neighbor state converges on instance 0.
    let mut routers: [Router; igb::NUM_RX_QUEUES] =
        core::array::from_fn(|_q| Router::new(*nic.mac(), OUR_IP, OUR_IP6));

    self_test(&mut nic, &mut routers[0]);
    // The self-test's ARP exchange learned the gateway on instance 0
    // (all ARP lands on queue 0); fan it out so every shard can
    // resolve next hops from the start.
    let (first, rest) = routers.split_at_mut(1);
    propagate_arp(&first[0], rest);
    benchmark_router(&mut routers[0]);
    validate_tx_offload(&mut nic);
    multiqueue_self_test(&mut nic, &routers[0]);
    redirect_self_test(&mut routers[0]);
    shard_self_test(&mut routers);
    benchmark_sharded(&mut routers);

    let mut clients = [
        ClientRing::empty(),
        ClientRing::empty(),
        ClientRing::empty(),
        ClientRing::empty(),
    ];
    let mut pending_rx = [0u8; 2048];
    let mut pending_rx_len: usize = 0;

    services::register(b"net0").unwrap_or_else(|_| {
        print::str(b"[NET] FAIL: register service\n");
        process::exit(1);
    });

    // Tell the policy server that the dataplane is ready for its boot
    // configuration. If no policy server is registered, the FIB stays
    // empty (a router with no routes) until one appears.
    if let Some(policy_pid) = libsynthos::policy::server_pid() {
        ipc::send(policy_pid, &[NET_EVENT_READY]).ok();
    }

    // Initialize TCP stack (smoltcp)
    let mut tcp_stack = tcp::TcpStack::new(nic.mac(), OUR_IP);
    print::str(b"[NET] TCP stack initialized (smoltcp)\n");

    print::str(b"[NET] Registered as 'net0', entering service loop\n");

    // Event sources: IPC plus one IRQ source per RX queue's MSI-X
    // vector. On IRQ we drain all queues (a burst may have landed on
    // any of them); the fired vector tells us which queue signaled.
    let mut sources = [
        EventSource::ipc(0),
        EventSource::ipc(1),
        EventSource::irq(0, 0),
        EventSource::irq(0, 0),
        EventSource::irq(0, 0),
        EventSource::irq(0, 0),
    ];
    // sources = 2 ipc + up to MAX_IRQ_SOURCES irq entries; the static
    // array above is sized 2 + MAX_IRQ_SOURCES.
    const _: () = assert!(igb::NUM_RX_QUEUES <= MAX_IRQ_SOURCES);
    let mut source_count = 2;
    for v in nic.msix_vectors() {
        if *v != 0 {
            sources[source_count] = EventSource::irq(*v, 0);
            source_count += 1;
        }
    }

    let mut rx_buf = [0u8; 2048];
    let mut first_irq = true;
    loop {
        let event = match libsynthos::wait_events::wait(
            &sources[..source_count],
            WaitMode::Deterministic,
        ) {
            Ok(e) => e,
            Err(_) => {
                process::yield_now();
                continue;
            }
        };

        // Poll smoltcp on every wakeup for timers and retransmissions
        if let Some(tx_frame) = tcp_stack.poll(0) {
            nic.send(tx_frame).ok();
        }

        if event.is_irq() {
            if first_irq {
                first_irq = false;
                print::str(b"[NET] first RX IRQ delivered on vector ");
                print::u64(event.irq_vector() as u64);
                print::str(b"\n");
            }
            while let Some((pkt_len, hash, queue)) = nic.recv_any(&mut rx_buf) {
                process_rx_frame(
                    &mut rx_buf,
                    pkt_len,
                    &mut nic,
                    &mut routers[queue],
                    &clients,
                    &mut pending_rx,
                    &mut pending_rx_len,
                    &mut tcp_stack,
                    hash,
                );
            }
            // Fan out neighbor state learned on this batch (ARP lands
            // on queue 0; the other shards need the resolved MACs).
            let (first, rest) = routers.split_at_mut(1);
            propagate_arp(&first[0], rest);
            // Notify TCP listeners after processing all IRQ frames
            for idx in 0..4u8 {
                let notify_pid = unsafe { TCP_NOTIFY_PIDS[idx as usize] };
                if notify_pid != 0 && tcp_stack.can_recv(idx) {
                    ipc::send(
                        libsynthos::ProcessId::new(notify_pid),
                        &[TCP_NOTIFY_DATA, idx],
                    )
                    .ok();
                }
            }
            irq::ack(event.irq_vector()).ok();
            nic.enable_rx_irq();
            continue;
        }

        // IPC event
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let cmd = msg.data[0];

        match cmd {
            NET_CMD_INFO => {
                let mac = nic.mac();
                let mut reply = [0u8; 12];
                reply[0..6].copy_from_slice(mac);
                reply[6] = if nic.link_up() { 1 } else { 0 };
                reply[7] = 0; // reserved
                reply[8..12].copy_from_slice(&OUR_IP);
                ipc::reply(caller, &reply).ok();
            }
            NET_CMD_REGISTER => {
                let cap_idx = u16::from_le_bytes([msg.data[1], msg.data[2]]) as u64;
                let phys_addr = u64::from_le_bytes([
                    msg.data[3],
                    msg.data[4],
                    msg.data[5],
                    msg.data[6],
                    msg.data[7],
                    msg.data[8],
                    msg.data[9],
                    msg.data[10],
                ]);

                if let Some(slot) = allocate_client(&clients) {
                    let vaddr = CLIENT_RING_BASE + (slot as u64) * 0x2000;
                    let frame_idx = phys_addr / 4096;
                    let flags: u64 = 0x8000000000000007;

                    let mut map_ok = true;
                    for p in 0..ring::RING_PAGES {
                        if memory::map_page(vaddr + p * 4096, frame_idx + p, flags, cap_idx)
                            .is_err()
                        {
                            map_ok = false;
                            break;
                        }
                    }

                    if map_ok {
                        clients[slot] = ClientRing::new(vaddr as usize, msg.from);
                        ipc::reply(caller, &[0]).ok();
                    } else {
                        ipc::reply(caller, &[1]).ok();
                    }
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }
            NET_CMD_TX_READY => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    let client = &clients[idx];
                    let mut frame_buf = [0u8; 2048];
                    let len = client.read_tx_data(&mut frame_buf);
                    client.set_tx_ready(0);

                    if len > 0 {
                        match nic.send(&frame_buf[..len]) {
                            Ok(()) => ipc::reply(caller, &[0]).ok(),
                            Err(()) => ipc::reply(caller, &[1]).ok(),
                        };
                    } else {
                        ipc::reply(caller, &[1]).ok();
                    }
                } else {
                    ipc::reply(caller, &[2]).ok();
                }
            }
            NET_CMD_RX_POLL => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    let client = &clients[idx];
                    if client.rx_ready() != 0 {
                        ipc::reply(caller, &[0]).ok();
                    } else if pending_rx_len > 0 {
                        client.write_rx_data(&pending_rx[..pending_rx_len]);
                        pending_rx_len = 0;
                        ipc::reply(caller, &[0]).ok();
                    } else if let Some((pkt_len, hash, queue)) = nic.recv_any(&mut rx_buf) {
                        // Run the frame through the verified router
                        // (ARP handling, forwarding) before delivery
                        let action = routers[queue].process_frame_in_vrf_with_hash(
                            &mut rx_buf,
                            pkt_len as u16,
                            0,
                            0,
                            hash,
                        );
                        let out_len = routers[queue].frame_len() as usize;
                        match action {
                            RouterAction::Drop => {}
                            RouterAction::Transmit { .. } => {
                                nic.send(&rx_buf[..out_len]).ok();
                            }
                            RouterAction::ArpRequest { len }
                            | RouterAction::ArpReply { len }
                            | RouterAction::NdpRequest { len }
                            | RouterAction::NdpReply { len }
                            | RouterAction::IcmpError { len }
                            | RouterAction::Icmpv6Error { len } => {
                                nic.send(&routers[queue].out_buffer()[..len as usize]).ok();
                            }
                            // Cross-connect: the unchanged frame goes
                            // back out (then still counts as a
                            // delivered RX for the polling client).
                            RouterAction::Redirect { .. } => {
                                nic.send(&rx_buf[..out_len]).ok();
                            }
                            RouterAction::Local => {}
                        }
                        client.write_rx_data(&rx_buf[..out_len]);
                        ipc::reply(caller, &[0]).ok();
                    } else {
                        ipc::reply(caller, &[1]).ok();
                    }
                } else {
                    ipc::reply(caller, &[2]).ok();
                }
            }
            NET_CMD_IP_SEND => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    let client = &clients[idx];
                    let mut meta_buf = [0u8; 2048];
                    let total_len = client.read_tx_data(&mut meta_buf);
                    client.set_tx_ready(0);

                    if total_len < 5 {
                        ipc::reply(caller, &[1]).ok();
                    } else {
                        let mut dst_ip = [0u8; 4];
                        dst_ip.copy_from_slice(&meta_buf[0..4]);
                        let protocol = meta_buf[4];
                        let payload = &meta_buf[5..total_len];

                        let dst_mac = if dst_ip == [255, 255, 255, 255] {
                            [0xFF; 6]
                        } else {
                            match routers[0].arp.lookup(&dst_ip) {
                                Some(mac) => mac,
                                None => {
                                    let mac = *nic.mac();
                                    let mut arp_frame = [0u8; 64];
                                    if let Some(arp_len) = dp_arp::build_request(
                                        &mac,
                                        &OUR_IP,
                                        &dst_ip,
                                        &mut arp_frame,
                                    ) {
                                        nic.send(&arp_frame[..arp_len]).ok();
                                    }
                                    ipc::reply(caller, &[3]).ok();
                                    continue;
                                }
                            }
                        };

                        let payload_len = payload.len();
                        let frame_len = 14 + 20 + payload_len;
                        let mut frame = [0u8; 2048];

                        // Ethernet header
                        frame[0..6].copy_from_slice(&dst_mac);
                        frame[6..12].copy_from_slice(nic.mac());
                        frame[12] = 0x08;
                        frame[13] = 0x00; // IPv4

                        // IPv4 header
                        ip::build_ipv4_header(&mut frame, &OUR_IP, &dst_ip, protocol, payload_len);

                        // Payload
                        frame[34..34 + payload_len].copy_from_slice(payload);

                        match nic.send(&frame[..frame_len]) {
                            Ok(()) => ipc::reply(caller, &[0]).ok(),
                            Err(()) => ipc::reply(caller, &[2]).ok(),
                        };
                    }
                } else {
                    ipc::reply(caller, &[2]).ok();
                }
            }
            NET_CMD_ARP_TABLE => {
                // Return ARP table entries: each entry = [valid(1), ip(4), mac(6)] = 11 bytes
                let mut reply = [0u8; 64];
                let mut off = 0;
                for (ip, mac) in routers[0].arp.entries() {
                    if off + 11 > 64 {
                        break;
                    }
                    reply[off] = 1;
                    reply[off + 1..off + 5].copy_from_slice(&ip);
                    reply[off + 5..off + 11].copy_from_slice(&mac);
                    off += 11;
                }
                if off == 0 {
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &reply[..off]).ok();
                }
            }
            NET_CMD_UNREGISTER => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    clients[idx].active = false;
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }
            // TCP commands (smoltcp)
            NET_CMD_TCP_LISTEN => {
                let port = u16::from_le_bytes([msg.data[1], msg.data[2]]);
                match tcp_stack.listen(port) {
                    Some(idx) => {
                        print::str(b"[NET] TCP listening on port ");
                        print::u64(port as u64);
                        print::str(b"\n");
                        ipc::reply(caller, &[0, idx]).ok()
                    }
                    None => ipc::reply(caller, &[1]).ok(),
                };
            }
            NET_CMD_TCP_STATUS => {
                while let Some((pkt_len, hash, queue)) = nic.recv_any(&mut rx_buf) {
                    process_rx_frame(
                        &mut rx_buf,
                        pkt_len,
                        &mut nic,
                        &mut routers[queue],
                        &clients,
                        &mut pending_rx,
                        &mut pending_rx_len,
                        &mut tcp_stack,
                        hash,
                    );
                }
                let (first, rest) = routers.split_at_mut(1);
                propagate_arp(&first[0], rest);
                for _ in 0..8 {
                    match tcp_stack.poll(0) {
                        Some(tx_frame) => {
                            nic.send(tx_frame).ok();
                        }
                        None => break,
                    }
                }
                let idx = msg.data[1];
                let active = tcp_stack.is_active(idx);
                ipc::reply(caller, &[0, if active { 1 } else { 0 }]).ok();
            }
            NET_CMD_TCP_READ => {
                // Drain NIC + flush all smoltcp output
                while let Some((pkt_len, hash, queue)) = nic.recv_any(&mut rx_buf) {
                    process_rx_frame(
                        &mut rx_buf,
                        pkt_len,
                        &mut nic,
                        &mut routers[queue],
                        &clients,
                        &mut pending_rx,
                        &mut pending_rx_len,
                        &mut tcp_stack,
                        hash,
                    );
                }
                let (first, rest) = routers.split_at_mut(1);
                propagate_arp(&first[0], rest);
                for _ in 0..8 {
                    match tcp_stack.poll(0) {
                        Some(tx_frame) => {
                            nic.send(tx_frame).ok();
                        }
                        None => break,
                    }
                }
                let idx = msg.data[1];
                let mut buf = [0u8; 48];
                let n = tcp_stack.read(idx, &mut buf);
                if n > 0 {
                    let mut reply = [0u8; 50];
                    reply[0] = 0; // success
                    reply[1] = n as u8;
                    reply[2..2 + n].copy_from_slice(&buf[..n]);
                    ipc::reply(caller, &reply[..2 + n]).ok();
                } else {
                    ipc::reply(caller, &[1, 0]).ok(); // no data
                }
            }
            NET_CMD_TCP_WRITE => {
                let idx = msg.data[1];
                let data_len = msg.data[2] as usize;
                let data = &msg.data[3..3 + data_len.min(61)];
                let written = tcp_stack.write(idx, data);
                // Poll smoltcp until all pending frames are sent
                for _ in 0..8 {
                    match tcp_stack.poll(0) {
                        Some(tx_frame) => {
                            nic.send(tx_frame).ok();
                        }
                        None => break,
                    }
                }
                ipc::reply(caller, &[0, written as u8]).ok();
            }
            NET_CMD_TCP_REGISTER_NOTIFY => {
                // [cmd(1), socket_idx(1)] — register caller for data notifications
                let idx = msg.data[1] as usize;
                if idx < 4 {
                    unsafe {
                        TCP_NOTIFY_PIDS[idx] = msg.from;
                    }
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }
            NET_CMD_TCP_CLOSE => {
                let idx = msg.data[1];
                tcp_stack.close(idx);
                if let Some(tx_frame) = tcp_stack.poll(0) {
                    nic.send(tx_frame).ok();
                }
                ipc::reply(caller, &[0]).ok();
            }
            NET_CMD_TCP_RELISTEN => {
                let idx = msg.data[1];
                let port = u16::from_le_bytes([msg.data[2], msg.data[3]]);
                if tcp_stack.relisten(idx, port) {
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }

            // Legacy inline commands
            NET_CMD_SEND => {
                let pkt_len = u16::from_le_bytes([msg.data[1], msg.data[2]]) as usize;
                let data_start = 3;
                let available = msg.len.min(64) as usize - data_start;
                let send_len = pkt_len.min(available);
                match nic.send(&msg.data[data_start..data_start + send_len]) {
                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                    Err(()) => ipc::reply(caller, &[1]).ok(),
                };
            }
            NET_CMD_RECV => {
                if pending_rx_len > 0 {
                    let copy = pending_rx_len.min(62);
                    let mut reply = [0u8; 64];
                    reply[0] = 0;
                    reply[1] = copy as u8;
                    reply[2..2 + copy].copy_from_slice(&pending_rx[..copy]);
                    pending_rx_len = 0;
                    ipc::reply(caller, &reply[..2 + copy]).ok();
                } else {
                    let mut pkt = [0u8; 64];
                    match nic.recv(&mut pkt) {
                        Some(len) => {
                            let copy = len.min(62);
                            let mut reply = [0u8; 64];
                            reply[0] = 0;
                            reply[1] = copy as u8;
                            reply[2..2 + copy].copy_from_slice(&pkt[..copy]);
                            ipc::reply(caller, &reply[..2 + copy]).ok()
                        }
                        None => ipc::reply(caller, &[1, 0]).ok(),
                    };
                }
            }
            NET_CMD_ROUTE_ADD | NET_CMD_ROUTE_DEL | NET_CMD_NAPT_ADD | NET_CMD_NAPT_DEL
            | NET_CMD_NAT_ADD | NET_CMD_NAT_DEL | NET_CMD_VLAN_ADD | NET_CMD_VLAN_DEL
            | NET_CMD_REDIRECT_ADD | NET_CMD_REDIRECT_DEL => {
                let status = if !is_control_authority(msg.from) {
                    dp_config::STATUS_DENIED
                } else if msg.len < 2 {
                    dp_config::STATUS_MALFORMED
                } else {
                    let payload = &msg.data[1..msg.len.min(64) as usize];
                    match dp_config::decode(cmd, payload) {
                        Ok(op) => match apply_all(&mut routers, op) {
                            Ok(()) => dp_config::STATUS_OK,
                            Err(err) => err.status(),
                        },
                        Err(err) => err.status(),
                    }
                };
                ipc::reply(caller, &[status]).ok();
            }

            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[NET] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
