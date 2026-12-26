//! `WINMAC_IMAGE_PAGES=1` (off by default): the prepared copy of a title's image laid out so that Wine maps it, adapted
//! from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! Wine maps a section of a program from its file only where the section stands at a multiple of 4096 bytes in it
//! (`map_file_into_view`), and reads any other into memory of the process's own. Linkers place sections at multiples of
//! 512, so a title's code and constants, which nothing changes, are all copied at each start and are private memory that
//! macOS can only compress or swap. In whole pages they are the file's own pages.
//!
//! The image in memory is the same, byte for byte: only four numbers of the headers change, those that say where things
//! lie in the file.

use std::borrow::Cow;
use std::path::Path;

use anyhow::{Context, Result};
use winmac_pe::ImageInfo;
use winmac_pe::layout::{self, read_u32};

use crate::PreparedImage;
use crate::publish::{write_if_changed, write_pieces_if_changed};

const SWITCH: &str = "WINMAC_IMAGE_PAGES";
/// The page an x86-64 process maps files by.
const PAGE: usize = 0x1000;
/// What a loader rounds a section's place and size in the file to, whatever `FileAlignment` says.
const SECTOR: usize = 0x200;

/// Makes the file at `path` the prepared image: in whole pages with the switch, else as it is.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn write(path: &Path, prepared: &PreparedImage) -> Result<()> {
    let on = asked(std::env::var(SWITCH).ok().as_deref());
    write_as(path, &prepared.bytes, &prepared.info, on).with_context(|| format!("publishing {}", path.display()))
}

fn asked(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on" | "true" | "yes"))
}

/// Where the image in whole pages cannot be written (a full disk, a file in use), a file that holds the image as it is
/// does too: only the places in the file differ, and the next start tries again.
fn write_as(path: &Path, bytes: &[u8], info: &ImageInfo, whole: bool) -> std::io::Result<()> {
    if whole {
        match in_whole_pages(bytes, info) {
            Some(pieces) => match write_pieces_if_changed(path, &pieces) {
                Ok(()) => {
                    let name = path.file_name().unwrap_or_default().display();
                    println!("image pages    on ({name} is mapped, not copied into memory)");
                    return Ok(());
                }
                Err(error) => println!("image pages    off: the program file could not be laid out anew: {error}"),
            },
            None => println!("image pages    off: this program file cannot lie in whole pages"),
        }
    }
    write_if_changed(path, bytes)
}

/// `image`, whose sections `info` lists, with each section's bytes at the next whole page of the file: in pieces that
/// follow one another, of which only the headers are new. `None` where the headers leave no room, or name places in the
/// file that a loader would round.
fn in_whole_pages<'a>(image: &'a [u8], info: &ImageInfo) -> Option<Vec<Cow<'a, [u8]>>> {
    static ZEROS: [u8; PAGE] = [0; PAGE];
    let opt = layout::optional_header_offset(image)?;
    let table = layout::section_headers_offset(image)?;
    let used = read_u32(image, opt + layout::OPT_SIZE_OF_HEADERS)? as usize;
    let room = used.checked_next_multiple_of(PAGE)?;
    let first = info.sections.iter().map(|section| section.rva as usize).min()?;
    let alignment = read_u32(image, opt + layout::OPT_SECTION_ALIGNMENT)? as usize;
    if room > first || alignment < PAGE {
        return None;
    }
    let mut headers = image.get(..used)?.to_vec();
    headers.resize(room, 0);
    put(&mut headers, opt + layout::OPT_FILE_ALIGNMENT, PAGE)?;
    put(&mut headers, opt + layout::OPT_SIZE_OF_HEADERS, room)?;
    let (mut at, mut pieces) = (room, vec![Cow::Borrowed(&[][..])]);
    for (i, section) in info.sections.iter().enumerate() {
        if section.file_size == 0 {
            continue;
        }
        let (start, len) = (section.file_offset as usize, section.file_size as usize);
        if !start.is_multiple_of(SECTOR) || !len.is_multiple_of(SECTOR) {
            return None;
        }
        let whole = len.checked_next_multiple_of(PAGE)?;
        let header = table + i * layout::SECTION_HEADER_SIZE;
        put(&mut headers, header + layout::SECTION_SIZE_OF_RAW_DATA, whole)?;
        put(&mut headers, header + layout::SECTION_POINTER_TO_RAW_DATA, at)?;
        pieces.push(Cow::Borrowed(image.get(start..start.checked_add(len)?)?));
        pieces.push(Cow::Borrowed(&ZEROS[..whole - len]));
        at = at.checked_add(whole)?;
    }
    pieces[0] = Cow::Owned(headers);
    Some(pieces)
}

fn put(headers: &mut [u8], at: usize, value: usize) -> Option<()> {
    let value = u32::try_from(value).ok()?;
    headers.get_mut(at..at.checked_add(4)?)?.copy_from_slice(&value.to_le_bytes());
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPT: usize = 0x98;
    const TABLE: usize = OPT + 240;

    fn pattern(seed: u8, len: usize) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed) | 1).collect()
    }

    /// An image of three sections as a linker lays them out, none at a whole page of the file: code, data with more room
    /// than bytes, and a last one. Its sections' bytes, by address in the image.
    fn small_image() -> (Vec<u8>, [(usize, Vec<u8>); 3]) {
        let sections = [(0x1000, pattern(3, 0x1400)), (0x3000, pattern(77, 0x200)), (0x6000, pattern(150, 0xa00))];
        let mut at = 0x400;
        let mut file = vec![0; at];
        let mut put = |at: usize, value: &[u8]| file[at..at + value.len()].copy_from_slice(value);
        put(0, b"MZ");
        put(0x3c, &0x80u32.to_le_bytes());
        put(0x80, b"PE\0\0");
        put(0x84, &0x8664u16.to_le_bytes()); // AMD64
        put(0x86, &3u16.to_le_bytes()); // sections
        put(0x94, &240u16.to_le_bytes()); // SizeOfOptionalHeader
        put(0x96, &0x2022u16.to_le_bytes()); // a DLL, large addresses
        put(OPT, &0x20bu16.to_le_bytes()); // PE32+
        put(OPT + 24, &0x1_8000_0000u64.to_le_bytes()); // ImageBase
        put(OPT + 32, &0x1000u32.to_le_bytes()); // SectionAlignment
        put(OPT + 36, &0x200u32.to_le_bytes()); // FileAlignment
        put(OPT + 40, &6u16.to_le_bytes()); // operating system
        put(OPT + 48, &6u16.to_le_bytes()); // subsystem's version
        put(OPT + 56, &0x7000u32.to_le_bytes()); // SizeOfImage
        put(OPT + 60, &0x400u32.to_le_bytes()); // SizeOfHeaders
        put(OPT + 68, &3u16.to_le_bytes()); // console
        put(OPT + 70, &0x160u16.to_le_bytes()); // may lie anywhere, no code in data
        put(OPT + 108, &16u32.to_le_bytes()); // data directories
        let kinds = [(0x1400u32, 0x6000_0020u32), (0x2800, 0xc000_0040), (0xa00, 0x4000_0040)];
        for (i, ((rva, bytes), (room, flags))) in sections.iter().zip(kinds).enumerate() {
            let header = TABLE + i * 40;
            put(header, format!(".s{i}").as_bytes());
            put(header + 8, &room.to_le_bytes());
            put(header + 12, &(*rva as u32).to_le_bytes());
            put(header + 16, &(bytes.len() as u32).to_le_bytes());
            put(header + 20, &(at as u32).to_le_bytes());
            put(header + 36, &flags.to_le_bytes());
            at += bytes.len();
        }
        sections.iter().for_each(|(_, bytes)| file.extend_from_slice(bytes));
        (file, sections)
    }

    fn moved(image: &[u8]) -> Option<Vec<u8>> {
        Some(in_whole_pages(image, &ImageInfo::parse(image).unwrap())?.concat())
    }

    #[test]
    fn off_unless_asked_for() {
        for (value, on) in [(None, false), (Some("0"), false), (Some(""), false), (Some("1"), true)] {
            assert_eq!(asked(value), on, "{value:?}");
        }
    }

    #[test]
    fn whole_pages_move_each_section_and_change_nothing_it_holds() {
        let (image, sections) = small_image();
        let new = moved(&image).unwrap();
        let info = ImageInfo::parse(&new).unwrap();
        for (section, (rva, bytes)) in info.sections.iter().zip(&sections) {
            let at = section.file_offset as usize;
            assert_eq!((section.rva as usize, at % PAGE), (*rva, 0));
            let held = &new[at..at + section.file_size as usize];
            assert_eq!(held[..bytes.len()], bytes[..]);
            assert!(held[bytes.len()..].iter().all(|&byte| byte == 0), "filled up to the page's end");
        }
        // The headers are the old ones but for the fields that say where things lie in the file.
        let mut headers = new[..0x400].to_vec();
        for at in [OPT + 36, OPT + 60].into_iter().chain((0..3).flat_map(|i| [TABLE + i * 40 + 16, TABLE + i * 40 + 20])) {
            headers[at..at + 4].copy_from_slice(&image[at..at + 4]);
        }
        assert_eq!(headers, image[..0x400]);
        assert_eq!((read_u32(&new, OPT + 36), read_u32(&new, OPT + 60)), (Some(0x1000), Some(0x1000)));
        assert_eq!(moved(&new).unwrap(), new, "an image that lies in whole pages stays");
    }

    #[test]
    fn an_image_that_cannot_lie_in_whole_pages_is_left_alone() {
        let with = |at: usize, value: u32| {
            let mut image = small_image().0;
            image[at..at + 4].copy_from_slice(&value.to_le_bytes());
            image.extend([0; 0x10]);
            moved(&image)
        };
        assert!(with(OPT + 32, 0x200).is_none(), "sections closer than a page in memory");
        assert!(with(OPT + 60, 0x1200).is_none(), "headers that reach into the first section");
        assert!(with(TABLE + 16, 0x3f0).is_none(), "a size that a loader rounds");
        assert!(with(TABLE + 80 + 20, 0x1a10).is_none(), "a place that a loader rounds");
    }

    #[test]
    fn off_writes_the_prepared_bytes_and_on_the_moved_ones() {
        let (image, _) = small_image();
        let info = ImageInfo::parse(&image).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.dll");
        for (whole, held) in [(false, image.clone()), (true, moved(&image).unwrap()), (false, image.clone())] {
            write_as(&path, &image, &info, whole).unwrap();
            assert!(std::fs::read(&path).unwrap() == held);
        }
    }

    /// The Windows loader (Wine's in our tests) gives the same image in memory for both files.
    #[cfg(windows)]
    #[test]
    fn both_files_are_the_same_image_in_memory() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryExW;

        let (image, sections) = small_image();
        let info = ImageInfo::parse(&image).unwrap();
        let dir = tempfile::tempdir().unwrap();
        for (name, whole) in [("as-it-is.dll", false), ("whole-pages.dll", true)] {
            let path = dir.path().join(name);
            write_as(&path, &image, &info, whole).unwrap();
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: a NUL-terminated path; the image has neither an entry point nor imports.
            let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0) };
            assert!(!module.is_null(), "{name}: {}", std::io::Error::last_os_error());
            for (rva, bytes) in &sections {
                let room = bytes.len().next_multiple_of(PAGE);
                // SAFETY: the image is mapped, and each section's pages lie in it and may be read.
                let mapped = unsafe { std::slice::from_raw_parts((module as *const u8).add(*rva), room) };
                assert_eq!(mapped[..bytes.len()], bytes[..], "{name}: the section at {rva:#x}");
                assert!(mapped[bytes.len()..].iter().all(|&byte| byte == 0), "{name}: behind {rva:#x}");
            }
            // SAFETY: the reference taken above, given back once.
            unsafe { FreeLibrary(module) };
        }
    }

    /// A file that cannot be replaced: the image as it is does, another file does not.
    #[cfg(windows)]
    #[test]
    fn an_image_in_use_is_used_as_it_is() {
        use std::os::windows::fs::OpenOptionsExt;

        let (image, _) = small_image();
        let info = ImageInfo::parse(&image).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.dll");
        for (held, taken) in [(image.clone(), true), (pattern(5, image.len()), false)] {
            std::fs::write(&path, &held).unwrap();
            // Like a mapped DLL: open without FILE_SHARE_DELETE, so replacing it fails.
            let in_use = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
            assert_eq!(write_as(&path, &image, &info, true).is_ok(), taken);
            assert!(std::fs::read(&path).unwrap() == held, "it stays as it was");
            drop(in_use);
        }
    }
}
