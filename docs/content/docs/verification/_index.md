+++
title = "Verification"
description = "Three-tier formal verification: TLA+ protocol specs, Kani bounded model checking, and Verus deductive proofs — all on the same source files."
sort_by = "weight"
weight = 50
template = "docs/section.html"
page_template = "docs/page.html"

[extra]
toc = true
+++

SynthOS uses a three-tier formal verification stack. All three tools operate on the same source files in `catalyst-verified/`:

- **TLA+** — protocol-level temporal properties (40+ specifications)
- **Kani** — bounded model checking on actual Rust code (600+ harnesses)
- **Verus** — deductive proofs for all inputs, inline in the source (25/26 modules, 96% coverage)

Ghost code (specs, proofs) is erased at compile time — zero runtime overhead.
