//! glibc allocator limits for the long-running daemon (Linux, gnu only).
//!
//! By default glibc gives every thread that contends on malloc its own arena
//! (up to 8 per core). The daemon's blocking pool starts and stops threads as
//! sync work comes and goes, and each arena keeps the freed pages it grew to,
//! so an idle daemon that once did work sat at 70-80 MB resident instead of
//! the 45-50 MB it started at (F6, measured on a real Linux device). Two
//! arenas are plenty for this workload, and a periodic `malloc_trim` hands the
//! free pages at the top of every arena back to the OS.
//!
//! Large buffers (file reads, archive unpacking) are the other cause. glibc
//! raises its mmap threshold after the first big free, so later big buffers
//! come from the heap, and one long-lived small allocation above them pins
//! the whole region. Fixing the threshold keeps big buffers in their own
//! mappings, which go back to the OS when freed. A synthetic daemon-like load
//! on the Linux test machine: 22 MB resident by default, 7 MB with both limits.
//!
//! Other targets (macOS libmalloc, musl, Windows) return memory on their own
//! and are untouched.

/// Cap the number of malloc arenas and pin the mmap threshold. Must run before
/// the runtime starts its threads. Returns whether both limits were applied.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn limit_arenas() -> bool {
    // SAFETY: mallopt only sets allocator parameters; it has no pointer
    // arguments and is safe to call at any time.
    unsafe {
        let arenas = libc::mallopt(libc::M_ARENA_MAX, ARENA_MAX) == 1;
        let mmap = libc::mallopt(libc::M_MMAP_THRESHOLD, MMAP_THRESHOLD) == 1;
        arenas && mmap
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn limit_arenas() -> bool {
    false
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
const ARENA_MAX: libc::c_int = 2;

/// Buffers of 128 KiB and more get their own mapping (glibc's default start
/// value, but fixed: setting it switches the dynamic growth off).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const MMAP_THRESHOLD: libc::c_int = 128 * 1024;

/// Return free heap pages to the OS. Cheap; call when the daemon is idle.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn trim() {
    // SAFETY: malloc_trim takes only a padding size and walks allocator state.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn trim() {}

#[cfg(test)]
#[path = "malloc_tuning_tests.rs"]
mod tests;
