//! Primer — SynthOS init process
//!
//! First user-space process. Reads service declarations from Polymer
//! manifests, builds a dependency DAG, and spawns monomers in
//! topological order. Falls back to hardcoded spawn for programs
//! without a [service] manifest section.

#![no_std]
#![no_main]

use libsynthos::{fs, ipc, memory, process, programs, services};

const MAX_NODES: usize = 32;
const MAX_NAME: usize = 16;
const MAX_REQUIRES: usize = 8;
const MAX_WANTS: usize = 4;

#[derive(Clone, Copy)]
struct ServiceDecl {
    provides: [u8; MAX_NAME],
    requires: [[u8; MAX_NAME]; MAX_REQUIRES],
    requires_count: u8,
    wants: [[u8; MAX_NAME]; MAX_WANTS],
    wants_count: u8,
    optional: bool,
}

impl ServiceDecl {
    const fn empty() -> Self {
        ServiceDecl {
            provides: [0; MAX_NAME],
            requires: [[0; MAX_NAME]; MAX_REQUIRES],
            requires_count: 0,
            wants: [[0; MAX_NAME]; MAX_WANTS],
            wants_count: 0,
            optional: false,
        }
    }
}

#[derive(Clone, Copy)]
struct GraphNode {
    program_index: u16,
    name: [u8; MAX_NAME],
    decl: ServiceDecl,
    tier: u8,
    spawned: bool,
    ready: bool,
    from_boot: bool,
}

impl GraphNode {
    const fn empty() -> Self {
        GraphNode {
            program_index: 0,
            name: [0; MAX_NAME],
            decl: ServiceDecl::empty(),
            tier: 0,
            spawned: false,
            ready: false,
            from_boot: true,
        }
    }
}

fn name_eq_buf(buf: &[u8; 16], target: &[u8]) -> bool {
    let len = buf.iter().position(|&b| b == 0).unwrap_or(16);
    len == target.len() && &buf[..len] == target
}

fn name_eq_arr(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let a_len = a.iter().position(|&b| b == 0).unwrap_or(16);
    let b_len = b.iter().position(|&b| b == 0).unwrap_or(16);
    a_len == b_len && a[..a_len] == b[..b_len]
}

fn name_is_empty(name: &[u8; 16]) -> bool {
    name[0] == 0
}

fn print_str(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64(val: u64) {
    // 20 digits max (u64); SYNTHOS-086 slice (e)-rollback: the
    // old 10-byte buffer silently TRUNCATED syscall error codes
    // (0xFFFF...FFFB printed as "709551611", hiding the real
    // OutOfResources failure during rollback bring-up).
    let mut buf = [b'0'; 20];
    let mut v = val;
    if v == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut i = 19;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

fn print_name(name: &[u8; 16]) {
    let len = name.iter().position(|&b| b == 0).unwrap_or(16);
    process::debug_print(&name[..len]).ok();
}

// Virtual address for the program load buffer
const LOAD_BUF_BASE: u64 = 0x210_0000;
// SYNTHOS-086 slice (c2c): 384 pages (1.5MB) per file — the patch
// agent embeds the ~600KB signed gen2 kernel poly and must be
// spawnable from disk (128 pages silently refused it; the disk
// discovery just skips a program whose read fails). The buffer
// lives in the user identity hole ([33MB, 48MB) budget), and only
// the ACTUAL per-file pages are consumed (LOAD_BUF_NEXT bumps by
// pages_needed, not by the cap).
// SYNTHOS-086 slice (e)-rollback: raised 256 -> 384 pages — the
// agent now embeds TWO signed kernel images (gen2 + badboot,
// ~1.2MB total).
const LOAD_BUF_PAGES: u64 = 384;
static mut LOAD_BUF_NEXT: u64 = LOAD_BUF_BASE;

fn spawn_from_disk(name: &[u8]) -> bool {
    let mut path = [0u8; 64];
    let prefix = b"/data/programs/";
    let suffix = b".poly";
    let total = prefix.len() + name.len() + suffix.len();
    if total > 64 {
        return false;
    }

    path[..prefix.len()].copy_from_slice(prefix);
    path[prefix.len()..prefix.len() + name.len()].copy_from_slice(name);
    path[prefix.len() + name.len()..total].copy_from_slice(suffix);

    // SYNTHOS-086 slice (c3): failure evidence (previously silent —
    // the flaky large-file disk read was invisible before this).
    let dbg_fail = |why: &[u8]| -> bool {
        print_str(b"[PRIMER] spawn_from_disk(");
        process::debug_print(name).ok();
        print_str(b") FAILED: ");
        print_str(why);
        print_str(b"\n");
        false
    };

    let fd = match fs::open(&path[..total], fs::O_RDONLY) {
        Ok(fd) => fd,
        Err(_) => return dbg_fail(b"open"),
    };

    let file_size = match fs::stat(&path[..total]) {
        Ok((size, _)) => size as usize,
        Err(_) => {
            fs::close(fd).ok();
            return dbg_fail(b"stat");
        }
    };

    let pages_needed = ((file_size + 4095) / 4096) as u64;
    if file_size == 0 || pages_needed > LOAD_BUF_PAGES {
        fs::close(fd).ok();
        return dbg_fail(b"too-large");
    }

    let load_vaddr = unsafe { LOAD_BUF_NEXT };
    unsafe {
        LOAD_BUF_NEXT += pages_needed * 4096;
    }

    let (cap_idx, phys) = match memory::shm_create(load_vaddr, pages_needed) {
        Ok(r) => r,
        Err(_) => {
            fs::close(fd).ok();
            return dbg_fail(b"shm");
        }
    };

    let bytes_read = match fs::read_into(fd, phys, cap_idx, file_size as u32) {
        Ok(n) => n,
        Err(_) => {
            fs::close(fd).ok();
            return dbg_fail(b"read-err");
        }
    };
    fs::close(fd).ok();

    if bytes_read == 0 {
        return dbg_fail(b"read-0");
    }
    if bytes_read != file_size {
        print_str(b"[PRIMER] spawn_from_disk SHORT READ: ");
        print_u64(bytes_read as u64);
        print_str(b" of ");
        print_u64(file_size as u64);
        print_str(b"\n");
    }

    let data = unsafe { core::slice::from_raw_parts(load_vaddr as *const u8, bytes_read) };
    // SYNTHOS-086 slice (e)-rollback: RETRY on transient resource
    // exhaustion — the flood/churn gauntlet programs hold the
    // process table (and frames) at a peak while the primer's
    // disk scan runs, and a spawn that lands in the peak used to
    // be silently SKIPPED (the agent's bigger embedded image —
    // two kernel polys now — slows the scan into the peak).
    // Bounded: 200 x 50ms = 10s per program, then give up (the
    // skip behavior stands for genuinely broken programs).
    let mut spawned = false;
    for _attempt in 0..200 {
        match process::spawn_data(data) {
            Ok(_) => {
                spawned = true;
                break;
            }
            Err(e) if e == libsynthos::SyscallError::OutOfResources => {
                process::sleep(5); // 50ms
            }
            Err(e) => {
                print_str(b"[PRIMER] spawn_from_disk(");
                process::debug_print(name).ok();
                print_str(b") FAILED: spawn_data (code=");
                print_u64(e.code());
                print_str(b")\n");
                break;
            }
        }
    }
    if !spawned {
        print_str(b"[PRIMER] spawn_from_disk(");
        process::debug_print(name).ok();
        print_str(b") FAILED: spawn_data (resource-exhausted retries exhausted)\n");
    }
    spawned
}

/// Parse a ProcessManifest's service graph fields from raw manifest bytes.
/// Returns a ServiceDecl if the HAS_SERVICE_GRAPH flag (0x0004) is set.
fn parse_service_decl(data: &[u8]) -> Option<ServiceDecl> {
    if data.len() < 16 {
        return None;
    }

    let flags = u16::from_le_bytes([data[2], data[3]]);
    if flags & 0x0004 == 0 {
        return None;
    }

    let ipc_count = data[4] as usize;
    let cap_count = data[5] as usize;
    let svc_count = data[6] as usize;

    if ipc_count > 16 || cap_count > 8 || svc_count > 8 {
        return None;
    }

    let svc_end = 16 + ipc_count * 20 + cap_count * 4 + svc_count * 16;
    let sg_start = svc_end;

    // Service graph trailer: provides[16] + req_count[1] + want_count[1] + optional[1] + reserved[1]
    if data.len() < sg_start + 20 {
        return None;
    }

    let mut decl = ServiceDecl::empty();
    decl.provides
        .copy_from_slice(&data[sg_start..sg_start + 16]);

    let req_count = data[sg_start + 16] as usize;
    let want_count = data[sg_start + 17] as usize;
    decl.optional = data[sg_start + 18] != 0;

    if req_count > MAX_REQUIRES || want_count > MAX_WANTS {
        return None;
    }

    let req_start = sg_start + 20;
    let req_end = req_start + req_count * 16;
    let want_start = req_end;
    let want_end = want_start + want_count * 16;

    if data.len() < want_end {
        return None;
    }

    let mut i = 0;
    while i < req_count {
        let off = req_start + i * 16;
        decl.requires[i].copy_from_slice(&data[off..off + 16]);
        i += 1;
    }
    decl.requires_count = req_count as u8;

    i = 0;
    while i < want_count {
        let off = want_start + i * 16;
        decl.wants[i].copy_from_slice(&data[off..off + 16]);
        i += 1;
    }
    decl.wants_count = want_count as u8;

    Some(decl)
}

/// Iterative tier assignment (topological sort).
/// Returns false if a cycle is detected.
fn assign_tiers(nodes: &mut [GraphNode; MAX_NODES], count: usize) -> bool {
    let mut i = 0;
    while i < count {
        nodes[i].tier = 0;
        i += 1;
    }

    let mut changed = true;
    let mut rounds: usize = 0;
    while changed && rounds < MAX_NODES {
        changed = false;
        rounds += 1;
        let mut i = 0;
        while i < count {
            let mut max_dep_tier: u8 = 0;
            let mut has_dep = false;
            let mut r = 0;
            while r < nodes[i].decl.requires_count as usize {
                let req = &nodes[i].decl.requires[r];
                if !name_is_empty(req) {
                    let mut p = 0;
                    while p < count {
                        if p != i
                            && !name_is_empty(&nodes[p].decl.provides)
                            && name_eq_arr(&nodes[p].decl.provides, req)
                        {
                            has_dep = true;
                            let t = nodes[p].tier.saturating_add(1);
                            if t > max_dep_tier {
                                max_dep_tier = t;
                            }
                            break;
                        }
                        p += 1;
                    }
                }
                r += 1;
            }
            if has_dep && max_dep_tier != nodes[i].tier {
                nodes[i].tier = max_dep_tier;
                changed = true;
            }
            i += 1;
        }
    }
    !changed
}

fn deps_ready(node: &GraphNode, nodes: &[GraphNode; MAX_NODES], count: usize) -> bool {
    let mut r = 0;
    while r < node.decl.requires_count as usize {
        let req = &node.decl.requires[r];
        if !name_is_empty(req) {
            let mut found = false;
            let mut p = 0;
            while p < count {
                if !name_is_empty(&nodes[p].decl.provides)
                    && name_eq_arr(&nodes[p].decl.provides, req)
                {
                    if nodes[p].ready {
                        found = true;
                    }
                    break;
                }
                p += 1;
            }
            if !found {
                return false;
            }
        }
        r += 1;
    }
    true
}

fn wait_for_service(svc: &[u8]) {
    loop {
        match services::lookup(svc) {
            Ok(_) => return,
            Err(_) => process::yield_now(),
        }
    }
}

fn wait_for_service_timeout(svc: &[u8], max_yields: usize) -> bool {
    for _ in 0..max_yields {
        if services::lookup(svc).is_ok() {
            return true;
        }
        process::yield_now();
    }
    false
}

fn starts_with(name: &[u8], prefix: &[u8]) -> bool {
    name.len() >= prefix.len() && &name[..prefix.len()] == prefix
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[PRIMER] Starting\n");

    fs::mount(b"/tmp/", b"ramfs").ok();
    fs::mount(b"/data/", b"fs").ok();

    let boot_count = programs::count();
    print_str(b"[PRIMER] Boot programs: ");
    print_u64(boot_count);
    print_str(b"\n");

    // Phase 1: Enumerate boot programs and read their manifests
    let mut nodes = [GraphNode::empty(); MAX_NODES];
    let mut node_count: usize = 0;
    let mut has_graph = false;

    for i in 0..boot_count {
        if node_count >= MAX_NODES {
            break;
        }
        let mut name = [0u8; 16];
        programs::name(i, &mut name).ok();

        // Skip primer itself
        if name_eq_buf(&name, b"primer") {
            continue;
        }

        let mut manifest_buf = [0u8; 700];
        let manifest_len = programs::manifest(i, &mut manifest_buf);

        let decl = if manifest_len > 0 {
            if let Some(d) = parse_service_decl(&manifest_buf[..manifest_len]) {
                has_graph = true;
                d
            } else {
                ServiceDecl::empty()
            }
        } else {
            ServiceDecl::empty()
        };

        nodes[node_count] = GraphNode {
            program_index: i as u16,
            name,
            decl,
            tier: 0,
            spawned: false,
            ready: false,
            from_boot: true,
        };
        node_count += 1;
    }

    if has_graph {
        graph_spawn(&mut nodes, node_count, boot_count);
    } else {
        legacy_spawn(&mut nodes, node_count, boot_count);
    }

    // Phase 3: Discover additional programs from /data/programs/
    disk_discovery(&nodes, node_count);

    print_str(b"[PRIMER] All spawned, waiting for shutdown\n");

    loop {
        match ipc::receive() {
            Ok(msg) => {
                if msg.data[0] == 0xFF {
                    // SYNTHOS-077: the signal may be stale — the kernel
                    // queues it when the system looks idle at a process
                    // exit, but processes spawned after that check may
                    // have come up since. Revalidate before shutting down.
                    if process::system_idle() {
                        print_str(b"[PRIMER] Shutdown signal received\n");
                        process::exit(0);
                    }
                    print_str(b"[PRIMER] Stale shutdown signal ignored\n");
                }
            }
            Err(_) => process::yield_now(),
        }
    }
}

/// DAG-based spawn: topological sort, then spawn tier by tier.
fn graph_spawn(nodes: &mut [GraphNode; MAX_NODES], count: usize, _boot_count: u64) {
    print_str(b"[PRIMER] Service graph mode\n");

    if !assign_tiers(nodes, count) {
        print_str(b"[PRIMER] FATAL: dependency cycle detected\n");
        process::exit(1);
    }

    // Find max tier
    let mut max_t: u8 = 0;
    let mut i = 0;
    while i < count {
        if nodes[i].tier > max_t {
            max_t = nodes[i].tier;
        }
        i += 1;
    }

    print_str(b"[PRIMER] Tiers: ");
    print_u64(max_t as u64 + 1);
    print_str(b"\n");

    // Spawn tier by tier
    let mut tier: u8 = 0;
    while tier <= max_t {
        // Spawn all programs in this tier
        let mut i = 0;
        while i < count {
            if nodes[i].tier == tier && !nodes[i].spawned {
                if deps_ready(&nodes[i], nodes, count) {
                    print_str(b"[PRIMER] T");
                    print_u64(tier as u64);
                    print_str(b" spawning ");
                    print_name(&nodes[i].name);
                    print_str(b"\n");

                    // Try disk first, fall back to boot image
                    let name_len = nodes[i].name.iter().position(|&b| b == 0).unwrap_or(16);
                    if !spawn_from_disk(&nodes[i].name[..name_len]) {
                        if process::spawn(nodes[i].program_index as u64).is_err() {
                            print_str(b"[PRIMER] spawn failed: ");
                            print_name(&nodes[i].name);
                            print_str(b"\n");
                            if !nodes[i].decl.optional {
                                print_str(b"[PRIMER] FATAL: required service failed\n");
                                process::exit(1);
                            }
                        }
                    }
                    nodes[i].spawned = true;
                }
            }
            i += 1;
        }

        // Wait for all spawned services in this tier to register
        let mut i = 0;
        while i < count {
            if nodes[i].tier == tier && nodes[i].spawned && !nodes[i].ready {
                if !name_is_empty(&nodes[i].decl.provides) {
                    let prov = &nodes[i].decl.provides;
                    let prov_len = prov.iter().position(|&b| b == 0).unwrap_or(16);
                    if nodes[i].decl.optional {
                        if wait_for_service_timeout(&prov[..prov_len], 5000) {
                            nodes[i].ready = true;
                            print_str(b"[PRIMER] ");
                            print_name(&nodes[i].decl.provides);
                            print_str(b" ready\n");
                        } else {
                            print_str(b"[PRIMER] ");
                            print_name(&nodes[i].decl.provides);
                            print_str(b" not available (optional)\n");
                        }
                    } else {
                        wait_for_service(&prov[..prov_len]);
                        nodes[i].ready = true;
                        print_str(b"[PRIMER] ");
                        print_name(&nodes[i].decl.provides);
                        print_str(b" ready\n");
                    }
                } else {
                    nodes[i].ready = true;
                }
            }
            i += 1;
        }

        // Handle wants: wait briefly for optional deps of next tier
        if tier < max_t {
            let mut i = 0;
            while i < count {
                if nodes[i].tier == tier + 1 {
                    let mut w = 0;
                    while w < nodes[i].decl.wants_count as usize {
                        let want = &nodes[i].decl.wants[w];
                        if !name_is_empty(want) {
                            let want_len = want.iter().position(|&b| b == 0).unwrap_or(16);
                            wait_for_service_timeout(&want[..want_len], 1000);
                        }
                        w += 1;
                    }
                }
                i += 1;
            }
        }

        tier += 1;
    }
}

/// Legacy hardcoded spawn for backward compatibility (no [service] sections).
fn legacy_spawn(nodes: &mut [GraphNode; MAX_NODES], count: usize, boot_count: u64) {
    print_str(b"[PRIMER] Legacy spawn mode (no service graph)\n");

    // Phase 0: PolicyServer
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"policy",
        b"policy_server",
        b"policy",
        false,
    );
    // Phase 1: Block driver
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"blk_drv",
        b"blk_driver",
        b"blk0",
        false,
    );
    // Phase 2: Network driver (optional)
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"net_drv",
        b"net_driver",
        b"net0",
        true,
    );
    // Phase 3: StorageServer
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"storage",
        b"storage_server",
        b"fs",
        false,
    );
    // Phase 4: Keyboard + Console (optional)
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"kbd_drv",
        b"kbd_driver",
        b"kbd0",
        true,
    );
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"console",
        b"console_server",
        b"console",
        true,
    );
    // Phase 5: Credentials + Login (optional)
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"creds",
        b"credential_store",
        b"creds",
        true,
    );
    spawn_legacy_service(
        nodes,
        count,
        boot_count,
        b"login",
        b"login_service",
        b"login",
        true,
    );

    // Spawn remaining programs not already spawned
    let skip: &[&[u8]] = &[
        b"primer", b"policy", b"blk_drv", b"net_drv", b"storage", b"kbd_drv", b"console", b"shell",
        b"login", b"creds",
    ];
    let mut i = 0;
    while i < count {
        if !nodes[i].spawned {
            let name_len = nodes[i].name.iter().position(|&b| b == 0).unwrap_or(16);
            let name_str = &nodes[i].name[..name_len];
            let mut skip_it = false;
            for s in skip {
                if name_str == *s {
                    skip_it = true;
                    break;
                }
            }
            if !skip_it {
                if !spawn_from_disk(name_str) {
                    process::spawn(nodes[i].program_index as u64).ok();
                }
                nodes[i].spawned = true;
            }
        }
        i += 1;
    }
}

fn spawn_legacy_service(
    nodes: &mut [GraphNode; MAX_NODES],
    count: usize,
    boot_count: u64,
    boot_name: &[u8],
    disk_name: &[u8],
    service_name: &[u8],
    optional: bool,
) {
    // Find the node for this program
    let mut idx = None;
    let mut i = 0;
    while i < count {
        if name_eq_buf(&nodes[i].name, boot_name) {
            idx = Some(i);
            break;
        }
        i += 1;
    }

    let node_idx = match idx {
        Some(i) => i,
        None => return,
    };

    print_str(b"[PRIMER] Spawning ");
    print_str(boot_name);
    print_str(b"\n");

    if !spawn_from_disk(disk_name) {
        if process::spawn(nodes[node_idx].program_index as u64).is_err() {
            print_str(b"[PRIMER] spawn failed: ");
            print_str(boot_name);
            print_str(b"\n");
            return;
        }
    }
    nodes[node_idx].spawned = true;

    if optional {
        if wait_for_service_timeout(service_name, 5000) {
            print_str(b"[PRIMER] ");
            print_str(service_name);
            print_str(b" ready\n");
            nodes[node_idx].ready = true;
        } else {
            print_str(b"[PRIMER] ");
            print_str(service_name);
            print_str(b" not available (continuing)\n");
        }
    } else {
        wait_for_service(service_name);
        print_str(b"[PRIMER] ");
        print_str(service_name);
        print_str(b" ready\n");
        nodes[node_idx].ready = true;
    }
}

/// Discover and spawn additional programs from /data/programs/
fn disk_discovery(nodes: &[GraphNode; MAX_NODES], count: usize) {
    // Only skip programs already spawned via boot image (ESP).
    // Disk-only programs (kbd, console, creds, login) must NOT be skipped.
    let skip_names: &[&[u8]] = &[
        b"primer",
        b"policy_server",
        b"blk_driver",
        b"net_driver",
        b"storage_server",
        b"shm_server",
        b"tui_dashboard",
        b"sysinfo",
    ];

    let mut offset: u8 = 0;
    print_str(b"[PRIMER] Scanning disk for programs...\n");
    loop {
        let mut disk_names = [[0u8; 64]; 8];
        let mut disk_lens = [0u8; 8];
        let found = match fs::readdir(b"/data/programs/", offset, &mut disk_names, &mut disk_lens) {
            Ok(n) => n as usize,
            Err(_) => break,
        };
        if found == 0 {
            break;
        }

        for i in 0..found {
            let name_len = disk_lens[i] as usize;
            if name_len == 0 {
                continue;
            }
            let name = &disk_names[i][..name_len];

            let stripped = if starts_with(name, b"programs/") {
                &name[9..name_len]
            } else {
                name
            };
            let stripped_len = stripped.len();
            let base_name = if stripped_len > 5 && &stripped[stripped_len - 5..] == b".poly" {
                &stripped[..stripped_len - 5]
            } else {
                stripped
            };

            let mut skip = false;
            for s in skip_names {
                if base_name == *s {
                    skip = true;
                    break;
                }
            }
            // Also skip if already spawned as a boot program
            if !skip {
                let mut j = 0;
                while j < count {
                    let nlen = nodes[j].name.iter().position(|&b| b == 0).unwrap_or(16);
                    if &nodes[j].name[..nlen] == base_name && nodes[j].spawned {
                        skip = true;
                        break;
                    }
                    j += 1;
                }
            }
            if skip {
                continue;
            }

            print_str(b"[PRIMER] Spawning from disk: ");
            process::debug_print(base_name).ok();
            print_str(b"\n");
            spawn_from_disk(base_name);
        }

        offset += found as u8;
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[PRIMER] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
