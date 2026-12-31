//! Antialiased Tabler coverage masks, tinted and cached per DPI and theme.
#![allow(unsafe_code)]
use super::Icon;
use std::{cell::RefCell, collections::BTreeMap};
use windows::Win32::{
    Foundation::{COLORREF, RECT},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
        GdiAlphaBlend, HBITMAP, HDC, HGDIOBJ, SelectObject,
    },
};

const ATLAS: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/icons/tabler/atlas.bin"
));
const CAPACITY: usize = 64;
type Cache = BTreeMap<(u8, i32, u32), Glyph>;
thread_local! { static CACHE: RefCell<Cache> = const { RefCell::new(BTreeMap::new()) }; }

struct Glyph {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    size: i32,
}
impl Drop for Glyph {
    fn drop(&mut self) {
        // SAFETY: restore the DC's original bitmap before releasing both owned objects.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

fn size_at(index: usize) -> Option<i32> {
    let bytes = ATLAS.get(8 + index * 2..10 + index * 2)?;
    Some(i32::from(u16::from_le_bytes(bytes.try_into().ok()?)))
}
fn variant(icon: Icon, desired: i32) -> Option<(i32, usize)> {
    if ATLAS.get(..5)? != b"ATBI\x01" || ATLAS[6] == 0 {
        return None;
    }
    let sizes = usize::from(ATLAS[6]);
    let selected = (0..sizes)
        .find(|index| size_at(*index).is_some_and(|size| size >= desired))
        .unwrap_or(sizes - 1);
    Some((
        size_at(selected)?,
        usize::from(icon as u8) * sizes + selected,
    ))
}
fn coverage(index: usize, size: i32) -> Option<Vec<u8>> {
    if !(1..=100).contains(&size) {
        return None;
    }
    let entry = 8 + usize::from(*ATLAS.get(6)?) * 2 + index * 8;
    let offset = usize::try_from(u32::from_le_bytes(
        ATLAS.get(entry..entry + 4)?.try_into().ok()?,
    ))
    .ok()?;
    let length = usize::try_from(u32::from_le_bytes(
        ATLAS.get(entry + 4..entry + 8)?.try_into().ok()?,
    ))
    .ok()?;
    let data = ATLAS.get(offset..offset.checked_add(length)?)?;
    let count = usize::try_from(size * size).ok()?;
    let mut alpha = Vec::with_capacity(count);
    let (runs, remainder) = data.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    for [run, value] in runs {
        if *run == 0 || alpha.len() + usize::from(*run) > count {
            return None;
        }
        alpha.resize(alpha.len() + usize::from(*run), *value);
    }
    (alpha.len() == count).then_some(alpha)
}

fn create(dc: HDC, icon: Icon, desired: i32, color: COLORREF) -> Option<Glyph> {
    let (size, index) = variant(icon, desired)?;
    let alpha = coverage(index, size)?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>()).ok()?,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: a top-down 32bpp DIB owns size*size aligned pixels until Glyph::drop.
    unsafe {
        let mut pixels = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            Some(dc),
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut pixels,
            None,
            0,
        )
        .ok()?;
        let memory = CreateCompatibleDC(Some(dc));
        if memory.is_invalid() || pixels.is_null() {
            let _ = DeleteObject(bitmap.into());
            if !memory.is_invalid() {
                let _ = DeleteDC(memory);
            }
            return None;
        }
        let output = std::slice::from_raw_parts_mut(pixels.cast::<u32>(), alpha.len());
        for (pixel, alpha) in output.iter_mut().zip(alpha) {
            let a = u32::from(alpha);
            let red = (color.0 & 255) * a / 255;
            let green = ((color.0 >> 8) & 255) * a / 255;
            let blue = ((color.0 >> 16) & 255) * a / 255;
            *pixel = blue | green << 8 | red << 16 | a << 24;
        }
        let previous = SelectObject(memory, bitmap.into());
        Some(Glyph {
            dc: memory,
            bitmap,
            previous,
            size,
        })
    }
}

pub(super) fn paint(dc: HDC, rect: RECT, icon: Icon, color: COLORREF, pixels: i32) {
    let pixels = pixels.clamp(1, 100);
    CACHE.with(|cache| {
        let Ok(mut cache) = cache.try_borrow_mut() else {
            return;
        };
        let key = (icon as u8, pixels, color.0);
        if !cache.contains_key(&key) {
            if cache.len() >= CAPACITY {
                cache.clear();
            }
            let Some(bitmap) = create(dc, icon, pixels, color) else {
                return;
            };
            cache.insert(key, bitmap);
        }
        if let Some(bitmap) = cache.get(&key) {
            let blend = BLENDFUNCTION {
                BlendOp: u8::try_from(AC_SRC_OVER).unwrap(),
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: u8::try_from(AC_SRC_ALPHA).unwrap(),
            };
            // SAFETY: the cached source DC/bitmap and destination HDC remain valid for this call.
            unsafe {
                let _ = GdiAlphaBlend(
                    dc,
                    rect.left + (rect.right - rect.left - pixels) / 2,
                    rect.top + (rect.bottom - rect.top - pixels) / 2,
                    pixels,
                    pixels,
                    bitmap.dc,
                    0,
                    0,
                    bitmap.size,
                    bitmap.size,
                    blend,
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_exported_variants_have_valid_antialiased_coverage() {
        assert_eq!(&ATLAS[..5], b"ATBI\x01");
        assert_eq!(ATLAS[5], 10);
        for icon in [
            Icon::Download,
            Icon::Sun,
            Icon::Moon,
            Icon::Display,
            Icon::Network,
            Icon::Wifi,
            Icon::WifiOff,
            Icon::Usb,
            Icon::Devices,
            Icon::ChevronDown,
        ] {
            for n in 0..usize::from(ATLAS[6]) {
                let size = size_at(n).unwrap();
                let (_, index) = variant(icon, size).unwrap();
                let alpha = coverage(index, size).unwrap();
                assert_eq!(alpha.len(), usize::try_from(size * size).unwrap());
                assert!(alpha.contains(&0));
                assert!(alpha.iter().any(|value| *value > 0 && *value < 255));
            }
        }
    }
}
