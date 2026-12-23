use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use glam::Vec2;
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyClass;
use objc2::{msg_send, AnyThread, MainThreadMarker};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGColorSpace, CGContext, CGDisplayBounds, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGInterpolationQuality, CGMainDisplayID, CGPreflightScreenCaptureAccess,
};
use objc2_foundation::{NSArray, NSError, NSProcessInfo};
use objc2_screen_capture_kit::{SCContentFilter, SCShareableContent, SCStreamConfiguration};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::{find_red, reduced_size, Request};

pub(super) fn request(window: &Window, request: Arc<Request>) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the live winit window owns the view, and we are on the AppKit thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(native_window) = view.window() else {
        return;
    };
    let Ok(window_id) = u32::try_from(native_window.windowNumber()) else {
        return;
    };
    if window_id == 0 {
        return;
    }

    // On macOS the overlay is positioned over the main display in logical points.
    let display = CGMainDisplayID();
    let bounds = CGDisplayBounds(display);
    let size = Vec2::new(bounds.size.width as f32, bounds.size.height as f32);
    if !size.is_finite() || size.min_element() <= 0.0 {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("red-screen-capture".into())
        .spawn(move || {
            autoreleasepool(|_| {
                // Check without opening the system's permission prompt.
                if request.is_current() && CGPreflightScreenCaptureAccess() {
                    if NSProcessInfo::processInfo()
                        .operatingSystemVersion()
                        .majorVersion
                        >= 14
                    {
                        capture_screen(display, window_id, size, request);
                    } else {
                        capture_legacy(bounds, window_id, size, &request);
                    }
                }
            });
        });
}

fn capture_screen(display_id: u32, window_id: u32, size: Vec2, request: Arc<Request>) {
    // Look up the class at runtime because it was introduced in macOS 14.
    let Some(manager) = AnyClass::get(c"SCScreenshotManager") else {
        return;
    };
    let completion = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            autoreleasepool(|_| {
                if !error.is_null() || !request.is_current() {
                    return;
                }
                // SAFETY: ScreenCaptureKit supplies a borrowed content object during the callback.
                let Some(content) = (unsafe { content.as_ref() }) else {
                    return;
                };
                // SAFETY: the following methods are available on macOS 14 and later. The array
                // and filter objects live through the call that schedules the next callback.
                unsafe {
                    let display = content
                        .displays()
                        .iter()
                        .find(|display| display.displayID() == display_id);
                    let overlay = content
                        .windows()
                        .iter()
                        .find(|window| window.windowID() == window_id);
                    // Skip if the overlay cannot be positively identified for exclusion.
                    let (Some(display), Some(overlay)) = (display, overlay) else {
                        return;
                    };
                    let filter = SCContentFilter::initWithDisplay_excludingWindows(
                        SCContentFilter::alloc(),
                        &display,
                        &NSArray::from_retained_slice(&[overlay]),
                    );
                    let config = SCStreamConfiguration::new();
                    let (width, height) = reduced_size(size);
                    config.setWidth(width);
                    config.setHeight(height);
                    config.setShowsCursor(false);
                    let request = Arc::clone(&request);
                    let on_image = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                        if error.is_null() && request.is_current() {
                            if let Some(image) = image.as_ref() {
                                analyze(image, size, &request);
                            }
                        }
                    });
                    let _: () = msg_send![
                        manager,
                        captureImageWithFilter: &*filter,
                        configuration: &*config,
                        completionHandler: &*on_image,
                    ];
                }
            });
        },
    );

    // SAFETY: the framework copies the heap block and supplies typed borrowed callback arguments.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&completion) };
}

// macOS 13 fallback. The overlay is raised to the screen saver layer, so reading below
// its exact window number captures the desktop and ordinary windows behind it.
#[allow(deprecated)]
fn capture_legacy(bounds: CGRect, window: u32, size: Vec2, request: &Request) {
    use objc2_core_graphics::{CGWindowImageOption, CGWindowListCreateImage, CGWindowListOption};

    if let Some(image) = CGWindowListCreateImage(
        bounds,
        CGWindowListOption::OptionOnScreenBelowWindow,
        window,
        CGWindowImageOption::NominalResolution,
    ) {
        analyze(&image, size, request);
    }
}

fn analyze(image: &CGImage, size: Vec2, request: &Request) {
    let (width, height) = reduced_size(size);
    if let Some(pixels) = image_pixels(image, width, height) {
        if let Some(point) = find_red(&pixels, width, height, request.percent) {
            request.finish(point * size);
        }
    }
}

fn image_pixels(image: &CGImage, width: usize, height: usize) -> Option<Vec<u8>> {
    extern "C" {
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            color_space: &CGColorSpace,
            bitmap_info: u32,
        ) -> Option<NonNull<CGContext>>;
    }

    let row = width * 4;
    let mut pixels = vec![0; row * height];
    // SAFETY: the bitmap allocation outlives the context. The format is little-endian XRGB,
    // giving bytes in B, G, R, unused order. The returned pointer is a Create-rule reference.
    let context = unsafe {
        let color_space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
        let bitmap_info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0;
        CFRetained::from_raw(CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            row,
            &color_space,
            bitmap_info,
        )?)
    };
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    let rect = CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64));
    CGContext::draw_image(Some(&context), rect, Some(image));
    drop(context);
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::CFData;
    use objc2_core_graphics::{CGBitmapInfo, CGColorRenderingIntent, CGDataProvider};

    #[test]
    fn converts_srgb_image_to_top_down_bgr() {
        let data = CFData::from_bytes(&[255, 0, 0, 255, 0, 0, 255, 255]);
        let provider = CGDataProvider::with_cf_data(Some(&data)).unwrap();
        // SAFETY: two 32-bit RGBA pixels with no custom decode array.
        let image = unsafe {
            let color_space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).unwrap();
            CGImage::new(
                1,
                2,
                8,
                32,
                4,
                Some(&color_space),
                CGBitmapInfo::from_bits_retain(CGImageAlphaInfo::PremultipliedLast.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
            .unwrap()
        };
        let pixels = image_pixels(&image, 1, 2).unwrap();
        assert_eq!(&pixels[..3], &[0, 0, 255]);
        assert_eq!(&pixels[4..7], &[255, 0, 0]);
        assert_eq!(find_red(&pixels, 1, 2, 50), Some(Vec2::new(0.5, 0.25)));
    }
}
