# SynthOS Makefile
#
# Common tasks for building, testing, and verifying SynthOS.
#
# Usage:
#   make              # Build everything
#   make test         # Run all tests
#   make verify       # Run Kani verification
#   make clean        # Clean all artifacts

.PHONY: all build kernel bootloader polymer-link \
        test boot verify verify-full coverage coverage-quick coverage-gate coverage-gate-update \
        fmt clippy clean clean-all help

# Default target
all: build

#------------------------------------------------------------------------------
# Build targets
#------------------------------------------------------------------------------

build: kernel bootloader polymer-link  ## Build all components

kernel:  ## Build the Catalyst kernel
	cargo build -p catalyst

bootloader:  ## Build the UEFI bootloader
	cd bootloader-uefi && cargo build --release

polymer-link:  ## Build the Polymer linker tool
	cd tools/polymer-link && cargo build --release

release:  ## Build all in release mode
	cargo build --release
	cd bootloader-uefi && cargo build --release
	cd tools/polymer-link && cargo build --release

#------------------------------------------------------------------------------
# Test targets
#------------------------------------------------------------------------------

test: boot  ## Run all tests (boot test in QEMU)

boot:  ## Run UEFI boot test in QEMU
	./scripts/test-catalyst-boot.sh

#------------------------------------------------------------------------------
# Verification targets
#------------------------------------------------------------------------------

verify:  ## Run Kani verification (quick, catalyst-verified only)
	./scripts/run-kani.sh

coverage-gate:  ## Check proof inventory against baseline (fast, no prover)
	./scripts/check-verification-coverage.sh

coverage-gate-update:  ## Regenerate the verification-debt baseline
	./scripts/check-verification-coverage.sh --update

verify-full:  ## Run Kani on all crates (slow)
	./scripts/run-kani.sh --all

verify-harness:  ## Run specific harness (usage: make verify-harness HARNESS=name)
	./scripts/run-kani.sh --harness $(HARNESS)

tla:  ## Run TLA+ model checking (requires TLC)
	@echo "Running TLA+ verification..."
	tlc -workers 4 formal/tla/Scheduler.tla -config formal/tla/Scheduler.cfg
	tlc -workers 4 formal/tla/IPCProtocol.tla -config formal/tla/IPCProtocol.cfg

#------------------------------------------------------------------------------
# Coverage targets
#------------------------------------------------------------------------------

coverage: coverage-quick  ## Run coverage analysis (quick)

coverage-quick:  ## Quick coverage metrics (no Kani run)
	./scripts/analyze-coverage.sh

coverage-full:  ## Full Kani source coverage (slow)
	./scripts/analyze-coverage.sh --kani

coverage-runtime:  ## Runtime coverage with minicov (experimental)
	./scripts/run-coverage.sh

#------------------------------------------------------------------------------
# Code quality targets
#------------------------------------------------------------------------------

fmt:  ## Format all Rust code
	cargo fmt --all

fmt-check:  ## Check formatting without modifying
	cargo fmt --all -- --check

clippy:  ## Run Clippy lints
	cargo clippy --workspace -- -D warnings

#------------------------------------------------------------------------------
# Clean targets
#------------------------------------------------------------------------------

clean:  ## Clean build artifacts and generated files
	cargo clean
	./scripts/clean.sh

clean-build:  ## Clean only build artifacts (cargo clean)
	cargo clean

clean-generated:  ## Clean only generated files (TLA+, coverage, etc.)
	./scripts/clean.sh

#------------------------------------------------------------------------------
# Help
#------------------------------------------------------------------------------

help:  ## Show this help
	@echo "SynthOS Build System"
	@echo ""
	@echo "Usage: make [target]"
	@echo ""
	@echo "Targets:"
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | \
		awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-18s\033[0m %s\n", $$1, $$2}'
	@echo ""
	@echo "Examples:"
	@echo "  make                    Build everything"
	@echo "  make test               Run boot test in QEMU"
	@echo "  make verify             Run Kani verification"
	@echo "  make coverage           Quick coverage analysis"
	@echo "  make clean              Clean all artifacts"
