//! Generates all required Microsoft Store / MSIX visual PNG assets and the multi-size
//! `unstablevs.ico` from the 4x4 supersampled procedural SDF logo in `uvs_win::brand`.
//!
//! Run from repo root:
//!   `cargo run -p uvs-win --example gen_store_assets`

use std::path::PathBuf;

use image::{ImageBuffer, Rgba, RgbaImage};
use uvs_win::brand::render_logo_rgba;

fn render_centered(canvas_w: u32, canvas_h: u32, logo_size: u32) -> RgbaImage {
    let mut canvas: RgbaImage = ImageBuffer::from_pixel(canvas_w, canvas_h, Rgba([0, 0, 0, 0]));
    let logo_rgba = render_logo_rgba(logo_size);
    let logo = RgbaImage::from_raw(logo_size, logo_size, logo_rgba).expect("logo rgba dims");
    let ox = (canvas_w.saturating_sub(logo_size)) / 2;
    let oy = (canvas_h.saturating_sub(logo_size)) / 2;
    for y in 0..logo_size.min(canvas_h) {
        for x in 0..logo_size.min(canvas_w) {
            canvas.put_pixel(ox + x, oy + y, *logo.get_pixel(x, y));
        }
    }
    canvas
}

fn save_png(dir: &std::path::Path, name: &str, img: &RgbaImage) {
    let path = dir.join(name);
    img.save_with_format(&path, image::ImageFormat::Png)
        .unwrap_or_else(|e| panic!("failed saving {}: {e}", path.display()));
    println!(
        "  wrote {} ({}x{})",
        path.display(),
        img.width(),
        img.height()
    );
}

/// Write a multi-resolution Windows `.ico` (16, 32, 48, 256 px PNG-encoded frames).
fn write_multi_ico(path: &std::path::Path) {
    let sizes: [u32; 4] = [16, 32, 48, 256];
    let mut png_frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for s in sizes {
        let rgba = render_logo_rgba(s);
        let img = RgbaImage::from_raw(s, s, rgba).expect("ico rgba dims");
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png)
            .expect("encode png for ico");
        png_frames.push((s, buf.into_inner()));
    }

    let mut ico = Vec::new();
    // ICONDIR header
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
    ico.extend_from_slice(&(png_frames.len() as u16).to_le_bytes());

    let mut offset = (6 + 16 * png_frames.len()) as u32;
    for (s, data) in &png_frames {
        let dim = if *s >= 256 { 0u8 } else { *s as u8 };
        ico.push(dim); // width
        ico.push(dim); // height
        ico.push(0); // color count
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bit count
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in png_frames {
        ico.extend_from_slice(&data);
    }

    std::fs::write(path, ico).unwrap_or_else(|e| panic!("failed saving {}: {e}", path.display()));
    println!("  wrote {} (multi-size 16/32/48/256)", path.display());
}

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root");
    let msix_dir = repo_root.join("packaging").join("msix");
    let assets_dir = msix_dir.join("Assets");
    std::fs::create_dir_all(&assets_dir).expect("create packaging/msix/Assets");

    println!(
        "Generating Microsoft Store / MSIX assets in {}...",
        assets_dir.display()
    );

    // Store Logo (50x50 base + 200% scale)
    save_png(&assets_dir, "StoreLogo.png", &render_centered(50, 50, 44));
    save_png(
        &assets_dir,
        "StoreLogo.scale-200.png",
        &render_centered(100, 100, 88),
    );

    // App List / Taskbar Icon (Square44x44 + unplated target sizes for crisp Windows 11 taskbar)
    save_png(
        &assets_dir,
        "Square44x44Logo.png",
        &render_centered(44, 44, 38),
    );
    save_png(
        &assets_dir,
        "Square44x44Logo.scale-200.png",
        &render_centered(88, 88, 76),
    );
    for sz in [16u32, 24, 32, 48, 256] {
        let img = render_centered(sz, sz, sz);
        save_png(
            &assets_dir,
            &format!("Square44x44Logo.targetsize-{sz}_altform-unplated.png"),
            &img,
        );
    }

    // Medium Tile (Square150x150)
    save_png(
        &assets_dir,
        "Square150x150Logo.png",
        &render_centered(150, 150, 92),
    );
    save_png(
        &assets_dir,
        "Square150x150Logo.scale-200.png",
        &render_centered(300, 300, 184),
    );

    // Wide Tile (Wide310x150)
    save_png(
        &assets_dir,
        "Wide310x150Logo.png",
        &render_centered(310, 150, 96),
    );
    save_png(
        &assets_dir,
        "Wide310x150Logo.scale-200.png",
        &render_centered(620, 300, 192),
    );

    // Large Tile (Square310x310)
    save_png(
        &assets_dir,
        "LargeTile.png",
        &render_centered(310, 310, 168),
    );
    save_png(
        &assets_dir,
        "LargeTile.scale-200.png",
        &render_centered(620, 620, 336),
    );

    // Splash Screen (620x300)
    save_png(
        &assets_dir,
        "SplashScreen.png",
        &render_centered(620, 300, 160),
    );
    save_png(
        &assets_dir,
        "SplashScreen.scale-200.png",
        &render_centered(1240, 600, 320),
    );

    // Store Listing Box Art / 300x300 Logo for Partner Center upload
    save_png(
        &assets_dir,
        "StoreListing_300x300.png",
        &render_centered(300, 300, 260),
    );

    // Multi-size Windows ICO for unstablevs.exe PE resource
    write_multi_ico(&msix_dir.join("unstablevs.ico"));

    println!("Done.");
}
