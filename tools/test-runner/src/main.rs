use anyhow::{Context, Result};
use colored::*;
use regex::Regex;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

fn main() -> Result<()> {
    println!(
        "{}",
        "Starting Catalyst Integration Test Runner...".blue().bold()
    );

    // 1. Prepare the command
    // We call the existing shell script but pass a flag to skip the build steps
    // The script must be modified to accept --no-build and --headless
    let mut child = Command::new("./test-catalyst-boot.sh")
        .arg("--no-build")
        .arg("--headless")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped()) // Capture stderr too to see build errors if any
        .spawn()
        .context("Failed to execute ./test-catalyst-boot.sh")?;

    let stdout = child.stdout.take().expect("Failed to capture stdout");
    let reader = BufReader::new(stdout);

    // 2. Watch output for success/failure signals
    let mut success = false;
    let mut panic_detected = false;

    // Regex for success (Kernel reached boot point or test passed)
    let boot_success_pattern = Regex::new(r"(BOOTR|ALL TESTS PASSED)")?;
    // Regex for failure (Kernel panic or CPU exception)
    let panic_pattern = Regex::new(r"(?i)(panic|exception|fault|error:)")?;

    println!("{}", "Waiting for QEMU output... (Timeout: 30s)".yellow());

    // We need a separate thread or non-blocking read to handle timeout properly
    // while streaming output. For simplicity in this MVP, we'll use the
    // fact that the shell script pipes QEMU serial to stdout.

    // NOTE: Because we are reading line-by-line, if QEMU hangs without output,
    // we might block here. However, the `wait_timeout` below handles the process level.
    // A more robust version would use a separate thread for reading I/O.

    // For this version, we will trust wait_timeout to kill the process,
    // and we'll just read what we can.

    for line in reader.lines() {
        match line {
            Ok(l) => {
                println!("[QEMU] {}", l); // Echo output for debugging

                // Strip ANSI codes for matching (simple approach)
                let plain_line = l.replace("\u{1b}[", "");

                if plain_line.contains("ALL TESTS PASSED") || plain_line.contains("BOOTR") {
                    println!("\n{}", "✓ BOOT SUCCESS CONFIRMED".green().bold());
                    success = true;
                    break;
                }

                if panic_pattern.is_match(&l) {
                    println!(
                        "\n{} (Matched line: '{}')",
                        "✗ KERNEL PANIC DETECTED".red().bold(),
                        l.trim()
                    );
                    panic_detected = true;
                    break;
                }
            }
            Err(e) => eprintln!("Error reading line: {}", e),
        }
    }

    // 3. Handle Timeout / cleanup
    let timeout = Duration::from_secs(30);
    match child.wait_timeout(timeout)? {
        Some(status) => {
            // Process exited on its own
            if success {
                println!("Test exited successfully with status: {}", status);
                std::process::exit(0);
            } else if panic_detected {
                println!("Test failed (Panic detected). Status: {}", status);
                std::process::exit(1);
            } else {
                // Exited but we didn't see the success message
                println!("{}", "Test exited but 'BOOTR' signal was missing.".red());
                std::process::exit(1);
            }
        }
        None => {
            // Timeout occurred
            if success {
                // We saw success but it didn't exit. That's okay for a kernel.
                println!("{}", "Success detected, killing QEMU...".green());
                child.kill()?;
                child.wait()?;
                std::process::exit(0);
            } else {
                println!(
                    "{}",
                    "TIMEOUT: Kernel failed to boot within 30s".red().bold()
                );
                child.kill()?;
                child.wait()?;
                std::process::exit(1);
            }
        }
    }
}
