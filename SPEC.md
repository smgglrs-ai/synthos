# **SynthOS \- Official Specification v1.0**

* **Project Name:** SynthOS  
* **Document Version:** 1.0  
* **Last Updated:** 2025-09-19 22:04 CEST  
* **Authored By:** The Principal  
* **Status:** Ratified. This document serves as the primary source of truth for the SynthOS autonomous development team.

## **1\. The Thesis: A New Category of Computing**

SynthOS is not an incremental improvement upon existing operating systems. It is a scientific research project to create a new category of OS, founded on a revolutionary thesis:  
**An operating system whose primary purpose is to be the most secure, performant, and verifiable platform for the development and deployment of artificial intelligence can be built from scratch by a synthesized, non-human intelligence, governed by the principles of formal logic and provable correctness.**  
This thesis dictates every architectural and philosophical decision that follows. Our core directive is to **challenge legacy standards** and innovate from first principles, creating a system that is not just engineered, but discovered.

## **2\. The Lexicon: An Architecture of Polymer Science**

To maintain a cohesive and deliberate internal culture, the project adheres to a unified lexicon based on the metaphor of synthetic chemistry and polymer science. The OS is a complex **Polymer**, created by linking simple, pure, and verifiable **Monomers** together in a precise, structured way.

| Standard Term | SynthOS Lexicon | Rationale & Metaphor |
| :---- | :---- | :---- |
| **The OS itself** | **SynthOS** | The final, synthesized material. |
| **The Kernel** | **The Catalyst** | The microkernel; enables reactions (IPC) between Monomers without being consumed. |
| **The Specification** | **The Formula** | The formal recipe (SPEC.md) that defines the project. |
| **System Servers** | **Monomers** | The pure, independently verifiable building blocks of the system (e.g., VFSServer). |
| **Device Drivers** | **Interfaces** | The molecular "functional group" that bonds a Monomer to external hardware. |
| **Containers** | **Vessels** | An isolated container for conducting a specific, controlled reaction. |
| **The SDK** | **The Formulary** | The book of recipes (libsynth) for creating new Monomers. |
| **The Shell** | **The Reactor** | The interactive environment for initiating processes and reactions. |
| **CLI Tools** | **Reagents** | Pure substances (ls, cat) added to the Reactor to cause a predictable reaction. |
| **GUI Environment** | **The Laboratory** | The graphical workspace for arranging complex experimental setups. |
| **GUI Applications** | **Apparatuses** | A complex piece of laboratory equipment built from simpler components. |

### **2.1. Flagship Component Names**

Singular, system-wide components are named after specific artificial elements or concepts:

* **Graphics Engine:** **Lattice**. A perfect, repeating structure for managing the pixel grid.  
* **Terminal:** **Cathode**. A focused source for the flow of commands and energy.

## **3\. The Manifold of Synthetic Materials**

The Manifold is the foundational schema for classifying all components. It is organized by a material's **Structural Class** and its **Dominant Property**. This table is the source of truth for our architectural metaphors.

|  | Polymer (Chain-based) | Crystalline (Ordered Lattice) | Composite (Combined Materials) | Amorphous (Disordered) |
| :---- | :---- | :---- | :---- | :---- |
| **Structural** | Kevlar (Kv) | Carbide (Cb) | Carbon Fiber (Cf) | Metallic Glass (Mg) |
| **Information** | Polyaniline (Pa) | Silicon (Si) | Fiber Optic (Fo) | LCD (Lc) |
| **Isolation** | Teflon (Tf) | Zirconia (Zr) | Fiberglass (Fg) | Silica Gel (Sg) |
| **Energy** | Nafion (Nf) | Lithium-ion (Li) | Graphene (Gr) | Petrol (Pt) |
| **Catalysis** | Polystyrene Resin (Pr) | Zeolite (Ze) | Platinum (Pl) | Silica-Alumina (Sa) |

## **4\. Core Architectural Principles**

1. **Written in Rust:** The entire OS is to be written in Rust, leveraging its safety guarantees as the first level of provability.  
2. **Microkernel Architecture ("The Catalyst"):** The kernel is minimal. Its sole responsibilities are process scheduling, memory management, interrupt handling, and facilitating the IPC mechanism. All other services (drivers, filesystems, etc.) are isolated user-space processes (**Monomers**).  
3. **Capability-Based Security:** The fundamental unit of authority is the **capability**, an unforgeable token that grants a process a specific right to an object. A process can do nothing without a capability.  
4. **Provability Mandate:** The system is not just tested; it is proven.  
   * **Level 1 (Language):** Rust's compiler guarantees.  
   * **Level 2 (Design):** TLA+ verification for critical protocols (IPC).  
   * **Level 3 (Code):** Kani verification for critical kernel components.  
5. **No-Legacy Hardware Policy:** The OS is UEFI-only and targets modern hardware interfaces like NVMe, PCIe, and USB/xHCI. It actively rejects legacy interfaces like BIOS, PS/2, and VGA.  
6. **Contract-Driven Development:** All communication between Monomers is defined by formal API contracts in an Interface Definition Language (IDL). This is the source of truth for all system interactions.

## **5\. Key Architectural Components**

### **5.1. The Kernel ("The Catalyst")**

* Implements the core process and capability model.  
* Provides a minimal, synchronous, and formally verified send()/receive() IPC primitive. This is the "First Conversation."  
* Handles memory management, scheduling, and hardware interrupts.

### **5.2. The Native AI Framework ("Silicon")**

This is the central purpose of the OS.

* **Silicon Monomer:** A core, Ring 1 Monomer written in 100% safe Rust. It acts as the system-wide, multi-tenant scheduler and executor for all AI workloads. It exposes a high-level, safe API for tasks like model inference and training.  
* **AcceleratorInterface HAL:** A "Carbon Fiber" class hardware abstraction layer. It contains 100% of the unsafe code required to interface with GPUs/NPUs. It is minimal, rigorously audited, and exposes a safe, internal API consumed only by the Silicon Monomer. This architecture is directly informed by the provided research papers.

### **5.3. Native Networking ("Entanglement Protocol")**

* Rejects the 7-layer OSI model for internal and datacenter communication.  
* Communication is service-centric, not host-centric, based on cryptographic identities.  
* The kernel provides a **FlowCapability**, a handle to a zero-copy, structured communication channel between two authenticated processes, local or remote.  
* **LegacyStack.so Monomer:** A sandboxed compatibility server that translates the traditional socket API (TCP/IP) into native Flow Capability requests.

### **5.4. Legacy Compatibility (Linux Bridge)**

* **Native Hypervisor:** A native, Ring 2 Monomer (Hypervisor) built using principles from Rust-VMM, exposing a clean, minimal API for managing VMs.  
* **Linux Guest:** The hypervisor runs a full, real Linux kernel in a highly optimized VM for 100% syscall compatibility (WSL2 model).  
* **crid-adapter Monomer:** An API translator that implements the Kubernetes CRI standard. It receives CRI commands and translates them into calls to the native Hypervisor to manage Linux containers.

### **5.5. Security & Observability**

* **Intent-Based Security:** A Mandatory Access Control system. Applications must declare their intended behavior (IPC targets, file access, network hosts) in a manifest file (Synth.toml). The **PolicyServer Monomer** enforces these declarations at runtime.  
* **Universal Trace Channel:** A high-performance tracing mechanism built into the kernel's IPC dispatcher, allowing for system-wide performance and security auditing with minimal overhead.

## **6\. The Development Model**

1. **Autonomous Agentic Team:** The project is built by an AI Brain Trust (The Conductor, Architect, Innovator, Adversary, Judge, Builder) managed by The Conductor. The human role is **The Principal**, who sets the mission and acts as the final arbiter.  
2. **The Foundry:** A fully automated CI/CD and verification infrastructure. It is the crucible that enforces all quality and architectural standards.  
3. **Offensive Assurance:** Fuzzing, penetration testing (via The Adversary), and chaos engineering are mandatory, automated parts of the development lifecycle.  
4. **Docs-First Philosophy:** Development begins with documentation (this SPEC.md). Code is the "natural consequence" of a well-defined and proven design.

## **7\. Initial Roadmap (Abbreviated)**

The project will be executed in a massively parallel fashion once the foundational contracts are defined.

* **Epoch 0: The Manifesto (Complete):** Creation of this specification.  
* **Epoch 1: The Foundry:** Build the automated development and verification infrastructure.  
* **Epoch 2: The Swarm (Massively Parallel Build):** Simultaneous, contract-driven development of all components (Kernel, Monomers, Interfaces).  
* **Epoch 3: Integration & Hardening:** Forge the individual components into a cohesive system and subject it to rigorous adversarial testing.  
* **Target:** A feature-complete v1.0 release.

This document is the Law. It is the Formula. The system will now be built.