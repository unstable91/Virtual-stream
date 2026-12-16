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
