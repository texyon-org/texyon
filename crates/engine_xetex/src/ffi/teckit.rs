//! Safe handles over the C libraries of the native font layer: HarfBuzz tags
//! and TECkit converters. Every raw pointer stays inside this module.

use std::ffi::{CString, c_char, c_int, c_long, c_void};
use std::ptr::{self, NonNull};
use std::{mem, slice};

unsafe extern "C" {

    // TECkit_Status is a C `long`, which is 32-bit on wasm32 and Windows.
    fn TECkit_CreateConverter(
        mapping: *const u8,
        mapping_size: u32,
        map_forward: u8,
        source_form: u16,
        target_form: u16,
        converter: *mut *mut c_void,
    ) -> c_long;
    fn TECkit_ConvertBuffer(
        converter: *mut c_void,
        in_buffer: *const u8,
        in_length: u32,
        in_used: *mut u32,
        out_buffer: *mut u8,
        out_length: u32,
        out_used: *mut u32,
        input_is_complete: u8,
    ) -> c_long;
    fn TECkit_ResetConverter(converter: *mut c_void) -> c_long;
    fn TECkit_DisposeConverter(converter: *mut c_void) -> c_long;
}

/// Calls `f` with `bytes` as a C string, empty if `bytes` holds a NUL.
pub(crate) fn with_c_str<R>(bytes: &[u8], f: impl FnOnce(*const c_char) -> R) -> R {
    let s = CString::new(bytes).unwrap_or_default();
    f(s.as_ptr())
}

pub(crate) fn hb_tag(tag: &[u8]) -> u32 {
    // SAFETY: `tag` is valid for the length passed.
    unsafe {
        texyon_bridge_harfbuzz::sys::hb_tag_from_string(tag.as_ptr().cast(), tag.len() as c_int)
    }
}

pub(crate) struct FontMappingHandle {
    raw: NonNull<c_void>,
}

impl Drop for FontMappingHandle {
    fn drop(&mut self) {
        // SAFETY: the converter is owned here and the last owner is dropping it.
        unsafe { TECkit_DisposeConverter(self.raw.as_ptr()) };
    }
}

pub(crate) const K_STATUS_NO_ERROR: c_long = 0;
pub(crate) const K_STATUS_OUTPUT_BUFFER_FULL: c_long = 1;

impl FontMappingHandle {
    pub(crate) fn new(
        mapping: Option<&[u8]>,
        map_forward: bool,
        source_form: u16,
        target_form: u16,
    ) -> (Option<FontMappingHandle>, c_long) {
        let mut raw: *mut c_void = ptr::null_mut();
        let (mapping_ptr, mapping_len) =
            mapping.map_or((ptr::null(), 0), |m| (m.as_ptr(), m.len()));
        // SAFETY: the mapping is valid for its length and `raw` is a valid out-parameter.
        let status = unsafe {
            TECkit_CreateConverter(
                mapping_ptr,
                mapping_len as u32,
                u8::from(map_forward),
                source_form,
                target_form,
                &mut raw,
            )
        };
        (
            NonNull::new(raw).map(|raw| FontMappingHandle { raw }),
            status,
        )
    }

    /// Converts all of `input` into `output`, then resets the converter.
    /// Returns the status and the bytes written.
    pub(crate) fn convert(&self, input: &[u8], output: &mut [u8]) -> (c_long, u32) {
        let (mut in_used, mut out_used) = (0u32, 0u32);
        // SAFETY: the converter is live and the buffers and counts are valid
        // for the lengths passed.
        unsafe {
            let status = TECkit_ConvertBuffer(
                self.raw.as_ptr(),
                input.as_ptr(),
                input.len() as u32,
                &mut in_used,
                output.as_mut_ptr(),
                output.len() as u32,
                &mut out_used,
                1,
            );
            TECkit_ResetConverter(self.raw.as_ptr());
            (status, out_used)
        }
    }
}

fn utf16_bytes(units: &[u16]) -> &[u8] {
    // SAFETY: `u16` has no padding, so the view covers initialised bytes.
    unsafe { slice::from_raw_parts(units.as_ptr().cast(), mem::size_of_val(units)) }
}

fn utf16_bytes_mut(units: &mut [u16]) -> &mut [u8] {
    // SAFETY: as in `utf16_bytes`, and any bytes written form valid `u16`s.
    unsafe { slice::from_raw_parts_mut(units.as_mut_ptr().cast(), mem::size_of_val(units)) }
}

impl FontMappingHandle {
    fn convert_units(&self, input: &[u16], output: &mut [u16]) -> (c_long, u32) {
        self.convert(utf16_bytes(input), utf16_bytes_mut(output))
    }

    /// Maps `input` into `out`, which is left empty when the mapping fails.
    pub(crate) fn map_units(&self, input: &[u16], out: &mut Vec<u16>) {
        let step = input.len() + 16;
        let mut room = step;
        loop {
            out.clear();
            out.resize(room, 0);
            let (status, used) = self.convert_units(input, out);
            match status {
                K_STATUS_NO_ERROR => {
                    out.truncate(usize::try_from(used / 2).unwrap_or(room));
                    return;
                }
                K_STATUS_OUTPUT_BUFFER_FULL => room += step,
                _ => {
                    out.clear();
                    return;
                }
            }
        }
    }
}
