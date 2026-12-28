use super::*;

#[test]
fn calculate_thumb_position() {
    let mut sb = Model::new();
    sb.set_dimensions(10, 100);

    sb.set_scroll_offset(0);
    let (top, height) = sb.calculate_thumb_position();
    assert_eq!(top, 0);
    assert!(height > 0);

    sb.set_scroll_offset(45);
    let (top, height) = sb.calculate_thumb_position();
    assert!(top > 0);
    assert!(top + height < sb.height);

    sb.set_scroll_offset(90);
    let (top, height) = sb.calculate_thumb_position();
    assert_eq!(sb.height - height, top);
}

#[test]
fn scroll_methods() {
    let mut sb = Model::new();
    sb.set_dimensions(10, 100);

    sb.set_scroll_offset(0);
    sb.scroll_down();
    assert_eq!(sb.scroll_offset, 1);

    sb.set_scroll_offset(10);
    sb.scroll_up();
    assert_eq!(sb.scroll_offset, 9);

    sb.set_scroll_offset(0);
    sb.page_down();
    assert_eq!(sb.scroll_offset, 10);

    sb.set_scroll_offset(20);
    sb.page_up();
    assert_eq!(sb.scroll_offset, 10);
}
