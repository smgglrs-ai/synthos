#![no_std]
#![no_main]

//! # Memory Monomer
//!
//! The Memory Monomer is responsible for all heap memory allocation and deallocation
//! in SynthOS. It operates as a standalone service communicating via IPC with other
//! system components, including the Catalyst microkernel.
//!
//! ## Architecture
//!
//! The Memory Monomer follows the capability-based security model:
//! - All allocation requests must include valid memory capabilities
//! - Memory regions are tagged with process ownership
//! - Deallocation requires proof of ownership
//!
//! ## IPC Protocol
//!
//! The Monomer listens for `MemoryAlloc`, `MemoryFree`, `MemoryQuery`, and
//! `MemoryStats` messages and responds with appropriate success/error codes.

extern crate alloc;

use alloc::collections::BTreeMap;
use core::panic::PanicInfo;
use linked_list_allocator::LockedHeap;
use interfaces::{
    Message, MessagePayload, ProcessId, ServiceType, ResponsePayload,
    MemoryFlags, MemoryQueryType, ErrorCode, Capability, ObjectId
};
use spin::Mutex;

/// Global heap allocator for the Memory Monomer (only for binary builds)
#[cfg(not(test))]
#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

/// Memory region tracking
#[derive(Debug, Clone)]
pub struct MemoryRegion {
    address: u64,
    size: usize,
    owner: ProcessId,
    flags: MemoryFlags,
    object_id: ObjectId,
}

/// Memory Monomer state
pub struct MemoryMonomer {
    /// All allocated memory regions
    pub regions: BTreeMap<u64, MemoryRegion>,
    /// Available memory in bytes
    pub available_memory: usize,
    /// Total memory in bytes
    pub total_memory: usize,
    /// Next object ID for memory regions
    pub next_object_id: u64,
}

impl MemoryMonomer {
    pub const fn new() -> Self {
        Self {
            regions: BTreeMap::new(),
            available_memory: 0,
            total_memory: 0,
            next_object_id: 1,
        }
    }

    /// Initialize with memory pool
    fn init(&mut self, heap_start: usize, heap_size: usize) {
        #[cfg(not(test))]
        unsafe {
            ALLOCATOR.lock().init(heap_start as *mut u8, heap_size);
        }

        // Always update our tracking regardless of allocator
        self.total_memory = heap_size;
        self.available_memory = heap_size;
    }

    /// Allocate memory with capability verification
    fn allocate_memory(
        &mut self,
        size: usize,
        alignment: usize,
        flags: MemoryFlags,
        requester: ProcessId,
        capabilities: &[Capability],
    ) -> Result<u64, ErrorCode> {
        // Verify memory allocation capability
        if !self.verify_memory_capability(capabilities, requester) {
            return Err(ErrorCode::InsufficientRights);
        }

        // Check available memory
        if size > self.available_memory {
            return Err(ErrorCode::OutOfMemory);
        }

        // Perform allocation (simplified - would use real allocator in practice)
        let address = self.allocate_raw(size, alignment, flags)?;

        // Create memory region tracking
        let object_id = ObjectId(self.next_object_id);
        self.next_object_id += 1;

        let region = MemoryRegion {
            address,
            size,
            owner: requester,
            flags,
            object_id,
        };

        self.regions.insert(address, region);
        self.available_memory -= size;

        Ok(address)
    }

    /// Free memory with ownership verification
    fn free_memory(
        &mut self,
        address: u64,
        size: usize,
        requester: ProcessId,
    ) -> Result<(), ErrorCode> {
        // Find the memory region
        let region = self.regions.get(&address)
            .ok_or(ErrorCode::ResourceNotFound)?;

        // Verify ownership
        if region.owner != requester {
            return Err(ErrorCode::PermissionDenied);
        }

        // Verify size matches
        if region.size != size {
            return Err(ErrorCode::InvalidArgument);
        }

        // Free the memory (simplified)
        self.free_raw(address, size)?;

        // Remove from tracking
        self.regions.remove(&address);
        self.available_memory += size;

        Ok(())
    }

    /// Query memory information
    fn query_memory(&self, query_type: MemoryQueryType) -> Result<u64, ErrorCode> {
        match query_type {
            MemoryQueryType::TotalMemory => Ok(self.total_memory as u64),
            MemoryQueryType::AvailableMemory => Ok(self.available_memory as u64),
            MemoryQueryType::ProcessAllocations(pid) => {
                let total = self.regions.values()
                    .filter(|r| r.owner == pid)
                    .map(|r| r.size)
                    .sum::<usize>();
                Ok(total as u64)
            }
        }
    }

    /// Get memory statistics
    fn get_stats(&self) -> (usize, usize, usize) {
        let allocated_regions = self.regions.len();
        let _allocated_bytes = self.total_memory - self.available_memory;
        (self.total_memory, self.available_memory, allocated_regions)
    }

    /// Verify memory allocation capability
    fn verify_memory_capability(&self, capabilities: &[Capability], _requester: ProcessId) -> bool {
        capabilities.iter().any(|cap| {
            // Check if this is a memory allocation capability
            cap.rights.write && // Need write permission to allocate
            cap.object_id.0 == 0 // Object ID 0 represents system memory
        })
    }

    /// Low-level memory allocation (placeholder)
    fn allocate_raw(&self, size: usize, _alignment: usize, _flags: MemoryFlags) -> Result<u64, ErrorCode> {
        // This is a simplified allocation - real implementation would:
        // 1. Use proper heap allocator
        // 2. Handle alignment requirements
        // 3. Apply memory flags (zero, executable, etc.)
        // 4. Handle DMA and contiguous allocation

        // For now, return a mock address
        static mut NEXT_ADDRESS: u64 = 0x10000000;
        unsafe {
            let addr = NEXT_ADDRESS;
            NEXT_ADDRESS += size as u64;
            Ok(addr)
        }
    }

    /// Low-level memory deallocation (placeholder)
    fn free_raw(&self, _address: u64, _size: usize) -> Result<(), ErrorCode> {
        // Real implementation would free via heap allocator
        Ok(())
    }
}

/// Global Memory Monomer instance
static MEMORY_MONOMER: Mutex<MemoryMonomer> = Mutex::new(MemoryMonomer::new());

/// Memory Monomer process ID
pub const MEMORY_MONOMER_PID: ProcessId = ProcessId(1);

/// Convert data to heapless Vec using postcard serialization
pub fn to_heapless_vec<T: serde::Serialize>(data: &T) -> Result<heapless::Vec<u8, 1024>, ErrorCode> {
    // Serialize to a buffer
    let mut buffer = [0u8; 1024];
    let serialized = postcard::to_slice(data, &mut buffer)
        .map_err(|_| ErrorCode::InvalidArgument)?;

    // Copy to heapless Vec
    let mut result = heapless::Vec::new();
    for &byte in serialized.iter() {
        result.push(byte).map_err(|_| ErrorCode::InvalidArgument)?;
    }
    Ok(result)
}

/// Handle incoming IPC messages
pub fn handle_message(message: Message) -> Result<Message, ErrorCode> {
    let mut monomer = MEMORY_MONOMER.lock();

    match message.payload {
        MessagePayload::Request(request) if request.service == ServiceType::MemoryManagement => {
            // Deserialize the actual memory request from the data payload
            match postcard::from_bytes::<MessagePayload>(&request.data) {
                Ok(MessagePayload::MemoryAlloc { size, alignment, flags }) => {
                    match monomer.allocate_memory(size, alignment, flags, message.sender, &message.capabilities) {
                        Ok(address) => {
                            Ok(Message {
                                sender: MEMORY_MONOMER_PID,
                                receiver: message.sender,
                                payload: MessagePayload::Response(ResponsePayload {
                                    request_id: request.request_id,
                                    result: to_heapless_vec(&address),
                                }),
                                capabilities: heapless::Vec::new(),
                            })
                        }
                        Err(error) => {
                            Ok(Message {
                                sender: MEMORY_MONOMER_PID,
                                receiver: message.sender,
                                payload: MessagePayload::Response(ResponsePayload {
                                    request_id: request.request_id,
                                    result: Err(error),
                                }),
                                capabilities: heapless::Vec::new(),
                            })
                        }
                    }
                }
                Ok(MessagePayload::MemoryFree { address, size }) => {
                    match monomer.free_memory(address, size, message.sender) {
                        Ok(()) => {
                            Ok(Message {
                                sender: MEMORY_MONOMER_PID,
                                receiver: message.sender,
                                payload: MessagePayload::Response(ResponsePayload {
                                    request_id: request.request_id,
                                    result: Ok(heapless::Vec::new()),
                                }),
                                capabilities: heapless::Vec::new(),
                            })
                        }
                        Err(error) => {
                            Ok(Message {
                                sender: MEMORY_MONOMER_PID,
                                receiver: message.sender,
                                payload: MessagePayload::Response(ResponsePayload {
                                    request_id: request.request_id,
                                    result: Err(error),
                                }),
                                capabilities: heapless::Vec::new(),
                            })
                        }
                    }
                }
                Ok(MessagePayload::MemoryQuery { query_type }) => {
                    match monomer.query_memory(query_type) {
                        Ok(result) => {
                            Ok(Message {
                                sender: MEMORY_MONOMER_PID,
                                receiver: message.sender,
                                payload: MessagePayload::Response(ResponsePayload {
                                    request_id: request.request_id,
                                    result: to_heapless_vec(&result),
                                }),
                                capabilities: heapless::Vec::new(),
                            })
                        }
                        Err(error) => {
                            Ok(Message {
                                sender: MEMORY_MONOMER_PID,
                                receiver: message.sender,
                                payload: MessagePayload::Response(ResponsePayload {
                                    request_id: request.request_id,
                                    result: Err(error),
                                }),
                                capabilities: heapless::Vec::new(),
                            })
                        }
                    }
                }
                Ok(MessagePayload::MemoryStats) => {
                    let (total, available, regions) = monomer.get_stats();
                    let stats = (total, available, regions);

                    Ok(Message {
                        sender: MEMORY_MONOMER_PID,
                        receiver: message.sender,
                        payload: MessagePayload::Response(ResponsePayload {
                            request_id: request.request_id,
                            result: to_heapless_vec(&stats),
                        }),
                        capabilities: heapless::Vec::new(),
                    })
                }
                _ => Err(ErrorCode::InvalidArgument),
            }
        }
        _ => Err(ErrorCode::InvalidArgument),
    }
}

/// Memory Monomer main loop (only for binary builds)
#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Initialize the Memory Monomer
    let mut monomer = MEMORY_MONOMER.lock();
    monomer.init(0x100000, 0x1000000); // 1MB heap starting at 1MB
    drop(monomer);

    // TODO: Register with IPC system
    // TODO: Set up message receiving loop

    // For now, just halt
    loop {
        core::hint::spin_loop();
    }
}

/// Panic handler (only for no_std builds)
#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}