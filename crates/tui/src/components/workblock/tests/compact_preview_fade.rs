use super::*;

fn faint(text: &str) -> String {
    styles::current()
        .muted_style
        .clone()
        .italic(true)
        .faint(true)
        .render(text)
}

#[test]
fn test_collapsed_work_preview_dims_first_line_iff_truncated() {
    let _guard = styles::test_lock();

    {
        // truncated preview dims only its first row
        let mut f = compact_preview_fixture();
        let view = f.model.view();
        assert!(
            row_containing(&view, "gamma").contains(&faint("gamma")),
            "earlier reasoning precedes the preview"
        );
        assert!(
            row_containing(&view, "gamma").contains("\x1b[3;2;"),
            "the faint attribute (SGR 2) is what dims the row"
        );
        assert!(
            !row_containing(&view, "delta").contains("\x1b[3;2;"),
            "later rows carry no faint attribute"
        );
        assert!(
            !row_containing(&view, "delta").contains(&faint("delta")),
            "later rows keep the plain style"
        );
        assert!(
            !row_containing(&view, "epsilon").contains(&faint("epsilon")),
            "later rows keep the plain style"
        );
        f.model.stop_animation();
    }

    {
        // untruncated preview dims nothing
        let ar = Runtime::new();
        let child = reasoning_child(&ar, "short", "one\n\ntwo\n\nthree");
        let mut model = WorkBlock::new(Arc::clone(&ar));
        model.set_size(60, 20);
        let items = vec![child.item(1)];
        model.set_items(items);
        let view = model.view();
        for text in ["one", "two", "three"] {
            assert!(
                !row_containing(&view, text).contains(&faint(text)),
                "nothing precedes the preview"
            );
        }
        model.stop_animation();
        ar.stop();
    }

    {
        // several short children that together exceed three rows dim the first row
        let ar = Runtime::new();
        let first = reasoning_child(&ar, "first", "a1\n\na2");
        let second = reasoning_child(&ar, "second", "b1\n\nb2");
        let mut model = WorkBlock::new(Arc::clone(&ar));
        model.set_size(60, 20);
        let items = vec![first.item(1), second.item(2)];
        model.set_items(items);
        let view = model.view();
        assert!(
            row_containing(&view, "a2").contains(&faint("a2")),
            "reasoning precedes the preview row a2 in the first child"
        );
        assert!(!row_containing(&view, "b1").contains(&faint("b1")));
        assert!(!row_containing(&view, "b2").contains(&faint("b2")));
        model.stop_animation();
        ar.stop();
    }

    {
        // exactly three rows from one child dim nothing
        let ar = Runtime::new();
        let child = reasoning_child(&ar, "exact", "x1\n\nx2\n\nx3");
        let mut model = WorkBlock::new(Arc::clone(&ar));
        model.set_size(60, 20);
        let items = vec![child.item(1)];
        model.set_items(items);
        let view = model.view();
        for text in ["x1", "x2", "x3"] {
            assert!(!row_containing(&view, text).contains(&faint(text)));
        }
        model.stop_animation();
        ar.stop();
    }
}
