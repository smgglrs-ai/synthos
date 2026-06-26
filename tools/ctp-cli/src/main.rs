use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const CTP_VERSION: u16 = 1;
const CTRL_HELLO: u8 = 0x01;
const CTRL_HELLO_REPLY: u8 = 0x02;
const CTRL_TOKEN: u8 = 0x03;
const CTRL_TOKEN_ACCEPT: u8 = 0x04;
const CTRL_TOKEN_REJECT: u8 = 0x05;
const CTRL_DISCONNECT: u8 = 0x08;

const CHANNEL_CONTROL: u8 = 0;
const CHANNEL_IPC: u8 = 1;

const IPC_REQUEST: u8 = 0x10;
const IPC_RESPONSE: u8 = 0x11;

const MAX_TOKEN_SUBJECT: usize = 32;

#[derive(Parser)]
#[command(name = "ctp", about = "CTP client — connect to SynthOS")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Perform CTP handshake and show server info
    Hello {
        /// Host:port to connect to
        #[arg(default_value = "localhost:17778")]
        target: String,
    },
    /// Connect, authenticate, and send an IPC command to a service
    Ipc {
        /// Host:port
        #[arg(default_value = "localhost:17778")]
        target: String,
        /// Subject name for capability token
        #[arg(short, long, default_value = "cli_user")]
        subject: String,
        /// Service to call (e.g., "blk0")
        #[arg(short = 'S', long)]
        service: String,
        /// IPC command byte (hex, e.g., "03" for BLK_CMD_CAPACITY)
        #[arg(short, long)]
        cmd: String,
    },
    /// Full session: handshake + token + IPC + disconnect
    Session {
        /// Host:port
        #[arg(default_value = "localhost:17778")]
        target: String,
        /// Subject name
        #[arg(short, long, default_value = "cli_user")]
        subject: String,
        /// Services to request access to (comma-separated)
        #[arg(short = 'S', long, default_value = "blk0")]
        services: String,
    },
}

fn send_frame(stream: &mut TcpStream, channel: u8, payload: &[u8]) -> Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(1 + payload.len());
    frame.push(channel);
    frame.extend_from_slice(payload);
    stream.write_all(&frame).context("send frame")?;
    stream.flush()?;

    let mut buf = [0u8; 256];
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let n = stream.read(&mut buf).context("read response")?;
    Ok(buf[..n].to_vec())
}

fn do_hello(stream: &mut TcpStream) -> Result<()> {
    let mut hello = vec![0u8; 35];
    hello[0] = CTRL_HELLO;
    hello[1] = CTP_VERSION as u8;
    hello[2] = (CTP_VERSION >> 8) as u8;

    let reply = send_frame(stream, CHANNEL_CONTROL, &hello)?;
    if reply.is_empty() {
        bail!("no response");
    }
    if reply[0] != CTRL_HELLO_REPLY {
        bail!("unexpected response: 0x{:02x}", reply[0]);
    }
    let version = u16::from_le_bytes([reply[1], reply[2]]);
    println!("  HELLO_REPLY: version={}", version);
    println!("  Server random: {:02x?}", &reply[3..reply.len().min(35)]);
    Ok(())
}

fn do_token(stream: &mut TcpStream, subject: &str, services: &[&str]) -> Result<()> {
    let mut token = vec![0u8; 1 + MAX_TOKEN_SUBJECT + 1 + services.len() * 16];
    token[0] = CTRL_TOKEN;

    let subj_bytes = subject.as_bytes();
    let subj_len = subj_bytes.len().min(MAX_TOKEN_SUBJECT);
    token[1..1 + subj_len].copy_from_slice(&subj_bytes[..subj_len]);

    token[1 + MAX_TOKEN_SUBJECT] = services.len() as u8;
    let svc_start = 1 + MAX_TOKEN_SUBJECT + 1;
    for (i, svc) in services.iter().enumerate() {
        let svc_bytes = svc.as_bytes();
        let svc_len = svc_bytes.len().min(16);
        let off = svc_start + i * 16;
        token[off..off + svc_len].copy_from_slice(&svc_bytes[..svc_len]);
    }

    let reply = send_frame(stream, CHANNEL_CONTROL, &token)?;
    if reply.is_empty() {
        bail!("no response");
    }
    match reply[0] {
        CTRL_TOKEN_ACCEPT => {
            println!("  TOKEN_ACCEPT: session={}", reply.get(1).copied().unwrap_or(0));
        }
        CTRL_TOKEN_REJECT => {
            let reason = reply.get(1).copied().unwrap_or(0);
            bail!("TOKEN_REJECT: reason=0x{:02x}", reason);
        }
        other => bail!("unexpected: 0x{:02x}", other),
    }
    Ok(())
}

fn do_ipc(stream: &mut TcpStream, service: &str, cmd_byte: u8) -> Result<()> {
    let mut ipc_req = vec![0u8; 18];
    ipc_req[0] = IPC_REQUEST;
    let svc_bytes = service.as_bytes();
    let svc_len = svc_bytes.len().min(16);
    ipc_req[1..1 + svc_len].copy_from_slice(&svc_bytes[..svc_len]);
    ipc_req[17] = cmd_byte;

    let reply = send_frame(stream, CHANNEL_IPC, &ipc_req)?;
    if reply.is_empty() {
        bail!("no response");
    }
    if reply[0] == IPC_RESPONSE {
        let status = reply.get(1).copied().unwrap_or(0xFF);
        match status {
            0x00 => {
                println!("  IPC OK: {} bytes payload", reply.len() - 2);
                if reply.len() > 2 {
                    println!("  Data: {:02x?}", &reply[2..reply.len().min(18)]);
                }
            }
            0xFD => println!("  IPC DENIED: service not in token scope"),
            0xFE => println!("  IPC ERROR: service not found"),
            other => println!("  IPC ERROR: status=0x{:02x}", other),
        }
    } else {
        println!("  Unexpected response: 0x{:02x}", reply[0]);
    }
    Ok(())
}

fn do_disconnect(stream: &mut TcpStream) -> Result<()> {
    send_frame(stream, CHANNEL_CONTROL, &[CTRL_DISCONNECT]).ok();
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Hello { target } => {
            println!("Connecting to {}...", target);
            let mut stream = TcpStream::connect(&target)
                .context(format!("connect to {}", target))?;
            println!("Connected.");
            do_hello(&mut stream)?;
        }
        Commands::Ipc { target, subject, service, cmd } => {
            let cmd_byte = u8::from_str_radix(&cmd, 16)
                .context("cmd must be hex (e.g., '03')")?;

            println!("Connecting to {}...", target);
            let mut stream = TcpStream::connect(&target)
                .context(format!("connect to {}", target))?;
            println!("Connected.");

            println!("Handshake...");
            do_hello(&mut stream)?;

            println!("Authenticating as '{}' with service '{}'...", subject, service);
            do_token(&mut stream, &subject, &[&service])?;

            println!("IPC to '{}' cmd=0x{:02x}...", service, cmd_byte);
            do_ipc(&mut stream, &service, cmd_byte)?;

            do_disconnect(&mut stream)?;
            println!("Disconnected.");
        }
        Commands::Session { target, subject, services } => {
            let svc_list: Vec<&str> = services.split(',').collect();

            println!("Connecting to {}...", target);
            let mut stream = TcpStream::connect(&target)
                .context(format!("connect to {}", target))?;
            println!("Connected.");

            println!("Handshake...");
            do_hello(&mut stream)?;

            println!("Authenticating as '{}' with services {:?}...", subject, svc_list);
            do_token(&mut stream, &subject, &svc_list)?;

            println!("Session established. Services: {:?}", svc_list);
            do_disconnect(&mut stream)?;
            println!("Disconnected.");
        }
    }

    Ok(())
}
