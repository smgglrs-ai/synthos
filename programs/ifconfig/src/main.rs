//! ifconfig — display network interface configuration

#![no_std]
#![no_main]

use libsynthos::net::NetClient;
use libsynthos::{print, process};

fn print_ip(ip: &[u8; 4]) {
    for i in 0..4 {
        print::u64(ip[i] as u64);
        if i < 3 {
            process::debug_print(b".").ok();
        }
    }
}

fn print_mac(mac: &[u8; 6]) {
    for i in 0..6 {
        let hi = mac[i] >> 4;
        let lo = mac[i] & 0x0F;
        let hex = |n: u8| if n < 10 { b'0' + n } else { b'a' + n - 10 };
        process::debug_print(&[hex(hi), hex(lo)]).ok();
        if i < 5 {
            process::debug_print(b":").ok();
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let client = match NetClient::connect() {
        Ok(c) => c,
        Err(_) => {
            print::str(b"ifconfig: cannot connect to net0\n");
            process::exit(1);
        }
    };

    match client.info() {
        Ok(info) => {
            print::str(b"net0: flags=<UP");
            if info.link_up {
                print::str(b",RUNNING");
            }
            print::str(b">\n");

            print::str(b"      inet ");
            print_ip(&info.ip);
            print::str(b"\n");

            print::str(b"      ether ");
            print_mac(&info.mac);
            print::str(b"\n");

            print::str(b"      status: ");
            if info.link_up {
                print::str(b"active\n");
            } else {
                print::str(b"no carrier\n");
            }
        }
        Err(_) => {
            print::str(b"ifconfig: failed to get interface info\n");
        }
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"ifconfig: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
