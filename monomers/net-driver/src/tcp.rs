//! TCP stack — smoltcp integration as a datapath graph node
//!
//! Wraps smoltcp's Interface + SocketSet inside the net-driver.
//! TCP packets from the NIC are fed to smoltcp, which manages
//! connection state, retransmission, and flow control.
//!
//! Applications interact via IPC commands:
//!   TCP_LISTEN(port) → start listening
//!   TCP_ACCEPT → get connected socket handle
//!   TCP_READ(handle) → read data
//!   TCP_WRITE(handle, data) → write data
//!   TCP_CLOSE(handle) → close connection

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, IpCidr, Ipv4Address, Ipv4Cidr};

use crate::igb::IgbNic;

pub const TCP_CMD_LISTEN: u8 = 0x10;
pub const TCP_CMD_ACCEPT: u8 = 0x11;
pub const TCP_CMD_READ: u8 = 0x12;
pub const TCP_CMD_WRITE: u8 = 0x13;
pub const TCP_CMD_CLOSE: u8 = 0x14;
pub const TCP_CMD_STATUS: u8 = 0x15;
pub const TCP_NOTIFY_DATA: u8 = 0xA0;

const MAX_TCP_SOCKETS: usize = 4;

// Static buffers for TCP socket rx/tx (4KB each)
static mut TCP_RX_BUF_0: [u8; 4096] = [0; 4096];
static mut TCP_TX_BUF_0: [u8; 4096] = [0; 4096];
static mut TCP_RX_BUF_1: [u8; 4096] = [0; 4096];
static mut TCP_TX_BUF_1: [u8; 4096] = [0; 4096];
static mut TCP_RX_BUF_2: [u8; 4096] = [0; 4096];
static mut TCP_TX_BUF_2: [u8; 4096] = [0; 4096];
static mut TCP_RX_BUF_3: [u8; 4096] = [0; 4096];
static mut TCP_TX_BUF_3: [u8; 4096] = [0; 4096];

/// Pending frame for smoltcp Device trait
struct PendingFrame {
    data: [u8; 2048],
    len: usize,
    ready: bool,
}

impl PendingFrame {
    const fn new() -> Self {
        PendingFrame {
            data: [0; 2048],
            len: 0,
            ready: false,
        }
    }
}

static mut PENDING_RX: PendingFrame = PendingFrame::new();
static mut PENDING_TX: PendingFrame = PendingFrame::new();

struct SmolDevice;

struct SmolRxToken;
struct SmolTxToken;

impl Device for SmolDevice {
    type RxToken<'a> = SmolRxToken;
    type TxToken<'a> = SmolTxToken;

    fn receive(&mut self, _timestamp: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let pending = unsafe { &PENDING_RX };
        if pending.ready {
            Some((SmolRxToken, SmolTxToken))
        } else {
            None
        }
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Self::TxToken<'_>> {
        Some(SmolTxToken)
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps.max_burst_size = Some(1);
        caps
    }
}

impl RxToken for SmolRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        let pending = unsafe { &mut PENDING_RX };
        let len = pending.len;
        pending.ready = false;
        f(&pending.data[..len])
    }
}

impl TxToken for SmolTxToken {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let pending = unsafe { &mut PENDING_TX };
        let result = f(&mut pending.data[..len]);
        pending.len = len;
        pending.ready = true;
        result
    }
}

pub struct TcpStack {
    iface: Interface,
    sockets: SocketSet<'static>,
    handles: [Option<SocketHandle>; MAX_TCP_SOCKETS],
    device: SmolDevice,
    initialized: bool,
}

impl TcpStack {
    pub fn new(mac: &[u8; 6], ip: [u8; 4]) -> Self {
        let hw_addr = EthernetAddress::from_bytes(mac);
        let ip_addr = IpCidr::Ipv4(Ipv4Cidr::new(
            Ipv4Address::new(ip[0], ip[1], ip[2], ip[3]),
            24,
        ));

        let mut config = Config::new(hw_addr.into());
        config.random_seed = 0x5501_7805;

        let mut device = SmolDevice;
        let mut iface = Interface::new(config, &mut device, Instant::from_millis(0));
        iface.update_ip_addrs(|addrs| {
            addrs.push(ip_addr).ok();
        });
        iface
            .routes_mut()
            .add_default_ipv4_route(Ipv4Address::new(10, 0, 2, 2))
            .ok();

        // Create socket set with static storage
        let mut sockets = SocketSet::new(unsafe {
            static mut SOCKET_STORAGE: [smoltcp::iface::SocketStorage<'static>; MAX_TCP_SOCKETS] =
                [smoltcp::iface::SocketStorage::EMPTY; MAX_TCP_SOCKETS];
            &mut SOCKET_STORAGE[..]
        });

        // Pre-create sockets with static buffers
        let mut handles = [None; MAX_TCP_SOCKETS];

        let h0 = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(unsafe { &mut TCP_RX_BUF_0[..] }),
            tcp::SocketBuffer::new(unsafe { &mut TCP_TX_BUF_0[..] }),
        ));
        handles[0] = Some(h0);

        let h1 = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(unsafe { &mut TCP_RX_BUF_1[..] }),
            tcp::SocketBuffer::new(unsafe { &mut TCP_TX_BUF_1[..] }),
        ));
        handles[1] = Some(h1);

        let h2 = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(unsafe { &mut TCP_RX_BUF_2[..] }),
            tcp::SocketBuffer::new(unsafe { &mut TCP_TX_BUF_2[..] }),
        ));
        handles[2] = Some(h2);

        let h3 = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(unsafe { &mut TCP_RX_BUF_3[..] }),
            tcp::SocketBuffer::new(unsafe { &mut TCP_TX_BUF_3[..] }),
        ));
        handles[3] = Some(h3);

        TcpStack {
            iface,
            sockets,
            handles,
            device,
            initialized: true,
        }
    }

    /// Feed a received Ethernet frame to smoltcp
    pub fn rx_frame(&mut self, frame: &[u8]) {
        let pending = unsafe { &mut PENDING_RX };
        let len = frame.len().min(2048);
        pending.data[..len].copy_from_slice(&frame[..len]);
        pending.len = len;
        pending.ready = true;
    }

    /// Poll smoltcp — process pending frames, advance timers.
    /// Returns one frame smoltcp wants to send, or None.
    /// Call repeatedly until None to drain all pending output.
    pub fn poll(&mut self, timestamp_ms: i64) -> Option<&[u8]> {
        // Check if there's already a pending TX from a previous poll
        let pending = unsafe { &PENDING_TX };
        if pending.ready {
            unsafe {
                PENDING_TX.ready = false;
            }
            return Some(&pending.data[..pending.len]);
        }

        let timestamp = Instant::from_millis(timestamp_ms);
        self.iface
            .poll(timestamp, &mut self.device, &mut self.sockets);

        let pending = unsafe { &PENDING_TX };
        if pending.ready {
            unsafe {
                PENDING_TX.ready = false;
            }
            Some(&pending.data[..pending.len])
        } else {
            None
        }
    }

    /// Listen on a TCP port. Returns socket index.
    pub fn listen(&mut self, port: u16) -> Option<u8> {
        for i in 0..MAX_TCP_SOCKETS {
            if let Some(handle) = self.handles[i] {
                let socket = self.sockets.get_mut::<tcp::Socket>(handle);
                if !socket.is_open() {
                    socket.abort();
                    socket.listen(port).ok()?;
                    return Some(i as u8);
                }
            }
        }
        None
    }

    /// Re-listen on a socket. Force-aborts any existing state.
    pub fn relisten(&mut self, idx: u8, port: u16) -> bool {
        if let Some(handle) = self.handles.get(idx as usize).copied().flatten() {
            let socket = self.sockets.get_mut::<tcp::Socket>(handle);
            socket.abort();
            // Poll to process the abort
            self.iface
                .poll(Instant::from_millis(0), &mut self.device, &mut self.sockets);
            let socket = self.sockets.get_mut::<tcp::Socket>(handle);
            socket.listen(port).is_ok()
        } else {
            false
        }
    }

    /// Check if a socket has an active connection that can exchange data
    pub fn is_active(&self, idx: u8) -> bool {
        if let Some(handle) = self.handles.get(idx as usize).copied().flatten() {
            let socket = self.sockets.get::<tcp::Socket>(handle);
            socket.is_active() && socket.may_recv()
        } else {
            false
        }
    }

    /// Check if a socket has data available to read
    pub fn can_recv(&self, idx: u8) -> bool {
        if let Some(handle) = self.handles.get(idx as usize).copied().flatten() {
            self.sockets.get::<tcp::Socket>(handle).can_recv()
        } else {
            false
        }
    }

    /// Read data from a TCP socket
    pub fn read(&mut self, idx: u8, buf: &mut [u8]) -> usize {
        if let Some(handle) = self.handles.get(idx as usize).copied().flatten() {
            let socket = self.sockets.get_mut::<tcp::Socket>(handle);
            if socket.can_recv() {
                match socket.recv_slice(buf) {
                    Ok(n) => n,
                    Err(_) => 0,
                }
            } else {
                0
            }
        } else {
            0
        }
    }

    /// Write data to a TCP socket
    pub fn write(&mut self, idx: u8, data: &[u8]) -> usize {
        if let Some(handle) = self.handles.get(idx as usize).copied().flatten() {
            let socket = self.sockets.get_mut::<tcp::Socket>(handle);
            if socket.can_send() {
                match socket.send_slice(data) {
                    Ok(n) => n,
                    Err(_) => 0,
                }
            } else {
                0
            }
        } else {
            0
        }
    }

    /// Close a TCP socket
    pub fn close(&mut self, idx: u8) {
        if let Some(handle) = self.handles.get(idx as usize).copied().flatten() {
            self.sockets.get_mut::<tcp::Socket>(handle).close();
        }
    }
}
