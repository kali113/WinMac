// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
//! What the fixes of the title's own races share: how their switches are read, and the comparison of every place a
//! fix touches or relies on before its first write.

/// A few bytes of the title's code at an offset from its image base.
#[derive(Clone, Copy)]
pub struct Site {
    pub rva: usize,
    pub bytes: &'static [u8],
}

/// A switch that is on unless it is set to `0`.
pub fn on_unless_zero(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim() != "0")
}

/// A switch that is off unless it asks to be on.
pub fn on_if_asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
}

/// Compares every site with `image`, the title's mapped image. The first that differs is named, by its offset.
pub fn compare(image: &[u8], sites: &[Site]) -> Result<(), String> {
    for site in sites {
        let found = site.rva.checked_add(site.bytes.len()).and_then(|end| image.get(site.rva..end));
        if found != Some(site.bytes) {
            return Err(format!("the code at +{:#x} is not the supported build's", site.rva));
        }
    }
    Ok(())
}

/// [`compare`] for the image mapped at `base`.
///
/// # Safety
/// `size` bytes at `base` are mapped and readable, and nothing writes them meanwhile.
#[cfg(windows)]
pub unsafe fn compare_mapped(base: usize, size: usize, sites: &[Site]) -> Result<(), String> {
    for site in sites {
        if site.rva.checked_add(site.bytes.len()).is_none_or(|end| end > size) {
            return Err(format!("+{:#x} lies outside the image", site.rva));
        }
        // SAFETY: inside the image, by the check above; only these bytes are looked at.
        let found = unsafe { std::slice::from_raw_parts((base + site.rva) as *const u8, site.bytes.len()) };
        compare(found, &[Site { rva: 0, ..*site }])
            .map_err(|_| format!("the code at +{:#x} is not the supported build's", site.rva))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_read_as_documented() {
        assert!(on_unless_zero(None) && on_unless_zero(Some("1")) && on_unless_zero(Some("")));
        assert!(!on_unless_zero(Some("0")) && !on_unless_zero(Some(" 0 ")));
        for yes in ["1", "true", "ON", " yes "] {
            assert!(on_if_asked(Some(yes)), "{yes}");
        }
        for no in [None, Some(""), Some("0"), Some("off"), Some("2")] {
            assert!(!on_if_asked(no), "{no:?}");
        }
    }

    #[test]
    fn one_other_byte_refuses_the_whole_set() {
        let image = [1u8, 2, 3, 4, 5, 6];
        let good = Site { rva: 1, bytes: &[2, 3] };
        assert!(compare(&image, &[good, Site { rva: 4, bytes: &[5, 6] }]).is_ok());
        let why = compare(&image, &[good, Site { rva: 4, bytes: &[5, 7] }]).unwrap_err();
        assert!(why.contains("+0x4"), "{why}");
        assert!(compare(&image, &[Site { rva: 5, bytes: &[6, 0] }]).is_err());
        assert!(compare(&image, &[Site { rva: usize::MAX, bytes: &[6] }]).is_err());
    }
}
