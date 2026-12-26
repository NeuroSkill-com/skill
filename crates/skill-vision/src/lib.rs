// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// Text in an image, read by the Apple Vision framework.
// On non-macOS platforms, `recognize_text` is a no-op that returns `None`.

/// Recognize text in an RGBA image using Apple Vision framework.
///
/// Runs on GPU / Apple Neural Engine via `VNRecognizeTextRequest`.
/// Typically completes in 20–50 ms for a 768×768 image.
///
/// # Arguments
/// * `rgba_pixels` — Raw RGBA pixel data (4 bytes per pixel, row-major).
/// * `width`       — Image width in pixels.
/// * `height`      — Image height in pixels.
///
/// # Returns
/// `Some(text)` with extracted text (lines separated by `\n`), or `None`
/// if no text was found or the platform doesn't support it.
pub fn recognize_text(rgba_pixels: &[u8], width: u32, height: u32) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        recognize_text_macos(rgba_pixels, width, height)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (rgba_pixels, width, height);
        None
    }
}

/// Convenience: run OCR on raw PNG/JPEG/WebP bytes.
///
/// Decodes the image, converts to RGBA, and calls [`recognize_text`].
/// Requires the `image` crate (which is already a dependency of the
/// consuming crate).
pub fn recognize_text_from_png(png_bytes: &[u8]) -> Option<String> {
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    recognize_text(img.as_raw(), w, h)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use skill_objc::objc2::{Encoding, RefEncode};

    /// CoreGraphics' opaque types, typed so a message taking a `CGImageRef`
    /// is checked against it.
    #[repr(C)]
    pub struct CGImage {
        _p: [u8; 0],
    }
    #[repr(C)]
    pub struct CGColorSpace {
        _p: [u8; 0],
    }
    #[repr(C)]
    pub struct CGDataProvider {
        _p: [u8; 0],
    }
    // SAFETY: the encoding CoreGraphics' headers give a `CGImageRef`.
    unsafe impl RefEncode for CGImage {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
    }

    /// `kCGImageAlphaPremultipliedLast`.
    pub const ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    /// `kCGRenderingIntentDefault`.
    pub const RENDERING_INTENT_DEFAULT: i32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        pub fn CGDataProviderCreateWithData(
            info: *mut c_void,
            data: *const c_void,
            size: usize,
            release: Option<unsafe extern "C" fn(*mut c_void, *const c_void, usize)>,
        ) -> *mut CGDataProvider;
        pub fn CGDataProviderRelease(provider: *mut CGDataProvider);
        pub fn CGColorSpaceCreateDeviceRGB() -> *mut CGColorSpace;
        pub fn CGColorSpaceRelease(space: *mut CGColorSpace);
        #[allow(clippy::too_many_arguments)]
        pub fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: *mut CGColorSpace,
            bitmap_info: u32,
            provider: *mut CGDataProvider,
            decode: *const f64,
            should_interpolate: bool,
            intent: i32,
        ) -> *mut CGImage;
        pub fn CGImageRelease(image: *mut CGImage);
    }

    #[link(name = "Vision", kind = "framework")]
    extern "C" {}

    /// `VNRequestTextRecognitionLevelFast`.
    pub const RECOGNITION_FAST: isize = 1;
}

#[cfg(target_os = "macos")]
fn recognize_text_macos(rgba_pixels: &[u8], width: u32, height: u32) -> Option<String> {
    use mac::*;
    use skill_objc::{array, class, msg_send, ns_array, ns_dictionary, string, AnyObject, Bool, Id};

    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba_pixels.len() < w * h * 4 {
        return None;
    }
    skill_objc::autoreleasepool(|_| {
        // The pixels as a CGImage, borrowed: it is gone before they are.
        // SAFETY: the provider reads `w * h * 4` bytes of `rgba_pixels`
        // (checked above), which outlive it (no release callback); the
        // image is 8-bit RGBA rows of `w * 4` bytes, as the provider holds.
        // Each CoreGraphics object is released below, nulls checked.
        let image = unsafe {
            let provider =
                CGDataProviderCreateWithData(std::ptr::null_mut(), rgba_pixels.as_ptr().cast(), w * h * 4, None);
            let space = CGColorSpaceCreateDeviceRGB();
            let image = if provider.is_null() || space.is_null() {
                std::ptr::null_mut()
            } else {
                CGImageCreate(
                    w,
                    h,
                    8,
                    32,
                    w * 4,
                    space,
                    ALPHA_PREMULTIPLIED_LAST,
                    provider,
                    std::ptr::null(),
                    false,
                    RENDERING_INTENT_DEFAULT,
                )
            };
            if !space.is_null() {
                CGColorSpaceRelease(space);
            }
            if !provider.is_null() {
                CGDataProviderRelease(provider);
            }
            image
        };
        if image.is_null() {
            return None;
        }

        // SAFETY: Vision's documented API: a text request (fast, no language
        // correction), an image handler over the CGImage with no options,
        // `performRequests:error:` taking an NSArray of requests and an
        // NSError out-pointer; results are VNRecognizedTextObservations whose
        // `topCandidates:` give VNRecognizedText with a `string`.
        let lines = unsafe {
            let request: Id = msg_send![class!(VNRecognizeTextRequest), new];
            let _: () = msg_send![&request, setRecognitionLevel: RECOGNITION_FAST];
            let _: () = msg_send![&request, setUsesLanguageCorrection: false];
            let alloc: skill_objc::objc2::rc::Allocated<AnyObject> = msg_send![class!(VNImageRequestHandler), alloc];
            let handler: Option<Id> = msg_send![alloc, initWithCGImage: image.cast_const(), options: &*ns_dictionary()];
            let lines = handler.and_then(|handler| {
                let mut error: *mut AnyObject = std::ptr::null_mut();
                let ok: Bool = msg_send![&handler, performRequests: &*ns_array(&[&request]), error: &mut error];
                if !ok.as_bool() {
                    return None;
                }
                // (nil until a request has run)
                let results: Option<Id> = msg_send![&request, results];
                let results = results?;
                Some(
                    array(&results)
                        .iter()
                        .filter_map(|obs| {
                            let top: Option<Id> = msg_send![&**obs, topCandidates: 1usize];
                            let first: Option<Id> = msg_send![&top?, firstObject];
                            let text: Option<Id> = msg_send![&first?, string];
                            text.map(|t| string(&t))
                        })
                        .filter(|t| !t.is_empty())
                        .collect::<Vec<String>>(),
                )
            });
            CGImageRelease(image);
            lines?
        };
        let text = lines.join("\n").trim().to_string();
        (!text.is_empty()).then_some(text)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn empty_image_returns_none() {
        assert!(super::recognize_text(&[], 0, 0).is_none());
    }

    #[test]
    fn too_small_buffer_returns_none() {
        assert!(super::recognize_text(&[0; 4], 2, 2).is_none());
    }

    /// The About screen's words are read, light and dark: Vision is reached
    /// and its text comes back whole.
    #[test]
    #[cfg(target_os = "macos")]
    fn the_about_screen_is_read() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/screenshots");
        for theme in ["light", "dark"] {
            let png = std::fs::read(dir.join(format!("about-{theme}.png"))).unwrap();
            let text = super::recognize_text_from_png(&png).unwrap_or_default();
            for words in [
                "NeuroSkill",
                "Open-source EEG-powered cognitive assistant",
                "Lead Developer",
            ] {
                assert!(text.contains(words), "{theme}: no {words:?} in {text:?}");
            }
        }
    }

    /// Every screenshot under `docs/screenshots` (or those named by
    /// `OCR_FILES`, `:`-separated), read: to compare by eye.
    #[test]
    #[ignore = "prints the text of every screenshot"]
    fn print_the_text_of_the_screenshots() {
        let files: Vec<std::path::PathBuf> = match std::env::var("OCR_FILES") {
            Ok(v) => v.split(':').map(Into::into).collect(),
            Err(_) => {
                let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/screenshots");
                let mut f: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
                f.sort();
                f
            }
        };
        for f in files {
            let text = super::recognize_text_from_png(&std::fs::read(&f).unwrap());
            println!("== {}\n{}", f.display(), text.as_deref().unwrap_or("(none)"));
        }
    }
}
