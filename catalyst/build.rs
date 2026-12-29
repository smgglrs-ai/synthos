use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let project_root = manifest_dir.parent().unwrap();
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let examples_dir = project_root.join("examples");

    let elfs: &[(&str, &str)] = &[
        ("hello.elf", "hello.poly"),
        ("hello_user.elf", "hello_user.poly"),
    ];

    // Rerun if the ELF sources change
    for (elf, _) in elfs {
        println!(
            "cargo:rerun-if-changed={}",
            examples_dir.join(elf).display()
        );
    }
    println!("cargo:rerun-if-changed=build.rs");

    let polymer_link = find_polymer_link(project_root);

    for (elf_name, poly_name) in elfs {
        let elf_path = examples_dir.join(elf_name);
        let poly_path = out_dir.join(poly_name);

        if !elf_path.exists() {
            panic!(
                "Missing ELF source: {}. Cannot generate {}.",
                elf_path.display(),
                poly_name
            );
        }

        let status = Command::new(&polymer_link)
            .args([
                "link",
                &elf_path.to_string_lossy(),
                "-o",
                &poly_path.to_string_lossy(),
            ])
            .status()
            .unwrap_or_else(|e| panic!("Failed to run polymer-link: {e}"));

        if !status.success() {
            panic!(
                "polymer-link failed converting {} (exit {})",
                elf_name,
                status.code().unwrap_or(-1)
            );
        }
    }
}

fn find_polymer_link(project_root: &Path) -> PathBuf {
    let tool_dir = project_root.join("tools/polymer-link");

    // Check for pre-built binary (release first, then debug)
    for profile in ["release", "debug"] {
        let bin = tool_dir
            .join("target")
            .join("x86_64-unknown-linux-gnu")
            .join(profile)
            .join("polymer-link");
        if bin.exists() {
            return bin;
        }
        // Also check the default target dir (no triple prefix)
        let bin = tool_dir.join("target").join(profile).join("polymer-link");
        if bin.exists() {
            return bin;
        }
    }

    // Not found — build it
    eprintln!("polymer-link not found, building it...");
    let status = Command::new("cargo")
        .args(["build", "--release"])
        .current_dir(&tool_dir)
        // Cargo exports the parent build's context to build scripts
        // (CARGO_ENCODED_RUSTFLAGS, TARGET, ...). Without stripping
        // them, the host-tool build inherits the kernel's rustflags
        // (--cfg getrandom_backend="custom") and target context,
        // breaking the link. RUSTUP_TOOLCHAIN must also go: the shim
        // exports it for the whole process tree, and it overrides
        // tools/polymer-link/rust-toolchain.toml (stable) — without
        // this, the root workspace's [unstable] build-std applies to
        // the host tool and produces duplicate lang items.
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_RUSTFLAGS")
        .env_remove("RUSTFLAGS")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("TARGET")
        .env_remove("HOST")
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .expect("Failed to build polymer-link");

    if !status.success() {
        panic!(
            "Failed to build polymer-link (exit {})",
            status.code().unwrap_or(-1)
        );
    }

    // Find the built binary
    for triple in ["x86_64-unknown-linux-gnu", ""] {
        let dir = if triple.is_empty() {
            tool_dir.join("target/release")
        } else {
            tool_dir.join("target").join(triple).join("release")
        };
        let bin = dir.join("polymer-link");
        if bin.exists() {
            return bin;
        }
    }

    panic!("polymer-link built successfully but binary not found in target/");
}
