// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// Text in an image, read by the Apple Vision framework (through objc2).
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
fn recognize_text_macos(rgba_pixels: &[u8], width: u32, height: u32) -> Option<String> {
    use objc2::AllocAnyThread;
    use objc2_core_graphics::{
        CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    };
    use objc2_foundation::{NSArray, NSDictionary};
    use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};

    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba_pixels.len() < w * h * 4 {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        // The pixels as a CGImage, borrowed: it is gone before they are.
        // SAFETY: the provider reads `w * h * 4` bytes of `rgba_pixels`
        // (checked above), which outlive it; no release callback.
        let provider =
            unsafe { CGDataProvider::with_data(std::ptr::null_mut(), rgba_pixels.as_ptr().cast(), w * h * 4, None) }?;
        let space = CGColorSpace::new_device_rgb()?;
        // SAFETY: 8-bit RGBA rows of `w * 4` bytes, as the provider holds.
        let image = unsafe {
            CGImage::new(
                w,
                h,
                8,
                32,
                w * 4,
                Some(&space),
                CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }?;

        // Fast recognition, no language correction: for speed.
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Fast);
        request.setUsesLanguageCorrection(false);
        // SAFETY: no options, so none of the wrong type.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), &image, &NSDictionary::new())
        };
        let as_request: &VNRequest = &request;
        handler
            .performRequests_error(&NSArray::from_slice(&[as_request]))
            .ok()?;

        let lines: Vec<String> = (request.results()?.iter())
            .filter_map(|obs| obs.topCandidates(1).firstObject())
            .map(|text| text.string().to_string())
            .filter(|t| !t.is_empty())
            .collect();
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
