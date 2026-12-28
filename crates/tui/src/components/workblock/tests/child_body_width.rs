use super::*;

/// Renders one column per cell so any overflow past the body is measurable.
#[derive(Default)]
struct WidthProbe {
    width: usize,
    views: usize,
}

impl Sizeable for WidthProbe {
    fn set_size(&mut self, width: usize, _height: usize) -> Cmd {
        self.width = width;
        Cmd::none()
    }
}

impl LayoutModel for WidthProbe {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, _msg: Msg) -> Cmd {
        Cmd::none()
    }

    fn view(&mut self) -> String {
        self.views += 1;
        "#".repeat(self.width)
    }
}

#[test]
fn test_work_child_re_render_keeps_body_inset_after_external_full_width_reset() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let child = ChildHandle::new(WidthProbe::default());
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(40, 20);
    let items = vec![child.item(1)];
    model.set_items(items);
    model.set_expanded_immediately(true);
    assert_eq!(source_content_width(40), child.lock().width);

    // A transcript-wide resize pass sizes every view, this child included, to full width.
    child.lock().set_size(40, 0);
    model.invalidate_source(1);

    let mut rows = 0;
    let view = ansi::strip(&model.view());
    for line in view.split('\n') {
        if !line.contains('#') {
            continue;
        }
        rows += 1;
        let leading = line.chars().take_while(|&c| c == ' ').count();
        assert_eq!(2, leading, "child keeps the Work inset: {line:?}");
        assert!(
            ansi::string_width(line.trim_end_matches(' ')) <= 38,
            "child stays inside the Work body: {line:?}"
        );
    }
    assert!(
        rows > 0,
        "the probe child is visible inside the expanded Work body"
    );
    model.stop_animation();
    ar.stop();
}

#[test]
fn test_work_child_same_width_rebuild_does_not_rerender_child() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let child = ChildHandle::new(WidthProbe::default());
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(40, 20);
    let items = vec![child.item(1)];
    model.set_items(items.clone());
    model.set_expanded_immediately(true);
    let _ = model.view();
    let rendered = child.lock().views;

    model.set_size(40, 20);
    model.set_items(items);
    let _ = model.view();
    assert_eq!(
        rendered,
        child.lock().views,
        "same-width body rebuild reuses the child render"
    );
    assert_eq!(source_content_width(40), child.lock().width);
    model.stop_animation();
    ar.stop();
}
