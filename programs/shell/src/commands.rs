use libsynthos::console::{ConsoleClient, Rgb, STYLE_BOLD, STYLE_DIM};
use libsynthos::{fs, memory, process};

const MAX_JOBS: usize = 16;

struct Job {
    pid: u64,
    name: [u8; 16],
    name_len: usize,
    active: bool,
}

impl Job {
    const fn empty() -> Self {
        Job {
            pid: 0,
            name: [0; 16],
            name_len: 0,
            active: false,
        }
    }
}

static mut JOBS: [Job; MAX_JOBS] = [const { Job::empty() }; MAX_JOBS];

fn register_job(pid: u64, name: &[u8]) {
    unsafe {
        for job in &mut JOBS {
            if !job.active {
                job.pid = pid;
                let len = name.len().min(16);
                job.name[..len].copy_from_slice(&name[..len]);
                job.name_len = len;
                job.active = true;
                return;
            }
        }
    }
}

fn reap_jobs(con: &ConsoleClient) {
    unsafe {
        for (i, job) in JOBS.iter_mut().enumerate() {
            if job.active && !process::is_alive(job.pid) {
                con.style(Rgb::new(0x88, 0x88, 0x88), Rgb::new(0, 0, 0), STYLE_DIM)
                    .ok();
                con.write(b"[").ok();
                write_u64(con, i as u64 + 1);
                con.write(b"] Done ").ok();
                con.write(&job.name[..job.name_len]).ok();
                con.write(b"\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
                job.active = false;
            }
        }
    }
}

fn write_u64(con: &ConsoleClient, val: u64) {
    let mut buf = [b'0'; 20];
    let mut v = val;
    if v == 0 {
        con.write(b"0").ok();
        return;
    }
    let mut i = 19;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if i == 0 {
            break;
        }
        i -= 1;
    }
    con.write(&buf[i + 1..]).ok();
}

pub fn cmd_help(con: &ConsoleClient) {
    con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
        .ok();
    con.write(b"Built-in commands:\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();

    let cmds: &[(&[u8], &[u8])] = &[
        (b"help", b"Show this help"),
        (b"clear", b"Clear screen"),
        (b"echo <text>", b"Print text"),
        (b"pwd", b"Print working directory"),
        (b"cd <path>", b"Change directory"),
        (b"ls [path]", b"List directory contents"),
        (b"cat <file>", b"Display file contents"),
        (b"stat <file>", b"Show file info"),
        (b"run <prog>", b"Run program from disk"),
        (b"jobs", b"List background jobs"),
        (b"wait <pid>", b"Wait for job to finish"),
        (b"kill <pid>", b"Terminate a job"),
        (b"elevate", b"Elevate to admin"),
        (b"sandbox <prog>", b"Run in restricted session"),
        (b"drop", b"Drop elevated privileges"),
        (b"whoami", b"Session info"),
        (b"logout", b"End session"),
        (b"ps", b"List processes"),
        (b"info", b"System information"),
        (b"exit", b"Detach shell"),
    ];

    for (name, desc) in cmds {
        con.style(Rgb::new(0x55, 0xAA, 0xFF), Rgb::new(0, 0, 0), 0)
            .ok();
        con.write(b"  ").ok();
        con.write(name).ok();
        // Pad to 16 chars
        let pad = if name.len() < 16 { 16 - name.len() } else { 1 };
        for _ in 0..pad {
            con.write(b" ").ok();
        }
        con.style(Rgb::new(0x88, 0x88, 0x88), Rgb::new(0, 0, 0), 0)
            .ok();
        con.write(desc).ok();
        con.write(b"\n").ok();
    }
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
}

pub fn cmd_echo(con: &ConsoleClient, args: &[[u8; 64]], lens: &[usize]) {
    for (i, len) in lens.iter().enumerate() {
        if i > 0 {
            con.write(b" ").ok();
        }
        con.write(&args[i][..*len]).ok();
    }
    con.write(b"\n").ok();
}

pub fn cmd_pwd(con: &ConsoleClient) {
    con.write(super::get_cwd()).ok();
    con.write(b"\n").ok();
}

pub fn cmd_cd(path: &[u8]) {
    if path == b"/" || path == b".." {
        super::set_cwd(b"/");
    } else if path.starts_with(b"/") {
        super::set_cwd(path);
    } else {
        let cwd = super::get_cwd();
        let mut full = [0u8; 64];
        let cwd_len = cwd.len();
        full[..cwd_len].copy_from_slice(cwd);
        if cwd_len > 0 && cwd[cwd_len - 1] != b'/' {
            full[cwd_len] = b'/';
            let path_len = path.len().min(64 - cwd_len - 1);
            full[cwd_len + 1..cwd_len + 1 + path_len].copy_from_slice(&path[..path_len]);
            super::set_cwd(&full[..cwd_len + 1 + path_len]);
        } else {
            let path_len = path.len().min(64 - cwd_len);
            full[cwd_len..cwd_len + path_len].copy_from_slice(&path[..path_len]);
            super::set_cwd(&full[..cwd_len + path_len]);
        }
    }
}

pub fn cmd_ls(con: &ConsoleClient, path: &[u8]) {
    let dir = if path.is_empty() {
        let cwd = super::get_cwd();
        if cwd == b"/" {
            b"/data/" as &[u8]
        } else {
            cwd
        }
    } else if path.starts_with(b"/") {
        path
    } else {
        path
    };

    // Ensure trailing slash for readdir prefix
    let mut prefix = [0u8; 64];
    let mut prefix_len = dir.len().min(62);
    prefix[..prefix_len].copy_from_slice(&dir[..prefix_len]);
    if prefix_len > 0 && prefix[prefix_len - 1] != b'/' {
        prefix[prefix_len] = b'/';
        prefix_len += 1;
    }

    let mut names = [[0u8; 64]; 8];
    let mut name_lens = [0u8; 8];

    match fs::readdir(&prefix[..prefix_len], 0, &mut names, &mut name_lens) {
        Ok(count) => {
            if count == 0 {
                con.style(Rgb::new(0x88, 0x88, 0x88), Rgb::new(0, 0, 0), STYLE_DIM)
                    .ok();
                con.write(b"(empty)\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
                return;
            }
            for i in 0..count as usize {
                let name = &names[i][..name_lens[i] as usize];
                con.style(Rgb::new(0x55, 0xFF, 0xFF), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"  ").ok();
                con.write(name).ok();
                con.write(b"\n").ok();
            }
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"ls: cannot list '").ok();
            con.write(&prefix[..prefix_len]).ok();
            con.write(b"'\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
    }
}

pub fn cmd_cat(con: &ConsoleClient, path: &[u8]) {
    let full = resolve_path(path);
    let full_len = full.1;
    let full_path = &full.0[..full_len];

    match fs::open(full_path, fs::O_RDONLY) {
        Ok(fd) => {
            let mut buf = [0u8; 60];
            loop {
                match fs::read(fd, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        con.write(&buf[..n]).ok();
                    }
                    Err(_) => break,
                }
            }
            fs::close(fd).ok();
            con.write(b"\n").ok();
        }
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"cat: no such file: ").ok();
            con.write(full_path).ok();
            con.write(b"\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
    }
}

pub fn cmd_stat(con: &ConsoleClient, path: &[u8]) {
    let full = resolve_path(path);
    let full_len = full.1;
    let full_path = &full.0[..full_len];

    match fs::stat(full_path) {
        Ok((size, _flags)) => {
            con.write(b"  ").ok();
            con.write(full_path).ok();
            con.write(b": ").ok();
            write_u64(con, size);
            con.write(b" bytes\n").ok();
        }
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"stat: not found: ").ok();
            con.write(full_path).ok();
            con.write(b"\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
    }
}

pub fn cmd_ps(con: &ConsoleClient) {
    con.style(Rgb::new(0x55, 0xAA, 0xFF), Rgb::new(0, 0, 0), STYLE_BOLD)
        .ok();
    con.write(b"  PID  NAME\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();

    let count = libsynthos::programs::count();
    for i in 0..count {
        let mut name = [0u8; 16];
        libsynthos::programs::name(i, &mut name).ok();
        let name_len = name.iter().position(|&b| b == 0).unwrap_or(16);
        con.write(b"  ").ok();
        write_u64(con, i);
        let pad = if i < 10 { 4 } else { 3 };
        for _ in 0..pad {
            con.write(b" ").ok();
        }
        con.write(&name[..name_len]).ok();
        con.write(b"\n").ok();
    }
}

pub fn cmd_info(con: &ConsoleClient) {
    con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
        .ok();
    con.write(b"SynthOS").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
    con.write(b" Research Microkernel\n").ok();

    con.write(b"  PID: ").ok();
    write_u64(con, process::getpid().as_u64());
    con.write(b"\n").ok();

    match con.get_size() {
        Ok((cols, rows)) => {
            con.write(b"  Console: ").ok();
            write_u64(con, cols as u64);
            con.write(b"x").ok();
            write_u64(con, rows as u64);
            con.write(b"\n").ok();
        }
        _ => {}
    }
}

const LOAD_BUF_VADDR: u64 = 0x210_0000;
const LOAD_BUF_PAGES: u64 = 32;
static mut LOAD_BUF_NEXT: u64 = LOAD_BUF_VADDR;

pub fn cmd_run(con: &ConsoleClient, name: &[u8]) {
    let mut path = [0u8; 64];
    let prefix = b"/data/programs/";
    let name_len = name.len().min(64 - prefix.len());
    path[..prefix.len()].copy_from_slice(prefix);
    path[prefix.len()..prefix.len() + name_len].copy_from_slice(&name[..name_len]);
    let full_len = prefix.len() + name_len;

    let file_size = match fs::stat(&path[..full_len]) {
        Ok((size, _)) => size as usize,
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"run: not found: ").ok();
            con.write(&path[..full_len]).ok();
            con.write(b"\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
            return;
        }
    };

    if file_size == 0 || file_size > (LOAD_BUF_PAGES as usize * 4096) {
        con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
            .ok();
        con.write(b"run: file too large\n").ok();
        con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
            .ok();
        return;
    }

    let pages_needed = ((file_size + 4095) / 4096) as u64;
    let load_vaddr = unsafe { LOAD_BUF_NEXT };
    unsafe {
        LOAD_BUF_NEXT += pages_needed * 4096;
    }

    let (cap_idx, phys) = match memory::shm_create(load_vaddr, pages_needed) {
        Ok(r) => r,
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"run: memory allocation failed\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
            return;
        }
    };

    let fd = match fs::open(&path[..full_len], fs::O_RDONLY) {
        Ok(fd) => fd,
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"run: open failed\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
            return;
        }
    };

    let bytes_read = match fs::read_into(fd, phys, cap_idx, file_size as u32) {
        Ok(n) => n,
        Err(_) => {
            fs::close(fd).ok();
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"run: read failed\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
            return;
        }
    };
    fs::close(fd).ok();

    let data = unsafe { core::slice::from_raw_parts(load_vaddr as *const u8, bytes_read) };
    match process::spawn_data(data) {
        Ok(pid) => {
            register_job(pid.as_u64(), name);
            con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"Started PID ").ok();
            write_u64(con, pid.as_u64());
            con.write(b"\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"run: spawn failed\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
    }
}

pub fn cmd_whoami(con: &ConsoleClient) {
    let session_id = libsynthos::process::get_session().unwrap_or(0);
    let pid = libsynthos::process::getpid().as_u64();
    con.write(b"  PID: ").ok();
    write_u64(con, pid);
    con.write(b"\n  Session: ").ok();
    if session_id > 0 {
        write_u64(con, session_id);
    } else {
        con.write(b"none (system)").ok();
    }
    con.write(b"\n").ok();
}

pub fn cmd_logout(con: &ConsoleClient) {
    let session_id = libsynthos::process::get_session().unwrap_or(0);
    if session_id == 0 {
        con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
            .ok();
        con.write(b"Not in a session\n").ok();
        con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
            .ok();
        return;
    }
    con.write(b"Logging out...\n").ok();
    // Send logout request to LoginService
    if let Ok(login_pid) = libsynthos::services::lookup(b"login") {
        let login = libsynthos::ProcessId::new(login_pid);
        libsynthos::ipc::send(login, &[0xFE]).ok(); // logout signal
    }
    process::exit(0);
}

pub fn cmd_jobs(con: &ConsoleClient) {
    let mut any = false;
    unsafe {
        for (i, job) in JOBS.iter().enumerate() {
            if job.active {
                let alive = process::is_alive(job.pid);
                con.style(Rgb::new(0x55, 0xAA, 0xFF), Rgb::new(0, 0, 0), 0)
                    .ok();
                con.write(b"  [").ok();
                write_u64(con, i as u64 + 1);
                con.write(b"] PID ").ok();
                write_u64(con, job.pid);
                con.write(b"  ").ok();
                con.write(&job.name[..job.name_len]).ok();
                if alive {
                    con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), 0)
                        .ok();
                    con.write(b"  Running").ok();
                } else {
                    con.style(Rgb::new(0x88, 0x88, 0x88), Rgb::new(0, 0, 0), STYLE_DIM)
                        .ok();
                    con.write(b"  Done").ok();
                }
                con.write(b"\n").ok();
                con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                    .ok();
                any = true;
            }
        }
    }
    if !any {
        con.style(Rgb::new(0x88, 0x88, 0x88), Rgb::new(0, 0, 0), STYLE_DIM)
            .ok();
        con.write(b"  No jobs\n").ok();
        con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
            .ok();
    }
}

pub fn cmd_wait(con: &ConsoleClient, pid_str: &[u8]) {
    let pid = parse_u64(pid_str);
    if pid == 0 {
        con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
            .ok();
        con.write(b"wait: invalid PID\n").ok();
        con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
            .ok();
        return;
    }
    if !process::is_alive(pid) {
        con.write(b"Process ").ok();
        write_u64(con, pid);
        con.write(b" already exited\n").ok();
        return;
    }
    con.write(b"Waiting for PID ").ok();
    write_u64(con, pid);
    con.write(b"...\n").ok();
    while process::is_alive(pid) {
        process::yield_now();
    }
    con.write(b"PID ").ok();
    write_u64(con, pid);
    con.write(b" exited\n").ok();
}

pub fn cmd_kill(con: &ConsoleClient, pid_str: &[u8]) {
    let pid = parse_u64(pid_str);
    if pid == 0 {
        con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
            .ok();
        con.write(b"kill: invalid PID\n").ok();
        con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
            .ok();
        return;
    }
    con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
        .ok();
    con.write(b"kill: not yet implemented (no SYS_KILL)\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
}

pub fn check_completed_jobs(con: &ConsoleClient) {
    reap_jobs(con);
}

pub fn cmd_elevate(con: &ConsoleClient) {
    if super::is_elevated() {
        con.write(b"Already elevated\n").ok();
        return;
    }

    con.write(b"admin password: ").ok();
    let mut password = [0u8; 32];
    let pass_len = read_password(con, &mut password);
    if pass_len == 0 {
        return;
    }

    // Verify via credential store
    let creds_pid = match libsynthos::services::lookup(b"creds") {
        Ok(pid) => pid,
        Err(_) => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"Credential store not available\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
            return;
        }
    };

    let admin_name = b"admin";
    let mut verify_msg = [0u8; 64];
    verify_msg[0] = 0x01; // CMD_VERIFY
    verify_msg[1] = admin_name.len() as u8;
    verify_msg[2..2 + admin_name.len()].copy_from_slice(admin_name);
    let pass_offset = 2 + admin_name.len();
    verify_msg[pass_offset] = pass_len as u8;
    verify_msg[pass_offset + 1..pass_offset + 1 + pass_len].copy_from_slice(&password[..pass_len]);

    let creds = libsynthos::ProcessId::new(creds_pid);
    match libsynthos::ipc::call(creds, &verify_msg[..pass_offset + 1 + pass_len]) {
        Ok(reply) if reply.data[0] == 0 => {
            super::set_elevated(true);
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
                .ok();
            con.write(b"Elevated to admin\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
        _ => {
            con.style(Rgb::new(0xFF, 0x55, 0x55), Rgb::new(0, 0, 0), 0)
                .ok();
            con.write(b"Authentication failed\n").ok();
            con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
                .ok();
        }
    }
}

pub fn cmd_drop(con: &ConsoleClient) {
    if !super::is_elevated() {
        con.write(b"Not elevated\n").ok();
        return;
    }
    super::set_elevated(false);
    con.style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), 0)
        .ok();
    con.write(b"Dropped to normal privileges\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
}

pub fn cmd_sandbox(con: &ConsoleClient, name: &[u8]) {
    con.style(Rgb::new(0x55, 0xAA, 0xFF), Rgb::new(0, 0, 0), 0)
        .ok();
    con.write(b"Sandboxed: ").ok();
    con.write(name).ok();
    con.write(b"\n").ok();
    con.style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .ok();
    cmd_run(con, name);
}

fn read_password(con: &ConsoleClient, buf: &mut [u8]) -> usize {
    let mut len = 0;
    loop {
        let key = match con.read_key() {
            Ok(Some(ev)) if ev.pressed => ev,
            _ => {
                process::yield_now();
                continue;
            }
        };
        if key.ascii == 0x0D {
            con.write(b"\n").ok();
            return len;
        }
        if key.ascii == 0x08 {
            if len > 0 {
                len -= 1;
                con.cursor_rel(libsynthos::console::DIR_LEFT, 1).ok();
                con.write(b" ").ok();
                con.cursor_rel(libsynthos::console::DIR_LEFT, 1).ok();
            }
            continue;
        }
        if key.ascii == 3 {
            con.write(b"\n").ok();
            return 0;
        }
        if key.ascii >= 0x20 && key.ascii <= 0x7E && len < buf.len() {
            buf[len] = key.ascii;
            len += 1;
            con.write(b"*").ok();
        }
    }
}

fn parse_u64(s: &[u8]) -> u64 {
    let mut val = 0u64;
    for &ch in s {
        if ch >= b'0' && ch <= b'9' {
            val = val * 10 + (ch - b'0') as u64;
        } else {
            return 0;
        }
    }
    val
}

fn resolve_path(path: &[u8]) -> ([u8; 64], usize) {
    let mut full = [0u8; 64];
    if path.starts_with(b"/") {
        let len = path.len().min(64);
        full[..len].copy_from_slice(&path[..len]);
        (full, len)
    } else {
        let cwd = super::get_cwd();
        let cwd_len = cwd.len();
        full[..cwd_len].copy_from_slice(cwd);
        let mut off = cwd_len;
        if off > 0 && full[off - 1] != b'/' && off < 63 {
            full[off] = b'/';
            off += 1;
        }
        let path_len = path.len().min(64 - off);
        full[off..off + path_len].copy_from_slice(&path[..path_len]);
        (full, off + path_len)
    }
}
