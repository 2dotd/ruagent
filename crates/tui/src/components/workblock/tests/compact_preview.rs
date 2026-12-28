use super::*;

#[test]
fn test_collapsed_work_shows_three_most_recent_reasoning_lines() {
    let _guard = styles::test_lock();
    let mut f = compact_preview_fixture();
    assert!(!f.model.expanded());
    assert!(
        !f.first.lock().is_expanded(),
        "nested reasoning keeps its own state while Work is collapsed"
    );
    assert!(!f.second.lock().is_expanded());

    let view = ansi::strip(&f.model.view());
    assert!(view.contains("Work"));
    assert!(
        !view.contains("Thinking"),
        "collapsed Work shows lines, not nested thinking headers"
    );
    assert!(!view.contains("alpha"));
    assert!(view.contains("gamma"));
    assert!(view.contains("delta"));
    assert!(view.contains("epsilon"));
    assert_eq!(
        3,
        count_lines_with(&view, &["gamma", "delta", "epsilon"]),
        "exactly the three most recent lines are previewed"
    );

    // Preview lines are inert: only the header row toggles the block.
    assert!(f.model.is_toggle_at(0, 5));
    assert!(
        f.model.rows().is_empty(),
        "collapsed preview lines add no source rows"
    );
    f.model.stop_animation();
}

#[test]
fn test_expanded_work_shows_nested_reasoning_without_disclosure() {
    let _guard = styles::test_lock();
    let mut f = compact_preview_fixture();
    f.model.set_expanded_immediately(true);

    let view = ansi::strip(&f.model.view());
    for word in ["alpha", "beta", "gamma", "delta", "epsilon"] {
        assert!(
            view.contains(word),
            "expanded Work shows all reasoning content"
        );
    }
    assert!(
        !view.contains("Thinking"),
        "hosted reasoning has no nested header"
    );
    assert_eq!(
        1,
        view.matches('[').count(),
        "only the Work header carries a disclosure marker"
    );
    require_no_nested_toggle(&mut f.model);

    f.model.set_expanded_immediately(false);
    let view = ansi::strip(&f.model.view());
    assert!(!view.contains("alpha"));
    assert!(view.contains("gamma"));
    f.model.stop_animation();
}

#[test]
fn test_expanded_work_never_hides_nested_reasoning() {
    let _guard = styles::test_lock();
    let mut f = compact_preview_fixture();
    f.first.lock().set_expanded_immediately(false);
    f.model.set_expanded_immediately(true);
    assert!(
        ansi::strip(&f.model.view()).contains("alpha"),
        "a child collapsed before expansion still renders in full"
    );

    let second = compact_preview_child("second", "delta\n\nepsilon");
    let items = vec![f.first.item(1), second.item(2)];
    f.model.set_items(items);
    assert!(
        ansi::strip(&f.model.view()).contains("alpha"),
        "a projection rebuild keeps nested reasoning fully visible"
    );

    let joined = compact_preview_child("joined", "zeta\n\neta");
    let items = vec![f.first.item(1), joined.item(3)];
    f.model.set_items(items);
    assert!(
        ansi::strip(&f.model.view()).contains("eta"),
        "reasoning joining an expanded Work block renders in full"
    );

    joined.lock().append_reasoning("\n\ntheta");
    f.model.invalidate_source(3);
    assert!(
        ansi::strip(&f.model.view()).contains("theta"),
        "streamed reasoning appears in full inside expanded Work"
    );

    require_no_nested_toggle(&mut f.model);
    assert!(
        ansi::strip(&f.model.view()).contains("alpha"),
        "clicks on hosted reasoning never collapse it"
    );
    f.model.stop_animation();
}

#[test]
fn test_released_reasoning_renders_standalone_with_header() {
    let _guard = styles::test_lock();
    let mut f = compact_preview_fixture();
    f.model.set_expanded_immediately(true);
    {
        let mut first = f.first.lock();
        assert!(
            !ansi::strip(&first.view()).contains("Thinking"),
            "hosted reasoning has no header"
        );
    }

    let items = vec![f.first.item(1)];
    f.model.set_items(items);
    {
        let mut second = f.second.lock();
        assert!(
            ansi::strip(&second.view()).contains("Thinking"),
            "a child that left the block renders standalone"
        );
    }
    {
        let mut first = f.first.lock();
        assert!(
            !ansi::strip(&first.view()).contains("Thinking"),
            "a child still in the block stays hosted"
        );
    }

    f.model.release();
    {
        let mut first = f.first.lock();
        assert!(
            ansi::strip(&first.view()).contains("Thinking"),
            "releasing the block restores standalone rendering"
        );
    }
    f.model.stop_animation();
}
