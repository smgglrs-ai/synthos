use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        eprintln!("Usage: {} <kernel-binary-path> [--run]", args[0]);
        std::process::exit(1);
    }

    let kernel_path = PathBuf::from(&args[1]);
    let should_run = args.get(2).map_or(false, |arg| arg == "--run");

    if !kernel_path.exists() {
        eprintln!("Kernel binary not found: {}", kernel_path.display());
        std::process::exit(1);
    }

    println!("Creating bootloader 0.11 disk image for: {}", kernel_path.display());

    // Create disk image using bootloader 0.11
    match create_disk_image(&kernel_path) {
        Ok(disk_path) => {
            println!("✅ Disk image created: {}", disk_path.display());

            if should_run {
                run_qemu(&disk_path);
            } else {
                println!("Run with --run to boot in QEMU");
            }
        }
        Err(e) => {
            eprintln!("❌ Failed to create disk image: {}", e);
            std::process::exit(1);
        }
    }
}

fn create_disk_image(kernel_path: &PathBuf) -> Result<PathBuf, Box<dyn std::error::Error>> {
    use bootloader::{DiskImageBuilder, BiosBootMethod};

    let output_dir = kernel_path.parent().unwrap().join("disk-images");
    std::fs::create_dir_all(&output_dir)?;

    let disk_path = output_dir.join("synthos-catalyst.img");

    println!("Building BIOS bootable disk...");

    // Create BIOS disk image
    let mut builder = DiskImageBuilder::new(kernel_path.clone());
    builder.set_boot_method(BiosBootMethod::Legacy);

    let disk_image = builder.create_disk_image(&disk_path)?;

    println!("Disk image size: {} bytes", std::fs::metadata(&disk_path)?.len());

    Ok(disk_path)
}

fn run_qemu(disk_path: &PathBuf) {
    println!("🚀 Starting QEMU with SynthOS...");
    println!("Press Ctrl+A, X to exit QEMU");
    println!("Serial output will appear below:");
    println!("=" .repeat(50));

    let mut cmd = Command::new("qemu-system-x86_64");
    cmd.arg("-drive")
       .arg(format!("format=raw,file={}", disk_path.display()))
       .arg("-serial")
       .arg("stdio")
       .arg("-device")
       .arg("isa-debug-exit,iobase=0xf4,iosize=0x04")
       .arg("-display")
       .arg("none")
       .arg("-m")
       .arg("64M")
       .arg("-no-reboot")
       .arg("-no-shutdown");

    let status = cmd.status().expect("Failed to run QEMU");

    if !status.success() {
        eprintln!("QEMU exited with status: {}", status);
    } else {
        println!("QEMU exited successfully");
    }
}