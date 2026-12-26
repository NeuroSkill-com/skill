// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! The few Foundation pieces NeuroSkill's macOS code needs, written on
//! `objc2`'s core runtime: strings, arrays, dictionaries, dates, data, errors
//! and geometry. The framework calls themselves (AppKit, EventKit,
//! CoreLocation, Vision, UserNotifications) are plain `msg_send!` in the
//! crate that makes them, which also links its framework.
//!
//! Everything goes through `objc2`'s typed `msg_send!` and [`Retained`]:
//! reference counting follows Cocoa's naming rules, and in debug builds each
//! message's argument and return types are checked against the method's.
//!
//! Empty on other platforms.
#![cfg(target_os = "macos")]

use std::ffi::{c_char, c_void, CStr};

pub use block2;
pub use objc2;
pub use objc2::rc::{autoreleasepool, Retained};
pub use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, Sel};
pub use objc2::{class, define_class, msg_send, sel};
use objc2::{Encode, Encoding, RefEncode};

// Foundation and AppKit are on every macOS; classes are found at run time,
// so the frameworks must be loaded.
#[link(name = "Foundation", kind = "framework")]
extern "C" {}
#[link(name = "AppKit", kind = "framework")]
extern "C" {}

/// An owned Objective-C object of any class.
pub type Id = Retained<AnyObject>;

/// The class named `name`, when the running macOS has it.
pub fn class_named(name: &CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

const NS_UTF8_STRING_ENCODING: usize = 4;

/// An `NSString` holding `s`.
pub fn ns_string(s: &str) -> Id {
    // SAFETY: `initWithBytes:length:encoding:` copies `s.len()` UTF-8 bytes
    // from a live slice; a valid UTF-8 input never yields nil.
    unsafe {
        let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSString), alloc];
        let obj: Option<Id> = msg_send![
            alloc,
            initWithBytes: s.as_ptr().cast::<c_void>(),
            length: s.len(),
            encoding: NS_UTF8_STRING_ENCODING
        ];
        obj.unwrap_or_else(|| msg_send![class!(NSString), string])
    }
}

/// The text of an `NSString`.
pub fn string(obj: &AnyObject) -> String {
    // SAFETY: `obj` is an NSString; `UTF8String` returns a NUL-terminated
    // buffer (or NULL) valid while the string lives, copied out at once.
    unsafe {
        let p: *const c_char = msg_send![obj, UTF8String];
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// The text of an optional `NSString`, `None` for nil or empty.
pub fn non_empty(obj: Option<&AnyObject>) -> Option<String> {
    obj.map(string).filter(|s| !s.is_empty())
}

/// Elements of an `NSArray`.
pub fn array(obj: &AnyObject) -> Vec<Id> {
    // SAFETY: `obj` is an NSArray; indices stay below its count.
    unsafe {
        let n: usize = msg_send![obj, count];
        (0..n)
            .filter_map(|i| {
                let item: Option<Id> = msg_send![obj, objectAtIndex: i];
                item
            })
            .collect()
    }
}

/// An `NSArray` of `items` (each retained by it).
pub fn ns_array(items: &[&AnyObject]) -> Id {
    // SAFETY: `arrayWithObjects:count:` reads `items.len()` object pointers.
    unsafe {
        let ptrs: Vec<*const AnyObject> = items.iter().map(|o| *o as *const AnyObject).collect();
        msg_send![class!(NSArray), arrayWithObjects: ptrs.as_ptr(), count: ptrs.len()]
    }
}

/// An empty `NSDictionary`.
pub fn ns_dictionary() -> Id {
    // SAFETY: a class method returning a new empty dictionary.
    unsafe { msg_send![class!(NSDictionary), dictionary] }
}

/// An `NSDate` at unix time `secs`.
pub fn date(secs: f64) -> Id {
    // SAFETY: a class method taking an NSTimeInterval (f64).
    unsafe { msg_send![class!(NSDate), dateWithTimeIntervalSince1970: secs] }
}

/// An `NSDate` `secs` from now.
pub fn date_from_now(secs: f64) -> Id {
    // SAFETY: a class method taking an NSTimeInterval (f64).
    unsafe { msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: secs] }
}

/// Unix time of an `NSDate`.
pub fn unix_time(date: &AnyObject) -> f64 {
    // SAFETY: `date` is an NSDate; the getter returns NSTimeInterval (f64).
    unsafe { msg_send![date, timeIntervalSince1970] }
}

/// The bytes of an `NSData`.
pub fn data_bytes(data: &AnyObject) -> Vec<u8> {
    // SAFETY: `data` is an NSData; `bytes` points at `length` bytes valid
    // while it lives, copied out at once.
    unsafe {
        let len: usize = msg_send![data, length];
        let p: *const c_void = msg_send![data, bytes];
        if p.is_null() || len == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(p.cast::<u8>(), len).to_vec()
        }
    }
}

/// Length of an `NSData`.
pub fn data_len(data: &AnyObject) -> usize {
    // SAFETY: `data` is an NSData.
    unsafe { msg_send![data, length] }
}

/// An `NSError`'s `localizedDescription`.
pub fn error_text(err: &AnyObject) -> String {
    // SAFETY: `err` is an NSError; the description is a non-nil NSString.
    let text: Option<Id> = unsafe { msg_send![err, localizedDescription] };
    text.map_or_else(|| "unknown error".into(), |t| string(&t))
}

/// Whether `obj` answers `sel` (for methods newer than the oldest macOS run).
pub fn responds(obj: &AnyObject, sel: Sel) -> bool {
    // SAFETY: NSObject's respondsToSelector:.
    let yes: Bool = unsafe { msg_send![obj, respondsToSelector: sel] };
    yes.as_bool()
}

// ── Geometry (CoreGraphics' structs, which NSPoint/NSSize/NSRect are) ────────

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

// SAFETY: the encodings are CoreGraphics' for these #[repr(C)] layouts
// (two doubles; a point then a size).
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: as above.
unsafe impl RefEncode for CGPoint {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}
// SAFETY: as above.
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: as above.
unsafe impl RefEncode for CGSize {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}
// SAFETY: as above.
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}
// SAFETY: as above.
unsafe impl RefEncode for CGRect {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_round_trip() {
        for s in ["", "plain", "ünïcödé — ✓", "multi\nline"] {
            assert_eq!(string(&ns_string(s)), s);
        }
        assert_eq!(non_empty(Some(&ns_string(""))), None);
    }

    #[test]
    fn arrays_dates_data() {
        let a = ns_string("a");
        let b = ns_string("b");
        let arr = ns_array(&[&a, &b]);
        let back: Vec<String> = array(&arr).iter().map(|o| string(o)).collect();
        assert_eq!(back, ["a", "b"]);
        assert_eq!(unix_time(&date(1_798_156_800.5)), 1_798_156_800.5);
        // SAFETY: NSData's dataWithBytes:length: copies 3 bytes from a live array.
        let data: Id =
            unsafe { msg_send![class!(NSData), dataWithBytes: [1u8, 2, 3].as_ptr().cast::<c_void>(), length: 3usize] };
        assert_eq!(data_bytes(&data), [1, 2, 3]);
        assert_eq!(data_len(&data), 3);
        assert!(responds(&arr, sel!(count)));
        assert!(class_named(c"NSWorkspace").is_some());
    }

    #[test]
    fn rects_go_through_messages() {
        // SAFETY: NSValue boxes and unboxes an NSRect (CGRect).
        unsafe {
            let r = CGRect {
                origin: CGPoint { x: 1.0, y: 2.0 },
                size: CGSize {
                    width: 3.0,
                    height: 4.0,
                },
            };
            let v: Id = msg_send![class!(NSValue), valueWithRect: r];
            let back: CGRect = msg_send![&*v, rectValue];
            assert_eq!(back, r);
        }
    }
}
