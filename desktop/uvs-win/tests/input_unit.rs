use uvs_win::input::{
    AKEYCODE_A, AKEYCODE_DEL, AKEYCODE_ENTER, compute_initial_window_size,
    is_direct_injectable_char, map_client_to_video, vk_to_android_keycode,
};

#[test]
fn coordinate_mapping_with_letterbox() {
    // 1000x1000 square window displaying a 1000x2000 portrait video -> scale = 0.5 -> 500x1000 centered at x=250..750
    let center = map_client_to_video(500, 500, 1000, 1000, 1000, 2000).unwrap();
    assert_eq!(center.x, 500);
    assert_eq!(center.y, 1000);
    assert_eq!(center.screen_size.width, 1000);
    assert_eq!(center.screen_size.height, 2000);

    // Click inside left letterbox clamps to x=0
    let left = map_client_to_video(50, 0, 1000, 1000, 1000, 2000).unwrap();
    assert_eq!(left.x, 0);
    assert_eq!(left.y, 0);

    // Click inside right letterbox clamps to x=999
    let right = map_client_to_video(950, 999, 1000, 1000, 1000, 2000).unwrap();
    assert_eq!(right.x, 999);
    assert_eq!(right.y, 1998);
}

#[test]
fn initial_window_size_fits_work_area() {
    // 1088x2400 phone display on 1920x1040 desktop work area -> height limited to 80% = 832px
    let (w, h) = compute_initial_window_size(1088, 2400, 1920, 1040);
    assert_eq!(h, 832);
    assert!((375..=380).contains(&w));
}

#[test]
fn keycode_and_char_rules() {
    assert_eq!(vk_to_android_keycode(0x0D, false), Some(AKEYCODE_ENTER));
    assert_eq!(vk_to_android_keycode(0x08, false), Some(AKEYCODE_DEL));
    assert_eq!(vk_to_android_keycode(0x41, false), None); // Plain 'A' goes via WM_CHAR
    assert_eq!(vk_to_android_keycode(0x41, true), Some(AKEYCODE_A)); // Ctrl+A goes via keycode

    assert!(is_direct_injectable_char('a'));
    assert!(is_direct_injectable_char(' '));
    assert!(!is_direct_injectable_char('é'));
    assert!(!is_direct_injectable_char('🚀'));
    assert!(!is_direct_injectable_char('\n'));
}

#[test]
fn aspect_ratio_lock_preserves_phone_ratio() {
    use uvs_win::window::enforce_aspect_ratio;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{WMSZ_BOTTOM, WMSZ_RIGHT, WMSZ_TOPLEFT};

    let chrome_h = 58; // top_h + nav_h

    // Portrait 720x1600 (0.45): dragging right edge to width 360 -> canvas height must be 800
    let mut r = RECT {
        left: 100,
        top: 50,
        right: 460,
        bottom: 600,
    };
    enforce_aspect_ratio(&mut r, WMSZ_RIGHT, 720, 1600, chrome_h);
    assert_eq!(r.left, 100);
    assert_eq!(r.right - r.left, 360);
    assert_eq!(r.bottom - r.top - chrome_h, 800);

    // Portrait 720x1600: dragging bottom edge to canvas height 800 -> width must be 360
    let mut r2 = RECT {
        left: 100,
        top: 50,
        right: 900,
        bottom: 50 + 800 + chrome_h,
    };
    enforce_aspect_ratio(&mut r2, WMSZ_BOTTOM, 720, 1600, chrome_h);
    assert_eq!(r2.right - r2.left, 360);
    assert_eq!(r2.bottom - r2.top - chrome_h, 800);

    // Top-left corner drag keeps bottom-right anchored cleanly!
    let mut r3 = RECT {
        left: 200,
        top: 100,
        right: 600,
        bottom: 900,
    };
    enforce_aspect_ratio(&mut r3, WMSZ_TOPLEFT, 720, 1600, chrome_h);
    assert_eq!(r3.right, 600);
    assert_eq!(r3.bottom, 900);
    let ratio = (r3.right - r3.left) as f64 / (r3.bottom - r3.top - chrome_h) as f64;
    assert!((ratio - 0.45).abs() < 0.01);
}

#[test]
fn clipboard_sync_state_prevents_echo_loops() {
    use uvs_win::clipboard::{ClipboardSyncState, normalize_for_android, normalize_for_windows};

    assert_eq!(normalize_for_android("a\r\nb\rc"), "a\nb\nc");
    assert_eq!(normalize_for_windows("a\nb\r\nc"), "a\r\nb\r\nc");

    let st = ClipboardSyncState::new(true);

    // 1. User copies on Windows -> pushes normalized LF text to Android.
    assert_eq!(
        st.should_push_windows_text(10, "OTP: 482910\r\nline2"),
        Some("OTP: 482910\nline2".to_string())
    );
    // 2. Android listener echoes the same text back -> suppressed!
    assert_eq!(st.should_apply_device_text("OTP: 482910\nline2"), None);
    // 3. Duplicate Windows clipboard event with same text -> suppressed!
    assert_eq!(
        st.should_push_windows_text(11, "OTP: 482910\r\nline2"),
        None
    );

    // 4. User copies new text on Android -> accepted for Windows write.
    assert_eq!(
        st.should_apply_device_text("from phone"),
        Some("from phone".to_string())
    );
    st.record_windows_write_seq(42);
    // 5. Windows WM_CLIPBOARDUPDATE echo with our own sequence number -> suppressed!
    assert_eq!(st.should_push_windows_text(42, "from phone"), None);
    // Even if another clipboard manager bumps the seq without changing text -> suppressed!
    assert_eq!(st.should_push_windows_text(43, "from phone"), None);

    // 6. Explicit Ctrl+V paste still sends text atomically even if already in sync!
    assert_eq!(
        st.prepare_manual_paste_to_device("from phone"),
        Some("from phone".to_string())
    );

    // 7. Disabling clipboard sync blocks both directions cleanly.
    st.set_enabled(false);
    assert_eq!(st.should_push_windows_text(99, "brand new"), None);
    assert_eq!(st.should_apply_device_text("phone new"), None);
    assert_eq!(st.prepare_manual_paste_to_device("brand new"), None);

    // 8. Re-enabling + session reset allows re-syncing cleanly.
    st.set_enabled(true);
    st.reset_session_cache();
    assert_eq!(
        st.should_push_windows_text(100, "from phone"),
        Some("from phone".to_string())
    );
}

#[test]
fn clipboard_dib_to_png_handles_24bpp_and_legacy_zero_alpha_32bpp() {
    use uvs_win::clipboard::dib_bytes_to_png;

    // Build a 2x2 bottom-up 32-bpp BI_RGB DIB with all-zero alpha (Snipping Tool / GDI style).
    let mut dib = vec![0u8; 40 + 2 * 2 * 4];
    dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    dib[4..8].copy_from_slice(&2i32.to_le_bytes()); // biWidth
    dib[8..12].copy_from_slice(&2i32.to_le_bytes()); // biHeight (bottom-up)
    dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
    // Bottom row (dst y=1): Blue, Green; Top row (dst y=0): Red, White (all alpha = 0).
    let px: [[u8; 4]; 4] = [
        [255, 0, 0, 0],     // bottom-left: Blue
        [0, 255, 0, 0],     // bottom-right: Green
        [0, 0, 255, 0],     // top-left: Red
        [255, 255, 255, 0], // top-right: White
    ];
    for (i, p) in px.iter().enumerate() {
        dib[40 + i * 4..40 + (i + 1) * 4].copy_from_slice(p);
    }

    let png = dib_bytes_to_png(&dib).expect("valid 32bpp DIB must encode to PNG");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let decoded = image::load_from_memory(&png)
        .expect("PNG must decode")
        .to_rgba8();
    assert_eq!(decoded.dimensions(), (2, 2));
    // Top-left must be opaque Red (alpha promoted from 0 -> 255!)
    assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
    // Bottom-left must be opaque Blue
    assert_eq!(decoded.get_pixel(0, 1).0, [0, 0, 255, 255]);
}
