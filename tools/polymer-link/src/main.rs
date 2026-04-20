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

        /// Sign with Dilithium2 secret key
        #[arg(short, long)]
        sign: Option<PathBuf>,

        /// Public key for signing (default: <sign-path>.pub)
        #[arg(long)]
        sign_pubkey: Option<PathBuf>,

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

    /// Dump the structure of a Polymer binary
    Dump {
        /// Polymer binary to dump
        binary: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Link {
            inputs,
            output,
            sign,
            sign_pubkey,
            stack_size,
            heap_max,
            memory_limit,
        } => {
            link_command(inputs, output, sign, sign_pubkey, stack_size, heap_max, memory_limit)?;
        }
        Commands::Keygen { pubkey, seckey } => {
            keygen_command(pubkey, seckey)?;
        }
        Commands::Verify { binary, pubkey } => {
            verify_command(binary, pubkey)?;
        }
        Commands::Dump { binary } => {
            dump_command(binary)?;
        }
    }

    Ok(())
}

fn link_command(
    inputs: Vec<PathBuf>,
    output: PathBuf,
    sign_key: Option<PathBuf>,
    sign_pubkey: Option<PathBuf>,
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

        // Load the matching public key
        let pubkey_path = sign_pubkey.unwrap_or_else(|| {
            let mut p = key_path.clone();
            p.set_extension("pub");
            p
        });
        let public_key = signing::load_public_key(&pubkey_path)
            .with_context(|| format!("Public key required for signing. Expected at: {}", pubkey_path.display()))?;

        let signature = signing::sign_binary(&binary, &secret_key)?;

        // Verify the signature immediately to catch key mismatches
        if !signing::verify_signature(&binary, &signature, &public_key)? {
            anyhow::bail!("Self-verification failed: secret key does not match public key");
        }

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

    let binary_data = fs::read(&binary_path)
        .with_context(|| format!("Failed to read {}", binary_path.display()))?;

    let public_key = signing::load_public_key(&pubkey_path)?;

    eprintln!("  Binary: {} ({} bytes)", binary_path.display(), binary_data.len());
    eprintln!("  Public key: {}", pubkey_path.display());

    // The signed binary format is: original_binary || signature || pubkey
    // (see add_signature_to_binary in signing.rs)
    let total = binary_data.len();
    let trailer_size = signing::DILITHIUM2_SIG_SIZE + signing::DILITHIUM2_PUBKEY_SIZE;

    if total <= trailer_size {
        anyhow::bail!("Binary too small to contain a signature ({} bytes, need > {})",
                     total, trailer_size);
    }

    let original_end = total - trailer_size;
    let sig_start = original_end;
    let sig_end = sig_start + signing::DILITHIUM2_SIG_SIZE;

    let original_binary = &binary_data[..original_end];
    let signature = &binary_data[sig_start..sig_end];

    eprintln!("  Original binary: {} bytes", original_end);
    eprintln!("  Signature: {} bytes (offset {:#x})", signing::DILITHIUM2_SIG_SIZE, sig_start);

    match signing::verify_signature(original_binary, signature, &public_key)? {
        true => {
            eprintln!();
            eprintln!("✓ Signature is VALID");
            Ok(())
        }
        false => {
            eprintln!();
            eprintln!("✗ Signature is INVALID");
            anyhow::bail!("Signature verification failed")
        }
    }
}

fn dump_command(binary_path: PathBuf) -> Result<()> {
    use format::{Architecture, SectionType, HEADER_SIZE};

    println!("Dumping Polymer binary: {}", binary_path.display());
    println!();

    // Read binary
    let binary_data = fs::read(&binary_path)
        .with_context(|| format!("Failed to read {}", binary_path.display()))?;

    if binary_data.len() < HEADER_SIZE {
        anyhow::bail!("File too small to contain valid Polymer header ({} bytes)", binary_data.len());
    }

    // Parse header (little-endian)
    let mut offset = 0;
    let magic = u64::from_le_bytes(binary_data[offset..offset+8].try_into().unwrap()); offset += 8;
    let version_major = u16::from_le_bytes(binary_data[offset..offset+2].try_into().unwrap()); offset += 2;
    let version_minor = u16::from_le_bytes(binary_data[offset..offset+2].try_into().unwrap()); offset += 2;
    let format_flags = u32::from_le_bytes(binary_data[offset..offset+4].try_into().unwrap()); offset += 4;
    let arch_target = u16::from_le_bytes(binary_data[offset..offset+2].try_into().unwrap()); offset += 2;
    let section_count = u16::from_le_bytes(binary_data[offset..offset+2].try_into().unwrap()); offset += 2;
    let section_table_offset = u64::from_le_bytes(binary_data[offset..offset+8].try_into().unwrap()); offset += 8;
    let signature_offset = u64::from_le_bytes(binary_data[offset..offset+8].try_into().unwrap()); offset += 8;
    let entry_point_section = u16::from_le_bytes(binary_data[offset..offset+2].try_into().unwrap()); offset += 2;
    offset += 6; // padding
    let entry_point_offset = u64::from_le_bytes(binary_data[offset..offset+8].try_into().unwrap()); offset += 8;
    let required_capabilities = u32::from_le_bytes(binary_data[offset..offset+4].try_into().unwrap());

    if magic != format::POLYMER_MAGIC {
        anyhow::bail!("Invalid magic number: 0x{:016x} (expected 0x{:016x})",
            magic, format::POLYMER_MAGIC);
    }

    println!("=== HEADER ===");
    println!("Magic:                 0x{:016x} (\"POLYMER!\")", magic);
    println!("Version:               {}.{}", version_major, version_minor);
    println!("Format flags:          0x{:08x}", format_flags);

    let arch = Architecture::from_u16(arch_target)
        .unwrap_or(Architecture::Agnostic);
    println!("Architecture:          {:?} (0x{:04x})", arch, arch_target);

    println!("Section count:         {}", section_count);
    println!("Section table offset:  0x{:x}", section_table_offset);
    println!("Signature offset:      0x{:x}", signature_offset);
    println!("Entry point:           section {}, offset 0x{:x}",
        entry_point_section, entry_point_offset);
    println!("Required capabilities: 0x{:08x}", required_capabilities);
    println!();

    // Parse section table
    let section_table_start = section_table_offset as usize;
    const SECTION_ENTRY_SIZE: usize = 40; // SectionTableEntry size

    println!("=== SECTIONS ===");
    for i in 0..section_count {
        let entry_offset = section_table_start + (i as usize * SECTION_ENTRY_SIZE);

        if entry_offset + SECTION_ENTRY_SIZE > binary_data.len() {
            println!("Warning: Section {} table entry beyond file bounds", i);
            break;
        }

        // Parse section entry (little-endian)
        let mut offset = entry_offset;
        let section_type = u32::from_le_bytes(binary_data[offset..offset+4].try_into().unwrap()); offset += 4;
        let section_flags = u32::from_le_bytes(binary_data[offset..offset+4].try_into().unwrap()); offset += 4;
        let section_offset = u64::from_le_bytes(binary_data[offset..offset+8].try_into().unwrap()); offset += 8;
        let section_size = u64::from_le_bytes(binary_data[offset..offset+8].try_into().unwrap()); offset += 8;
        let virtual_addr = u64::from_le_bytes(binary_data[offset..offset+8].try_into().unwrap()); offset += 8;
        let section_align = u32::from_le_bytes(binary_data[offset..offset+4].try_into().unwrap()); offset += 4;
        let section_name_offset = u32::from_le_bytes(binary_data[offset..offset+4].try_into().unwrap());

        let section_type_str = SectionType::from_u32(section_type)
            .map(|st| format!("{:?}", st))
            .unwrap_or_else(|| format!("Unknown(0x{:x})", section_type));

        println!("Section {}:", i);
        println!("  Type:         {}", section_type_str);
        println!("  Flags:        0x{:08x}", section_flags);
        println!("  Offset:       0x{:x}", section_offset);
        println!("  Size:         {} bytes", section_size);
        println!("  Virtual addr: 0x{:x}", virtual_addr);
        println!("  Alignment:    {} bytes", section_align);

        // Show first few bytes of section data if available
        let data_offset = section_offset as usize;
        let data_size = section_size as usize;
        if data_offset + data_size <= binary_data.len() && data_size > 0 {
            let preview_len = std::cmp::min(16, data_size);
            print!("  Data preview: ");
            for b in &binary_data[data_offset..data_offset + preview_len] {
                print!("{:02x} ", b);
            }
            if data_size > preview_len {
                print!("...");
            }
            println!();
        }
        println!();
    }

    println!("Total file size: {} bytes", binary_data.len());

    Ok(())
}
