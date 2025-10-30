//! Polymer Linker - Converts ELF object files to Polymer binary format
//!
//! Usage:
//!   polymer-link [OPTIONS] <input.o> -o <output.poly>

mod builder;
mod elf_parser;
mod format;
mod signing;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "polymer-link")]
#[command(about = "Linker for Polymer binary format", long_about = None)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Link ELF object files into Polymer binary
    Link {
        /// Input object files (.o)
        #[arg(required = true)]
        inputs: Vec<PathBuf>,

        /// Output Polymer binary (.poly)
        #[arg(short, long)]
        output: PathBuf,

        /// Sign with Dilithium2 (requires secret key)
        #[arg(short, long)]
        sign: Option<PathBuf>,

        /// Stack size in bytes (default: 1MB)
        #[arg(long, default_value = "1048576")]
        stack_size: u64,

        /// Maximum heap size in bytes (default: 16MB)
        #[arg(long, default_value = "16777216")]
        heap_max: u64,

        /// Memory limit in bytes (default: 64MB)
        #[arg(long, default_value = "67108864")]
        memory_limit: u64,
    },

    /// Generate a new Dilithium2 keypair
    Keygen {
        /// Output public key file
        #[arg(short, long, default_value = "signing.pub")]
        pubkey: PathBuf,

        /// Output secret key file
        #[arg(short, long, default_value = "signing.key")]
        seckey: PathBuf,
    },

    /// Verify a signed Polymer binary
    Verify {
        /// Polymer binary to verify
        binary: PathBuf,

        /// Public key file
        #[arg(short, long)]
        pubkey: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Link {
            inputs,
            output,
            sign,
            stack_size,
            heap_max,
            memory_limit,
        } => {
            link_command(inputs, output, sign, stack_size, heap_max, memory_limit)?;
        }
        Commands::Keygen { pubkey, seckey } => {
            keygen_command(pubkey, seckey)?;
        }
        Commands::Verify { binary, pubkey } => {
            verify_command(binary, pubkey)?;
        }
    }

    Ok(())
}

fn link_command(
    inputs: Vec<PathBuf>,
    output: PathBuf,
    sign_key: Option<PathBuf>,
    stack_size: u64,
    heap_max: u64,
    memory_limit: u64,
) -> Result<()> {
    eprintln!("Polymer Linker v{}", env!("CARGO_PKG_VERSION"));
    eprintln!();
    eprintln!("Linking {} object file(s)...", inputs.len());

    // Read all input files
    let mut object_files = Vec::new();
    for input in &inputs {
        let data = fs::read(input)
            .with_context(|| format!("Failed to read {}", input.display()))?;
        eprintln!("  Input: {} ({} bytes)", input.display(), data.len());
        object_files.push(data);
    }

    // Parse and merge object files
    eprintln!();
    let object_refs: Vec<&[u8]> = object_files.iter().map(|v| v.as_slice()).collect();
    let sections = elf_parser::merge_object_files(&object_refs)?;

    // Build Polymer binary
    eprintln!();
    eprintln!("Building Polymer binary...");

    let resources = format::ResourceSection {
        stack_size,
        heap_max,
        execution_quantum: 10_000, // 10ms default
        memory_limit,
        ipc_queue_depth: 16,
        open_capabilities_max: 64,
    };

    let binary = builder::PolymerBuilder::from_elf(&sections)
        .resources(resources)
        .build()?;

    // Sign if requested
    let final_binary = if let Some(key_path) = sign_key {
        eprintln!();
        eprintln!("Signing with Dilithium2...");

        let secret_key = signing::load_secret_key(&key_path)?;
        let signature = signing::sign_binary(&binary, &secret_key)?;

        // Derive public key from secret key (Dilithium2 supports this)
        let (public_key, _) = signing::generate_keypair(); // TODO: Extract from secret key properly

        signing::add_signature_to_binary(binary, &signature, &public_key)?
    } else {
        eprintln!();
        eprintln!("Warning: Binary is not signed. Use --sign to add Dilithium2 signature.");
        binary
    };

    // Write output
    fs::write(&output, &final_binary)
        .with_context(|| format!("Failed to write {}", output.display()))?;

    eprintln!();
    eprintln!("✓ Successfully created Polymer binary:");
    eprintln!("  Output: {}", output.display());
    eprintln!("  Size: {} bytes", final_binary.len());

    Ok(())
}

fn keygen_command(pubkey_path: PathBuf, seckey_path: PathBuf) -> Result<()> {
    eprintln!("Generating Dilithium2 keypair...");
    eprintln!("This may take a moment...");
    eprintln!();

    let (public_key, secret_key) = signing::generate_keypair();

    signing::save_keypair(&pubkey_path, &seckey_path, &public_key, &secret_key)?;

    eprintln!();
    eprintln!("✓ Keypair generated successfully!");
    eprintln!();
    eprintln!("Keep the secret key file ({}) secure!", seckey_path.display());
    eprintln!("The public key ({}) can be distributed.", pubkey_path.display());

    Ok(())
}

fn verify_command(binary_path: PathBuf, pubkey_path: PathBuf) -> Result<()> {
    eprintln!("Verifying Polymer binary signature...");

    // Read binary
    let binary_data = fs::read(&binary_path)
        .with_context(|| format!("Failed to read {}", binary_path.display()))?;

    // Read public key
    let public_key = signing::load_public_key(&pubkey_path)?;

    eprintln!("  Binary: {} ({} bytes)", binary_path.display(), binary_data.len());
    eprintln!("  Public key: {}", pubkey_path.display());

    // TODO: Extract signature from binary and verify
    eprintln!();
    eprintln!("Note: Full verification not yet implemented.");
    eprintln!("This requires extracting the signature section from the Polymer binary.");

    Ok(())
}
