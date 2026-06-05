# RAM Filesystem Refinement Mapping

Maps the TLA+ specification `RAMFilesystem.tla` to the Rust implementation in `catalyst/src/ramfs.rs`.

## State Correspondence

| TLA+ Variable | Rust Implementation |
|---|---|
| `files[name]` | `RAMFS.lock().files[i]` where `files[i].name == name` |
| `files[name].active` | `FileEntry.active` |
| `files[name].owner` | `FileEntry.owner` |
| `files[name].size` | `FileEntry.size` |
| `fileCount` | Count of `files[i].active == true` (derived, not stored) |
| `fds[pid][slot]` | `FD_TABLE.lock().fds[pid][slot]` |
| `fds[pid][slot].active` | `FdEntry.active` |
| `fds[pid][slot].file` | `FdEntry.file_index` (index, not name — maps via `RamFs.files`) |
| `fds[pid][slot].offset` | `FdEntry.offset` |
| `fds[pid][slot].writable` | `FdEntry.flags & 0xFF != O_RDONLY` |
| `fileData[name]` | Physical pages at `FileEntry.data_pages[0..page_count]` |

## Action Mapping

| TLA+ Action | Rust Function | Syscall |
|---|---|---|
| `Create(name, pid)` | `RamFs::create_file()` | `SYS_OPEN` with `O_CREATE` |
| `Open(pid, name, fd, writable)` | `ramfs::open()` → `FdTable::alloc_fd()` | `SYS_OPEN` |
| `Close(pid, fd)` | `FdTable::close_fd()` | `SYS_CLOSE` |
| `Write(pid, fd)` | `RamFs::write_data()` | `SYS_WRITE` |
| `Read(pid, fd)` | `RamFs::read_data()` | `SYS_READ` |

## Invariant Preservation

| TLA+ Invariant | Rust Enforcement | Kani Harness |
|---|---|---|
| `FileCapacityBound` | `create_file` scans for empty slot, returns `OutOfFiles` | `verify_file_capacity_bounded` |
| `FileCountConsistency` | Derived from array scan (no separate counter) | Implicit |
| `FDValidity` | `open_fd` checks `files[file_index].active` | `verify_fd_isolation_between_processes` |
| `OffsetBound` | `read_data` clamps to `file.size`, `write_data` extends size | `verify_read_returns_written_data` |
| `SizeDataConsistency` | `write_data` updates `size` after writing pages | `verify_read_returns_written_data` |

## Implementation Differences

1. **File identification**: TLA+ uses names directly; Rust uses array indices with name lookup
2. **Data storage**: TLA+ uses abstract sequences; Rust uses physical page frames
3. **Locking**: TLA+ models atomic actions; Rust uses separate `Mutex<RamFs>` and `Mutex<FdTable>`
4. **Truncation**: Not modeled in TLA+ spec; Rust supports `O_TRUNC` flag
5. **Stat**: Not modeled as a TLA+ action (read-only query with no state change)
