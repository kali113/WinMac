//! Functions of the title that are replaced whole: compared whole first, and run on their own in tests.

/// The FNV-1a hash of `bytes`.
pub(crate) const fn fnv1a(bytes: &[u8]) -> u64 {
    let (mut hash, mut i) = (0xcbf2_9ce4_8422_2325u64, 0);
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u64).wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    hash
}

/// A function of the title: where it is, what a detour moves of it, and its whole code by length and hash.
pub(crate) struct Whole {
    pub(crate) name: &'static str,
    pub(crate) rva: usize,
    /// Its first whole instructions, five bytes or more, none relative.
    pub(crate) entry: &'static [u8],
    pub(crate) len: usize,
    /// [`fnv1a`] of its code.
    pub(crate) hash: u64,
}

impl Whole {
    /// Whether the image of `size` bytes at `base` has this very function.
    ///
    /// # Safety
    /// An image, mapped whole at `base`.
    pub(crate) unsafe fn is_in(&self, base: usize, size: usize) -> bool {
        if self.rva + self.len > size {
            return false;
        }
        // SAFETY: inside the image, just checked.
        let code = unsafe { std::slice::from_raw_parts((base + self.rva) as *const u8, self.len) };
        code.starts_with(self.entry) && fnv1a(code) == self.hash
    }

    /// Puts `with` in its place in the image of `size` bytes at `base`.
    ///
    /// # Safety
    /// The title's image, mapped whole at `base`, none of whose threads runs yet. `with` has the function's signature
    /// and does what it does.
    #[cfg(windows)]
    pub(crate) unsafe fn replace(&self, base: usize, size: usize, with: usize) -> Result<(), String> {
        // SAFETY: the caller's promises; the function is compared whole before its entry is written.
        unsafe {
            if !self.is_in(base, size) {
                return Err(format!("{} at title+{:#x} is not the code expected", self.name, self.rva));
            }
            let as_it_was = std::sync::atomic::AtomicUsize::new(0);
            winmac_loader::detour::detour(base + self.rva, self.entry, &[], with, &as_it_was)
                .map_err(|e| format!("{} at title+{:#x} not replaced: {e}", self.name, self.rva))
        }
    }
}

/// The title's image from the executable that `WINMAC_GAME_EXE` names, each section in its place and nothing bound: for
/// tests that run one function of it that calls no other. Nothing of it is written anywhere.
#[cfg(all(test, windows))]
pub(crate) struct Unbound {
    base: usize,
    size: usize,
}

#[cfg(all(test, windows))]
impl Unbound {
    /// `None` without `WINMAC_GAME_EXE`.
    pub(crate) fn open() -> Option<Unbound> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(address: *const u8, size: usize, kind: u32, protect: u32) -> *mut u8;
        }
        const MEM_COMMIT_AND_RESERVE: u32 = 0x3000;
        const PAGE_EXECUTE_READWRITE: u32 = 0x40;
        let Some(path) = std::env::var_os("WINMAC_GAME_EXE") else {
            println!("SKIPPED: WINMAC_GAME_EXE names no executable of the title");
            return None;
        };
        let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let u16_at = |at: usize| usize::from(u16::from_le_bytes(file[at..at + 2].try_into().unwrap()));
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3c);
        let (sections, table) = (u16_at(pe + 6), pe + 24 + u16_at(pe + 20));
        let size = u32_at(pe + 24 + 56);
        // SAFETY: fresh memory of the image's size, written inside it.
        let base = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT_AND_RESERVE, PAGE_EXECUTE_READWRITE) };
        assert!(!base.is_null(), "no {size} bytes for the image");
        for section in (0..sections).map(|i| table + 40 * i) {
            let (len, to, from) = (u32_at(section + 16), u32_at(section + 12), u32_at(section + 20));
            assert!(to + len <= size);
            // SAFETY: as above.
            unsafe { base.add(to).copy_from_nonoverlapping(file[from..from + len].as_ptr(), len) };
        }
        Some(Unbound { base: base as usize, size })
    }

    /// The address of `function`, compared first.
    pub(crate) fn address(&self, function: &Whole) -> usize {
        // SAFETY: the image was put there whole and stays.
        assert!(unsafe { function.is_in(self.base, self.size) }, "{} is not in this executable", function.name);
        self.base + function.rva
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_is_known_by_its_whole_code() {
        // The published check value of FNV-1a.
        assert_eq!(fnv1a(b"foobar"), 0x8594_4171_f739_67e8);
        let image: Vec<u8> = (0..64).collect();
        let it = Whole { name: "a function", rva: 8, entry: &[8, 9, 10, 11, 12], len: 32, hash: fnv1a(&image[8..40]) };
        let is_in = |image: &[u8]| {
            // SAFETY: `image` is all there.
            unsafe { it.is_in(image.as_ptr() as usize, image.len()) }
        };
        assert!(is_in(&image));
        assert!(is_in(&image[..40]) && !is_in(&image[..39]), "nothing past the image is read");
        for changed in [8, 20, 39] {
            let mut other = image.clone();
            other[changed] ^= 1;
            assert!(!is_in(&other), "byte {changed}");
        }
        let mut after = image.clone();
        after[40] ^= 1;
        assert!(is_in(&after));
    }
}
