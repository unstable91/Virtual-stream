//! Procedural 4x4 supersampled SDF renderer for the **UnstableVS** brand logo.
//!
//! Produces a unified, DPI-sharp geometric mark across the Win32 phone window top bar,
//! Windows 11 taskbar/Alt-Tab `HICON`, system tray, and Slint Settings/Panel header:
//! an electric indigo → royal blue → cyan rounded squircle housing a crisp white
//! stylized **V** continuity prism and glowing stream orb.

use std::ptr;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HDC, RGBQUAD, SRCCOPY, StretchDIBits,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

/// Distance from point `(px, py)` to a rounded rectangle centered at `(0, 0)` with half-size `(bx, by)` and radius `r`.
#[inline]
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

/// Distance from point `(px, py)` to line segment `a..b`.
#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

/// Sample the UnstableVS emblem at normalized coordinates `u, v in [-1, 1]`.
/// Returns `(r, g, b, a)` in `0.0..=1.0` (straight alpha).
#[inline]
fn sample_emblem(u: f32, v: f32) -> (f32, f32, f32, f32) {
    // Outer rounded squircle container
    let box_d = sd_rounded_box(u, v, 0.90, 0.90, 0.36);
    if box_d > 0.04 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let aa_edge = (1.0 - (box_d / 0.04).clamp(0.0, 1.0)).clamp(0.0, 1.0);

    // Rich diagonal gradient: indigo (#5B5AF7) -> electric blue (#2563EB) -> vibrant cyan (#06B6D4)
    let t = ((u * 0.55 + v * 0.65) * 0.5 + 0.5).clamp(0.0, 1.0);
    let (bg_r, bg_g, bg_b) = if t < 0.52 {
        let k = t / 0.52;
        (
            0.36 + (0.145 - 0.36) * k,
            0.35 + (0.388 - 0.35) * k,
            0.97 + (0.922 - 0.97) * k,
        )
    } else {
        let k = (t - 0.52) / 0.48;
        (
            0.145 + (0.024 - 0.145) * k,
            0.388 + (0.714 - 0.388) * k,
            0.922 + (0.831 - 0.922) * k,
        )
    };

    // Subtle top-left glass sheen inside the badge
    let sheen = (((-u - v + 0.45) * 0.45).clamp(0.0, 1.0)).powi(2) * 0.18;
    let mut r = (bg_r + sheen).min(1.0);
    let mut g = (bg_g + sheen).min(1.0);
    let mut b = (bg_b + sheen * 0.8).min(1.0);

    // Subtle 1px crisp inner rim highlight
    let rim = (1.0 - ((box_d + 0.055).abs() / 0.045).clamp(0.0, 1.0)) * 0.28;
    r = r + (1.0 - r) * rim;
    g = g + (1.0 - g) * rim;
    b = b + (1.0 - b) * rim;

    // Stylized geometric "V" continuity prism (left arm + right arm meeting cleanly at bottom apex)
    let left_arm = sd_segment(u, v, -0.44, -0.34, 0.0, 0.48) - 0.125;
    let right_arm = sd_segment(u, v, 0.44, -0.34, 0.0, 0.48) - 0.125;
    let v_dist = left_arm.min(right_arm);

    // Subtle dark drop shadow behind the V for depth
    let sh_l = sd_segment(u, v - 0.07, -0.44, -0.34, 0.0, 0.48) - 0.13;
    let sh_r = sd_segment(u, v - 0.07, 0.44, -0.34, 0.0, 0.48) - 0.13;
    let sh_alpha = (1.0 - (sh_l.min(sh_r) / 0.08).clamp(0.0, 1.0)) * 0.25;
    r *= 1.0 - sh_alpha;
    g *= 1.0 - sh_alpha;
    b *= 1.0 - sh_alpha;

    // Bright pure-white V foreground
    let v_alpha = (1.0 - ((v_dist + 0.01) / 0.045).clamp(0.0, 1.0)).clamp(0.0, 1.0);
    if v_alpha > 0.0 {
        r = r * (1.0 - v_alpha) + 1.0 * v_alpha;
        g = g * (1.0 - v_alpha) + 1.0 * v_alpha;
        b = b * (1.0 - v_alpha) + 1.0 * v_alpha;
    }

    // Glowing cyan-white floating stream orb nestled in the crown of the V
    let orb_dist = ((u * u + (v + 0.25).powi(2)).sqrt()) - 0.155;
    let orb_glow = (1.0 - ((orb_dist - 0.02) / 0.22).clamp(0.0, 1.0)).powi(2) * 0.35;
    r = r + (0.65 - r) * orb_glow;
    g = g + (0.96 - g) * orb_glow;
    b = b + (1.0 - b) * orb_glow;

    let orb_alpha = (1.0 - ((orb_dist + 0.01) / 0.045).clamp(0.0, 1.0)).clamp(0.0, 1.0);
    if orb_alpha > 0.0 {
        // Soft ice-cyan core (#CCFBF1 -> #FFFFFF)
        r = r * (1.0 - orb_alpha) + 0.85 * orb_alpha;
        g = g * (1.0 - orb_alpha) + 0.99 * orb_alpha;
        b = b * (1.0 - orb_alpha) + 1.0 * orb_alpha;
    }

    (r, g, b, aa_edge)
}

/// Render the UnstableVS logo as `size x size` straight RGBA8 pixels with 4x4 supersampling.
pub fn render_logo_rgba(size: u32) -> Vec<u8> {
    let s = size.max(1) as usize;
    let mut out = vec![0u8; s * s * 4];
    const SS: usize = 4;
    let inv_n = 1.0 / (SS * SS) as f32;

    for y in 0..s {
        for x in 0..s {
            let mut ar = 0.0f32;
            let mut ag = 0.0f32;
            let mut ab = 0.0f32;
            let mut aa = 0.0f32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let fx = (x as f32 + (sx as f32 + 0.5) / SS as f32) / s as f32;
                    let fy = (y as f32 + (sy as f32 + 0.5) / SS as f32) / s as f32;
                    let u = fx * 2.0 - 1.0;
                    let v = fy * 2.0 - 1.0;
                    let (r, g, b, a) = sample_emblem(u, v);
                    ar += r * a;
                    ag += g * a;
                    ab += b * a;
                    aa += a;
                }
            }
            let a = (aa * inv_n).clamp(0.0, 1.0);
            let idx = (y * s + x) * 4;
            if a > 1e-4 {
                out[idx] = ((ar / aa).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 1] = ((ag / aa).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 2] = ((ab / aa).clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    out
}

/// Render the UnstableVS logo pre-composited onto `(bg_r, bg_g, bg_b)` in top-down BGRA32
/// format for crisp zero-artifact Win32 GDI blitting (`StretchDIBits`).
pub fn render_logo_bgra_on(size: u32, bg_r: u8, bg_g: u8, bg_b: u8) -> Vec<u8> {
    let rgba = render_logo_rgba(size);
    let mut bgra = vec![0u8; rgba.len()];
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(bgra.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = src[3] as f32 / 255.0;
        let inv = 1.0 - a;
        let r = (src[0] as f32 * a + bg_r as f32 * inv).round() as u8;
        let g = (src[1] as f32 * a + bg_g as f32 * inv).round() as u8;
        let b = (src[2] as f32 * a + bg_b as f32 * inv).round() as u8;
        dst[0] = b;
        dst[1] = g;
        dst[2] = r;
        dst[3] = 255;
    }
    bgra
}

/// Blit a pre-rendered top-down BGRA logo buffer into a Win32 `HDC` at `(x, y)`.
///
/// # Safety
/// Caller must pass a valid `HDC` and `bgra.len() == (size * size * 4) as usize`.
pub unsafe fn blit_logo_bgra(hdc: HDC, x: i32, y: i32, size: i32, bgra: &[u8]) {
    if size <= 0 || bgra.len() < (size as usize * size as usize * 4) {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        bmiColors: [RGBQUAD::default()],
    };
    unsafe {
        let _ = StretchDIBits(
            hdc,
            x,
            y,
            size,
            size,
            0,
            0,
            size,
            size,
            Some(bgra.as_ptr().cast()),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

/// Create a native 32-bit alpha-blended Win32 `HICON` for the taskbar & Alt-Tab switcher.
///
/// # Safety
/// Caller owns the returned `HICON` (destroy with `DestroyIcon` on cleanup, or keep for window life).
pub unsafe fn create_brand_hicon(size: u32) -> Option<HICON> {
    let s = size.max(16) as i32;
    let rgba = render_logo_rgba(s as u32);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: s,
            biHeight: -s,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        bmiColors: [RGBQUAD::default()],
    };

    let mut bits_ptr: *mut std::ffi::c_void = ptr::null_mut();
    let color_bmp =
        unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }.ok()?;
    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(color_bmp.into());
        }
        return None;
    }

    // Write BGRA pixels into the DIB section.
    let pixel_count = (s as usize) * (s as usize);
    let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u8, pixel_count * 4) };
    for (src_px, dst_px) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        dst_px[0] = src_px[2]; // B
        dst_px[1] = src_px[1]; // G
        dst_px[2] = src_px[0]; // R
        dst_px[3] = src_px[3]; // A
    }

    // Monochrome mask (all zeros since alpha channel carries transparency).
    let mask_bmp = unsafe { CreateBitmap(s, s, 1, 1, None) };
    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let hicon = unsafe { CreateIconIndirect(&info) }.ok();

    unsafe {
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
    }
    hicon
}
