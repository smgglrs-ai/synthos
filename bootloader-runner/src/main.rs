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

    println!(
        "Creating bootloader 0.11 disk image for: {}",
        kernel_path.display()
    );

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
    use bootloader::DiskImageBuilder;

    let output_dir = kernel_path.parent().unwrap().join("disk-images");
    std::fs::create_dir_all(&output_dir)?;

    let disk_path = output_dir.join("synthos-catalyst.img");

    println!("Building BIOS bootable disk...");

    // Create BIOS disk image
    let builder = DiskImageBuilder::new(kernel_path.clone());

    builder.create_bios_image(&disk_path)?;

    println!(
        "Disk image size: {} bytes",
        std::fs::metadata(&disk_path)?.len()
    );

    Ok(disk_path)
}

fn run_qemu(disk_path: &PathBuf) {
    println!("🚀 Starting QEMU with SynthOS...");
    println!("Serial output will appear below:");
    println!("{}", "=".repeat(50));

    // Note: We inherit stdin/stdout/stderr so QEMU serial output appears directly
    // QEMU will exit via isa-debug-exit device when kernel calls exit_qemu()
    let status = Command::new("qemu-system-x86_64")
        .arg("-drive")
        .arg(format!("format=raw,file={}", disk_path.display()))
        .arg("-serial")
        .arg("stdio")
        .arg("-device")
        .arg("isa-debug-exit,iobase=0xf4,iosize=0x04")
        .arg("-display")
        .arg("none")
        .arg("-m")
        .arg("64M")
        .status()
        .expect("Failed to run QEMU");

    // isa-debug-exit returns (value << 1) | 1
    // So success (0x10) becomes 33, failure (0x11) becomes 35
    match status.code() {
        Some(33) => println!("\n✅ Kernel exited successfully"),
        Some(35) => {
            eprintln!("\n❌ Kernel exited with failure");
            std::process::exit(1);
        }
        Some(code) => eprintln!("\n⚠️  QEMU exited with unexpected code: {}", code),
        None => eprintln!("\n⚠️  QEMU terminated by signal"),
    }
}
