use std::mem::{size_of, zeroed};
use std::sync::Arc;

use glam::Vec2;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC,
    SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HALFTONE, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use winit::window::Window;

use super::{find_red, reduced_size, Request};

pub(super) fn request(window: &Window, request: Arc<Request>) {
    let (x, y, width, height) = super::super::windows::virtual_screen();
    let Ok(origin) = window.inner_position() else {
        return;
    };
    let scale = window.scale_factor() as f32;
    let size = Vec2::new(width as f32, height as f32);
    let offset = Vec2::new((x - origin.x) as f32, (y - origin.y) as f32);

    let _ = std::thread::Builder::new()
        .name("red-screen-capture".into())
        .spawn(move || {
            if request.is_current() {
                if let Some(point) = screen_red(x, y, width, height, request.percent) {
                    request.finish((point * size + offset) / scale);
                }
            }
        });
}

struct CaptureBitmap {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}

impl Drop for CaptureBitmap {
    fn drop(&mut self) {
        // SAFETY: all handles are owned here and released on the capturing thread.
        unsafe {
            if self.previous != 0 && self.previous != -1 {
                SelectObject(self.memory, self.previous);
            }
            if self.memory != 0 {
                DeleteDC(self.memory);
            }
            if self.bitmap != 0 {
                DeleteObject(self.bitmap);
            }
            if self.screen != 0 {
                ReleaseDC(0, self.screen);
            }
        }
    }
}

fn screen_red(x: i32, y: i32, width: i32, height: i32, percent: u32) -> Option<Vec2> {
    let (small_width, small_height) = reduced_size(Vec2::new(width as f32, height as f32));
    let bytes = small_width * small_height * 4;

    // SAFETY: capture uses a top-down, 32-bit DIB of exactly `bytes` length. GDI owns the
    // pixel allocation and we only read it while the DIB is alive and after GdiFlush.
    unsafe {
        let mut capture = CaptureBitmap {
            screen: GetDC(0),
            memory: 0,
            bitmap: 0,
            previous: 0,
        };
        if capture.screen == 0 {
            return None;
        }
        capture.memory = CreateCompatibleDC(capture.screen);
        if capture.memory == 0 {
            return None;
        }

        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: small_width as i32,
            biHeight: -(small_height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        };
        let mut data = std::ptr::null_mut();
        capture.bitmap = CreateDIBSection(capture.screen, &info, DIB_RGB_COLORS, &mut data, 0, 0);
        if capture.bitmap == 0 || data.is_null() {
            return None;
        }
        data.cast::<u8>().write_bytes(0, bytes);
        capture.previous = SelectObject(capture.memory, capture.bitmap);
        if capture.previous == 0 || capture.previous == -1 {
            return None;
        }

        if SetStretchBltMode(capture.memory, HALFTONE as i32) == 0
            || SetBrushOrgEx(capture.memory, 0, 0, std::ptr::null_mut()) == 0
        {
            return None;
        }

        // Copy the desktop DC without CAPTUREBLT, which would include our layered HWND.
        // This leaves its DComp visual, visibility and screenshot policy untouched.
        if StretchBlt(
            capture.memory,
            0,
            0,
            small_width as i32,
            small_height as i32,
            capture.screen,
            x,
            y,
            width,
            height,
            SRCCOPY,
        ) == 0
            || GdiFlush() == 0
        {
            return None;
        }
        find_red(
            std::slice::from_raw_parts(data.cast::<u8>(), bytes),
            small_width,
            small_height,
            percent,
        )
    }
}
