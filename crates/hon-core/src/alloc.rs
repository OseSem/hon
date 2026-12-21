//! hon's and hon-gui's allocator on macOS: blocks of [`BIG`] bytes or more (decoded pictures, pages,
//! downloads) each get their own VM region, and everything smaller goes to the system malloc.
//!
//! macOS malloc keeps the pages of freed medium blocks: decoding a screenful of covers left
//! about 25 MB of freed but still dirty heap on Home, counted in the app's memory for as long
//! as it ran, and hon's reader 350 MB of freed pages. A region of its own goes back to the system the moment it's freed.
//!
//! The regions are purgeable, so a block can be marked volatile with [`set_volatile`]: macOS
//! then doesn't count it as the app's memory, and may take its pages when memory runs short.
//! [`set_nonvolatile`] takes it back and says whether the bytes are still there. Elsewhere
//! [`set_nonvolatile`] always says they are.
//!
//! Linux keeps the system allocator, told by [`map_big_blocks`] to map every block of
//! [`BIG`] bytes or more on its own, as this one does on macOS.

/// Blocks this big or bigger get a region of their own.
#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", target_env = "gnu"),
    test
))]
pub const BIG: usize = 128 << 10;

/// Has glibc map every block of [`BIG`] bytes or more on its own and unmap it when freed.
/// Left alone, glibc raises that threshold each time such a block is freed, up to 32 MB, so
/// decoded covers and pages land in its heaps, whose freed memory it keeps: hon-gui's
/// private memory went from 83 to 52 MB on Linux with this. Call before other threads start.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn map_big_blocks() {
    // SAFETY: mallopt only sets a tunable; nothing else is allocating yet.
    if unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, BIG as libc::c_int) } == 0 {
        eprintln!("warning: glibc didn't take the mmap threshold");
    }
}

#[cfg(target_os = "macos")]
// libc's Mach calls are deprecated for the mach2 crate; these few don't need another crate.
#[allow(deprecated)]
mod mac {
    use std::alloc::{GlobalAlloc, Layout, System};

    use super::BIG;

    /// The VM page size on Apple Silicon; a region is aligned to at least this.
    const PAGE: usize = 16 << 10;
    const VM_PURGABLE_SET_STATE: libc::c_int = 0;
    const VM_PURGABLE_NONVOLATILE: libc::c_int = 0;
    const VM_PURGABLE_VOLATILE: libc::c_int = 1;
    const VM_PURGABLE_EMPTY: libc::c_int = 2;

    unsafe extern "C" {
        fn vm_purgable_control(
            task: libc::vm_map_t,
            address: libc::vm_address_t,
            control: libc::c_int,
            state: *mut libc::c_int,
        ) -> libc::kern_return_t;
    }

    pub struct Alloc;

    fn own_region(layout: &Layout) -> bool {
        layout.size() >= BIG && layout.align() <= PAGE
    }

    unsafe fn map(len: usize) -> *mut u8 {
        let mut address: libc::vm_address_t = 0;
        // SAFETY: allocates fresh zero-filled pages anywhere in this task.
        let kr = unsafe {
            libc::vm_allocate(
                libc::mach_task_self(),
                &mut address,
                len,
                libc::VM_FLAGS_ANYWHERE | libc::VM_FLAGS_PURGABLE,
            )
        };
        if kr == libc::KERN_SUCCESS {
            address as *mut u8
        } else {
            std::ptr::null_mut()
        }
    }

    unsafe fn unmap(ptr: *mut u8, len: usize) {
        // SAFETY: `ptr..ptr + len` is a region `map` returned.
        unsafe { libc::vm_deallocate(libc::mach_task_self(), ptr as libc::vm_address_t, len) };
    }

    unsafe impl GlobalAlloc for Alloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if own_region(&layout) {
                unsafe { map(layout.size()) }
            } else {
                unsafe { System.alloc(layout) }
            }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            if own_region(&layout) {
                // Fresh VM pages are zero already.
                unsafe { map(layout.size()) }
            } else {
                unsafe { System.alloc_zeroed(layout) }
            }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if own_region(&layout) {
                unsafe { unmap(ptr, layout.size()) }
            } else {
                unsafe { System.dealloc(ptr, layout) }
            }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: the caller guarantees `new_size` with this alignment is a valid layout.
            let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
            if !own_region(&layout) && !own_region(&new) {
                return unsafe { System.realloc(ptr, layout, new_size) };
            }
            if own_region(&layout)
                && own_region(&new)
                && new_size.div_ceil(PAGE) == layout.size().div_ceil(PAGE)
            {
                return ptr;
            }
            let moved = unsafe { self.alloc(new) };
            if !moved.is_null() {
                unsafe {
                    std::ptr::copy_nonoverlapping(ptr, moved, layout.size().min(new_size));
                    self.dealloc(ptr, layout);
                }
            }
            moved
        }
    }

    fn set_state(bytes: &[u8], state: libc::c_int) -> libc::c_int {
        let mut state = state;
        // SAFETY: only changes how the kernel treats the pages of a purgeable region; on a
        // region that isn't purgeable it fails and changes nothing.
        let kr = unsafe {
            vm_purgable_control(
                libc::mach_task_self(),
                bytes.as_ptr() as libc::vm_address_t,
                VM_PURGABLE_SET_STATE,
                &mut state,
            )
        };
        if kr == libc::KERN_SUCCESS { state } else { -1 }
    }

    pub fn set_volatile(bytes: &[u8]) {
        if bytes.len() >= BIG {
            set_state(bytes, VM_PURGABLE_VOLATILE);
        }
    }

    pub fn set_nonvolatile(bytes: &[u8]) -> bool {
        bytes.len() < BIG || set_state(bytes, VM_PURGABLE_NONVOLATILE) != VM_PURGABLE_EMPTY
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn purge(bytes: &[u8]) {
        if bytes.len() >= BIG {
            set_state(bytes, VM_PURGABLE_EMPTY);
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::Alloc;

/// Starts the program again with macOS malloc in its space-efficient mode, which it reads only
/// as a process starts. That mode keeps far less freed memory around: hon-gui's Home went from
/// 83 to 71 MB, hon's reader from 16 to 6. Exec keeps the process, so to the shell, the Dock
/// and LaunchServices it's the same one. Set `MallocSpaceEfficient=0` to run without it.
///
/// Call it first thing in `main`: it changes the environment, which no other thread may be
/// reading.
#[cfg(target_os = "macos")]
pub fn space_efficient_malloc() {
    use std::os::unix::process::CommandExt;

    const VAR: &str = "MallocSpaceEfficient";
    if std::env::var_os(VAR).is_some() {
        // malloc has read it by now, and it isn't meant for the programs this one starts.
        // SAFETY: the caller runs this before there are other threads.
        unsafe { std::env::remove_var(VAR) };
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut args = std::env::args_os();
    let mut again = std::process::Command::new(exe);
    if let Some(name) = args.next() {
        again.arg0(name);
    }
    let err = again.args(args).env(VAR, "1").exec();
    eprintln!("warning: couldn't restart with space-efficient malloc: {err}");
}

/// Lets macOS leave `bytes` out of the app's memory, and take them when it's short. They must
/// be the whole of one block from the allocator, and not be read until [`set_nonvolatile`].
pub fn set_volatile(bytes: &[u8]) {
    #[cfg(target_os = "macos")]
    mac::set_volatile(bytes);
    #[cfg(not(target_os = "macos"))]
    let _ = bytes;
}

/// Takes `bytes` back from [`set_volatile`]. False if macOS took them meanwhile: they're zeros
/// now and must be made again.
#[must_use]
pub fn set_nonvolatile(bytes: &[u8]) -> bool {
    #[cfg(target_os = "macos")]
    return mac::set_nonvolatile(bytes);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bytes;
        true
    }
}

/// Has macOS take `bytes` right away, as it may under memory pressure, for tests of what
/// happens then. They're left volatile; nothing happens elsewhere, or to small blocks.
#[cfg(any(test, feature = "test-util"))]
pub fn purge(bytes: &[u8]) {
    #[cfg(target_os = "macos")]
    mac::purge(bytes);
    #[cfg(not(target_os = "macos"))]
    let _ = bytes;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What hon and hon-gui do; without it no block here would be purgeable.
    #[cfg(target_os = "macos")]
    #[global_allocator]
    static ALLOC: Alloc = Alloc;

    #[test]
    fn volatile_bytes_come_back_intact() {
        let bytes: Vec<u8> = (0..BIG * 4).map(|i| i as u8).collect();
        set_volatile(&bytes);
        assert!(set_nonvolatile(&bytes));
        assert!(bytes.iter().enumerate().all(|(i, &b)| b == i as u8));
    }

    #[test]
    fn small_blocks_are_left_alone() {
        let bytes = vec![1u8; 64];
        set_volatile(&bytes);
        assert!(set_nonvolatile(&bytes));
        assert_eq!(bytes, vec![1u8; 64]);
    }

    #[test]
    fn grown_and_shrunk_blocks_keep_their_bytes() {
        let mut v: Vec<u8> = Vec::with_capacity(BIG);
        v.extend((0..BIG).map(|i| i as u8));
        v.reserve(BIG * 3);
        v.extend((0..BIG).map(|i| (i * 3) as u8));
        v.truncate(BIG + 10);
        v.shrink_to_fit();
        assert!(v[..BIG].iter().enumerate().all(|(i, &b)| b == i as u8));
        v.truncate(100);
        v.shrink_to_fit();
        assert!(v.iter().enumerate().all(|(i, &b)| b == i as u8));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn purged_bytes_are_gone() {
        let bytes = vec![7u8; BIG * 4];
        set_volatile(&bytes);
        purge(&bytes);
        assert!(!set_nonvolatile(&bytes), "a purged block says so");
        assert!(bytes.iter().all(|&b| b == 0), "and its bytes are zeros");
        assert!(set_nonvolatile(&bytes), "once taken back, it's kept");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_block_purged_while_kept_is_gone_too() {
        let bytes = vec![7u8; BIG * 4];
        purge(&bytes);
        assert!(!set_nonvolatile(&bytes));
        assert!(bytes.iter().all(|&b| b == 0));
    }

    /// Two calls a picture drawn, every frame: they must cost next to nothing.
    #[test]
    fn taking_bytes_back_and_forth_is_cheap() {
        let bytes = vec![7u8; 1 << 20];
        set_volatile(&bytes);
        let rounds = 20_000u32;
        let start = std::time::Instant::now();
        for _ in 0..rounds {
            assert!(set_nonvolatile(&bytes));
            set_volatile(&bytes);
        }
        let each = start.elapsed() / rounds;
        eprintln!("set_nonvolatile + set_volatile: {each:?} a picture");
        assert!(each < std::time::Duration::from_micros(20), "{each:?}");
        assert!(set_nonvolatile(&bytes));
        assert!(bytes.iter().all(|&b| b == 7));
    }
}
