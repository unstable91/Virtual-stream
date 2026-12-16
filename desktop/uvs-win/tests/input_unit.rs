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
