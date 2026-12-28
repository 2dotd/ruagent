use std::sync::Arc;

use crate::ansi::strip as strip_ansi;
use crate::core::layout::Model;
use crate::styles;
use crate::tea::{
    msg, Cmd, KeyMod, KeyPressMsg, SequenceMsg, KEY_DOWN, KEY_ENTER, KEY_ESC, KEY_TAB, KEY_UP,
};

use super::*;

fn run_cmd(cmd: Cmd) -> Option<Msg> {
    tokio::runtime::Runtime::new().unwrap().block_on(cmd.run())
}

fn extract_sequence_cmds(cmd: Cmd) -> Vec<Cmd> {
    let Some(m) = run_cmd(cmd) else {
        return Vec::new();
    };
    match m.downcast::<SequenceMsg>() {
        Ok(seq) => seq.0,
        Err(_) => Vec::new(),
    }
}

fn item(label: &str, value: &str) -> Item {
    Item {
        label: label.to_string(),
        value: value.to_string(),
        ..Default::default()
    }
}

fn completion_line(view: &str, label: &str) -> String {
    let stripped = strip_ansi(view);
    for line in stripped.split('\n') {
        if line.contains(label) {
            return line.to_string();
        }
    }
    panic!("completion line not found for {label:?} in:\n{stripped}");
}

#[test]
fn completion_label_column_width_is_stable_while_filtering() {
    let _g = styles::test_lock();
    let mut m = new();
    m.width = 80;
    m.update(msg(OpenMsg {
        items: vec![
            Item {
                label: "Short".into(),
                description: "Short description".into(),
                ..Default::default()
            },
            Item {
                label: "Much Longer Command".into(),
                description: "Long description".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    }));

    let full_line = completion_line(&m.view(), "Short");
    let full_desc_col = full_line
        .find("Short description")
        .expect("description present");
    assert!(full_desc_col > 0);

    m.update(msg(QueryMsg {
        query: "short".into(),
        ..Default::default()
    }));
    let filtered_line = completion_line(&m.view(), "Short");
    assert_eq!(Some(full_desc_col), filtered_line.find("Short description"));
}

#[test]
fn filter_items_preserves_pinned_items() {
    let items = vec![
        Item {
            label: "Browse files".into(),
            pinned: true,
            ..Default::default()
        },
        Item {
            label: "main.go".into(),
            ..Default::default()
        },
        Item {
            label: "README.md".into(),
            ..Default::default()
        },
    ];

    let filtered = filter_items(&items, "mg", MatchMode::Fuzzy);
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].label, "Browse files");
    assert_eq!(filtered[1].label, "main.go");
}

#[test]
fn completion_manager_stays_open_with_no_results() {
    let _g = styles::test_lock();
    // query with no matches keeps popup visible
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("new", "/new"), item("exit", "/exit")],
            ..Default::default()
        }));
        assert!(m.visible);
        assert_eq!(m.filtered_items.len(), 2);

        m.update(msg(QueryMsg {
            query: "xyz".into(),
            ..Default::default()
        }));
        assert!(m.visible);
        assert!(m.filtered_items.is_empty());
    }

    // backspace from no-match restores items
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("new", "/new"), item("exit", "/exit")],
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "xyz".into(),
            ..Default::default()
        }));
        assert!(m.visible);
        assert!(m.filtered_items.is_empty());

        m.update(msg(QueryMsg {
            query: "xy".into(),
            ..Default::default()
        }));
        assert!(m.visible);
        assert!(m.filtered_items.is_empty());

        m.update(msg(QueryMsg {
            query: "ex".into(),
            ..Default::default()
        }));
        assert!(m.visible);
        assert_eq!(m.filtered_items.len(), 1);
        assert_eq!(m.filtered_items[0].label, "exit");

        m.update(msg(QueryMsg {
            query: String::new(),
            ..Default::default()
        }));
        assert!(m.visible);
        assert_eq!(m.filtered_items.len(), 2);
    }

    // view shows no results message when empty
    {
        let mut m = new();
        m.width = 80;
        m.height = 24;
        m.update(msg(OpenMsg {
            items: vec![item("new", "/new")],
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "xyz".into(),
            ..Default::default()
        }));
        assert!(m.view().contains("No results"));
    }
}

#[test]
fn completion_manager_match_prefix_matches_value() {
    let toolset_item = item("Restart Toolset", "/toolset-restart");
    let exit_item = item("exit", "/exit");

    // query matching the slash command surfaces a mismatched label
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![toolset_item.clone(), exit_item.clone()],
            match_mode: MatchMode::MatchPrefix,
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "toolset-restart".into(),
            ..Default::default()
        }));
        assert_eq!(m.filtered_items.len(), 1);
        assert_eq!(m.filtered_items[0].label, "Restart Toolset");
    }

    // a prefix of the slash command still matches
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![toolset_item.clone(), exit_item.clone()],
            match_mode: MatchMode::MatchPrefix,
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "tool".into(),
            ..Default::default()
        }));
        assert_eq!(m.filtered_items.len(), 1);
        assert_eq!(m.filtered_items[0].label, "Restart Toolset");
    }

    // label prefix matching still works
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![toolset_item.clone(), exit_item.clone()],
            match_mode: MatchMode::MatchPrefix,
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "exi".into(),
            ..Default::default()
        }));
        assert_eq!(m.filtered_items.len(), 1);
        assert_eq!(m.filtered_items[0].label, "exit");
    }

    // query matching neither label nor value is filtered out
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![toolset_item, exit_item],
            match_mode: MatchMode::MatchPrefix,
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "zzz".into(),
            ..Default::default()
        }));
        assert!(m.filtered_items.is_empty());
    }
}

#[test]
fn completion_manager_append_items() {
    // AppendItemsMsg adds items to existing list
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("initial", "/initial")],
            ..Default::default()
        }));
        assert_eq!(m.items.len(), 1);
        assert_eq!(m.filtered_items.len(), 1);

        m.update(msg(AppendItemsMsg {
            items: vec![
                item("appended1", "/appended1"),
                item("appended2", "/appended2"),
            ],
        }));
        assert_eq!(m.items.len(), 3);
        assert_eq!(m.filtered_items.len(), 3);
    }

    // AppendItemsMsg respects current query filter
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("foo", "/foo")],
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "bar".into(),
            ..Default::default()
        }));
        assert!(m.filtered_items.is_empty());

        m.update(msg(AppendItemsMsg {
            items: vec![
                item("bar", "/bar"),
                item("barbaz", "/barbaz"),
                item("nomatch", "/nomatch"),
            ],
        }));
        assert_eq!(m.items.len(), 4);
        assert_eq!(m.filtered_items.len(), 2);
    }

    // AppendItemsMsg makes popup visible if items match
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: Vec::new(),
            ..Default::default()
        }));
        assert!(!m.visible);

        m.update(msg(AppendItemsMsg {
            items: vec![item("new", "/new")],
        }));
        assert!(m.visible);
    }
}

#[test]
fn completion_manager_replace_items() {
    // ReplaceItemsMsg replaces non-pinned items
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                Item {
                    label: "Browse files…".into(),
                    pinned: true,
                    ..Default::default()
                },
                item("old1.txt", "@old1.txt"),
                item("old2.txt", "@old2.txt"),
            ],
            ..Default::default()
        }));
        assert_eq!(m.items.len(), 3);

        m.update(msg(ReplaceItemsMsg {
            items: vec![
                item("new1.txt", "@new1.txt"),
                item("new2.txt", "@new2.txt"),
                item("new3.txt", "@new3.txt"),
            ],
        }));
        assert_eq!(m.items.len(), 4);
        assert_eq!(m.items[0].label, "Browse files…");
        assert!(m.items[0].pinned);
        assert_eq!(m.items[1].label, "new1.txt");
        assert_eq!(m.items[2].label, "new2.txt");
        assert_eq!(m.items[3].label, "new3.txt");
    }

    // ReplaceItemsMsg preserves multiple pinned items
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                Item {
                    label: "paste-1".into(),
                    value: "@paste-1".into(),
                    pinned: true,
                    ..Default::default()
                },
                Item {
                    label: "paste-2".into(),
                    value: "@paste-2".into(),
                    pinned: true,
                    ..Default::default()
                },
                Item {
                    label: "Browse files…".into(),
                    pinned: true,
                    ..Default::default()
                },
                item("old.txt", "@old.txt"),
            ],
            ..Default::default()
        }));
        m.update(msg(ReplaceItemsMsg {
            items: vec![item("new.txt", "@new.txt")],
        }));
        assert_eq!(m.items.len(), 4);
        let pinned_count = m.items.iter().filter(|i| i.pinned).count();
        assert_eq!(pinned_count, 3);
    }
}

#[test]
fn completion_manager_loading() {
    let _g = styles::test_lock();
    // SetLoadingMsg updates loading state
    {
        let mut m = new();
        assert!(!m.loading);
        m.update(msg(SetLoadingMsg { loading: true }));
        assert!(m.loading);
        m.update(msg(SetLoadingMsg { loading: false }));
        assert!(!m.loading);
    }

    // CloseMsg resets loading state
    {
        let mut m = new();
        m.update(msg(SetLoadingMsg { loading: true }));
        assert!(m.loading);
        m.update(msg(CloseMsg::default()));
        assert!(!m.loading);
    }

    // view shows Loading message when loading with no items
    {
        let mut m = new();
        m.width = 80;
        m.height = 24;
        m.update(msg(OpenMsg {
            items: Vec::new(),
            ..Default::default()
        }));
        m.visible = true;
        m.update(msg(SetLoadingMsg { loading: true }));
        assert!(m.view().contains("Loading"));
    }
}

#[test]
fn completion_manager_pinned_items() {
    // pinned items always appear regardless of query
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                Item {
                    label: "Browse files…".into(),
                    pinned: true,
                    ..Default::default()
                },
                item("main.go", "@main.go"),
                item("utils.go", "@utils.go"),
            ],
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "xyz".into(),
            ..Default::default()
        }));
        assert_eq!(m.filtered_items.len(), 1);
        assert_eq!(m.filtered_items[0].label, "Browse files…");
        assert!(m.filtered_items[0].pinned);
    }

    // pinned items appear at top of results
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                item("main.go", "@main.go"),
                item("utils.go", "@utils.go"),
                Item {
                    label: "Browse files…".into(),
                    pinned: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "main".into(),
            ..Default::default()
        }));
        assert_eq!(m.filtered_items.len(), 2);
        assert_eq!(m.filtered_items[0].label, "Browse files…");
        assert_eq!(m.filtered_items[1].label, "main.go");
    }
}

#[test]
fn completion_manager_auto_submit() {
    // enter triggers auto submit
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("option", "/option")],
            ..Default::default()
        }));
        let c = m.update(msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
        let cmds = extract_sequence_cmds(c);
        assert!(!m.visible);
        assert_eq!(cmds.len(), 2);
        let msg0 = run_cmd(cmds.into_iter().next().unwrap()).unwrap();
        let selected = msg0.downcast_ref::<SelectedMsg>().unwrap();
        assert!(selected.auto_submit);
    }

    // tab disables auto submit
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("option", "/option")],
            ..Default::default()
        }));
        let c = m.update(msg(KeyPressMsg::new(KEY_TAB, KeyMod::NONE)));
        let cmds = extract_sequence_cmds(c);
        assert!(!m.visible);
        assert_eq!(cmds.len(), 2);
        let msg0 = run_cmd(cmds.into_iter().next().unwrap()).unwrap();
        let selected = msg0.downcast_ref::<SelectedMsg>().unwrap();
        assert!(!selected.auto_submit);
    }
}

#[test]
fn loader_dismissal() {
    type MsgFn = fn() -> Msg;
    let cases: [(&str, MsgFn); 4] = [
        ("escape", || msg(KeyPressMsg::new(KEY_ESC, KeyMod::NONE))),
        ("enter", || msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE))),
        ("tab", || msg(KeyPressMsg::new(KEY_TAB, KeyMod::NONE))),
        ("close", || msg(CloseMsg::default())),
    ];

    for (name, make_key) in cases {
        let mut c = new();
        let session = Session::new(Some(Arc::new(|_, _| {
            Some(vec![Item {
                label: "late".into(),
                ..Default::default()
            }])
        })));
        c.update(msg(OpenMsg {
            session: Some(session.clone()),
            items: vec![Item {
                label: "browse".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        assert!(c.loading, "{name}");
        let result = LoadedMsg {
            session,
            full: false,
            items: Some(vec![Item {
                label: "late".into(),
                ..Default::default()
            }]),
        };
        c.update(make_key());
        assert!(!c.loading, "{name}");
        c.update(msg(result.clone()));
        assert!(!c.open(), "{name}");
        c.update(msg(OpenMsg {
            items: vec![Item {
                label: "help".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        c.update(msg(result));
        assert_eq!(
            c.items,
            vec![Item {
                label: "help".into(),
                ..Default::default()
            }],
            "{name}"
        );
        assert!(!c.loading, "{name}");
    }
}

#[test]
fn loader_rejects_earlier_scan() {
    let mut c = new();
    let load: LoadFn = Arc::new(|_, _| {
        Some(vec![Item {
            label: "full".into(),
            ..Default::default()
        }])
    });
    let session = Session::new(Some(load.clone()));
    let load_cmd = c.update(msg(OpenMsg {
        session: Some(session.clone()),
        ..Default::default()
    }));
    let shallow = run_cmd(load_cmd).unwrap();
    c.update(msg(QueryMsg {
        query: "f".into(),
        ..Default::default()
    }));
    c.update(shallow);
    assert!(c.items.is_empty());
    assert!(c.loading);
    c.update(msg(LoadedMsg {
        session: session.clone(),
        full: true,
        items: Some(vec![Item {
            label: "full".into(),
            ..Default::default()
        }]),
    }));
    assert!(!c.loading);
    assert_eq!(
        c.items,
        vec![Item {
            label: "full".into(),
            ..Default::default()
        }]
    );

    let other = Session::new(Some(load));
    c.update(msg(OpenMsg {
        session: Some(other.clone()),
        ..Default::default()
    }));
    c.update(msg(LoadedMsg {
        session,
        full: false,
        items: Some(vec![Item {
            label: "late".into(),
            ..Default::default()
        }]),
    }));
    assert!(c.items.is_empty());
    assert!(c.loading);
    other.close();
}

#[test]
fn query_before_open_starts_full_scan() {
    let mut c = new();
    let s = Session::new(Some(Arc::new(|_, full| {
        assert!(full);
        Some(vec![Item {
            label: "deep/file".into(),
            ..Default::default()
        }])
    })));
    let old = s.query("z");
    c.update(msg(s.query("file")));
    let load_cmd = c.update(msg(OpenMsg {
        session: Some(s.clone()),
        ..Default::default()
    }));
    assert!(!load_cmd.is_none());
    c.update(msg(old));
    if let Some(loaded) = run_cmd(load_cmd) {
        c.update(loaded);
    }
    assert_eq!(c.query, "file");
    assert!(c.open());
    assert_eq!(
        c.filtered_items,
        vec![Item {
            label: "deep/file".into(),
            ..Default::default()
        }]
    );
    s.close();
}

#[test]
fn selection_uses_latest_query_before_delivery() {
    for key in [KEY_TAB, KEY_ENTER] {
        let mut c = new();
        let s = Session::default();
        c.update(msg(OpenMsg {
            session: Some(s.clone()),
            items: vec![item("alpha", "@alpha"), item("beta", "@beta")],
            ..Default::default()
        }));
        let preview_msg = run_cmd(c.notify_selection_changed()).unwrap();
        let preview = preview_msg.downcast_ref::<SelectionChangedMsg>().unwrap();
        let pending = s.query("beta");
        assert!(!preview.current(Some(&s)));
        let cmd = c.update(msg(KeyPressMsg::new(key, KeyMod::NONE)));
        let seq = extract_sequence_cmds(cmd);
        assert_eq!(seq.len(), 2);
        let first = run_cmd(seq.into_iter().next().unwrap()).unwrap();
        assert_eq!(first.downcast_ref::<SelectedMsg>().unwrap().value, "@beta");
        c.update(msg(pending));
        assert!(!c.open());
    }
}

#[test]
fn closed_session_immediately_stops_handling_input() {
    let mut c = new();
    let s = Session::default();
    c.update(msg(OpenMsg {
        session: Some(s.clone()),
        items: vec![item("alpha", "@alpha")],
        ..Default::default()
    }));
    s.close();
    assert!(!c.open());
    assert!(c.view().is_empty());
    let cmd = c.update(msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
    assert!(cmd.is_none());
}

#[test]
fn circular_navigation() {
    // down arrow wraps from last to first
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                item("first", "/first"),
                item("second", "/second"),
                item("third", "/third"),
            ],
            ..Default::default()
        }));
        m.selected = 2;
        m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
        assert_eq!(m.scroll_offset, 0);
    }

    // up arrow wraps from first to last
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                item("first", "/first"),
                item("second", "/second"),
                item("third", "/third"),
            ],
            ..Default::default()
        }));
        assert_eq!(m.selected, 0);
        m.update(msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        assert_eq!(m.selected, 2);
    }

    // down arrow advances normally when not at end
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                item("first", "/first"),
                item("second", "/second"),
                item("third", "/third"),
            ],
            ..Default::default()
        }));
        m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        assert_eq!(m.selected, 1);
        m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        assert_eq!(m.selected, 2);
    }

    // up arrow goes back normally when not at start
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                item("first", "/first"),
                item("second", "/second"),
                item("third", "/third"),
            ],
            ..Default::default()
        }));
        m.selected = 2;
        m.update(msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        assert_eq!(m.selected, 1);
        m.update(msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
    }

    // circular navigation with scrolling
    {
        let mut m = new();
        let items: Vec<Item> = (0..15)
            .map(|i| {
                let c = (b'a' + i as u8) as char;
                item(&format!("item-{c}"), &format!("/{c}"))
            })
            .collect();
        m.update(msg(OpenMsg {
            items,
            ..Default::default()
        }));
        m.update(msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        assert_eq!(m.selected, 14);
        assert_eq!(m.scroll_offset, 5);

        m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
        assert_eq!(m.scroll_offset, 0);
    }

    // single item wraps to itself
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("only", "/only")],
            ..Default::default()
        }));
        assert_eq!(m.selected, 0);
        m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
        m.update(msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
    }

    // empty filtered list handles navigation safely
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![item("item", "/item")],
            ..Default::default()
        }));
        m.update(msg(QueryMsg {
            query: "nomatch".into(),
            ..Default::default()
        }));
        assert!(m.filtered_items.is_empty());

        m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
        m.update(msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
    }
}

#[test]
fn completion_manager_disabled_items() {
    let _g = styles::test_lock();
    let disabled_item = || Item {
        label: "default (not restartable)".into(),
        description: "not a dynamic toolset".into(),
        value: "/toolset-restart default".into(),
        disabled: true,
        ..Default::default()
    };

    // Enter on disabled item is a no-op
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![disabled_item()],
            ..Default::default()
        }));
        let cmd = m.update(msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
        assert!(cmd.is_none());
        assert!(m.open());
    }

    // Tab on disabled item is a no-op
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![disabled_item()],
            ..Default::default()
        }));
        let cmd = m.update(msg(KeyPressMsg::new(KEY_TAB, KeyMod::NONE)));
        assert!(cmd.is_none());
        assert!(m.open());
    }

    // cursor movement over disabled items works and updates preview
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![
                item("mcp-fs", "/toolset-restart mcp-fs"),
                disabled_item(),
            ],
            ..Default::default()
        }));

        let cmd = m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        assert_eq!(m.selected, 1);
        let msg_val = run_cmd(cmd).unwrap();
        let preview = msg_val.downcast_ref::<SelectionChangedMsg>().unwrap();
        assert!(preview.value.is_empty());

        let cmd = m.update(msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        assert_eq!(m.selected, 0);
        let msg_val = run_cmd(cmd).unwrap();
        let preview = msg_val.downcast_ref::<SelectionChangedMsg>().unwrap();
        assert_eq!(preview.value, "/toolset-restart mcp-fs");
    }

    // initial selection on disabled first item publishes empty preview
    {
        let mut m = new();
        let cmd = m.update(msg(OpenMsg {
            items: vec![disabled_item(), item("mcp-fs", "/toolset-restart mcp-fs")],
            ..Default::default()
        }));
        assert_eq!(m.selection().value, "");
        assert!(!cmd.is_none());
    }

    // disabled items render with disabled style and never use selected highlight
    {
        let mut m = new();
        m.width = 80;
        m.height = 24;
        m.update(msg(OpenMsg {
            items: vec![
                Item {
                    label: "disabled-entry".into(),
                    value: "/x".into(),
                    disabled: true,
                    ..Default::default()
                },
                item("enabled-entry", "/y"),
            ],
            ..Default::default()
        }));
        let view = m.view();
        assert!(strip_ansi(&view).contains("disabled-entry"));
        let st = styles::current();
        let want_disabled = st.completion_disabled_selected_style.render("disabled-entry");
        let not_want_selected = st.completion_selected_style.render("disabled-entry");
        assert!(view.contains(&want_disabled));
        assert!(!view.contains(&not_want_selected));
    }

    // enabled items still submit normally alongside disabled items
    {
        let mut m = new();
        m.update(msg(OpenMsg {
            items: vec![disabled_item(), item("mcp-fs", "/toolset-restart mcp-fs")],
            ..Default::default()
        }));
        m.update(msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
        let cmd = m.update(msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
        let cmds = extract_sequence_cmds(cmd);
        assert_eq!(cmds.len(), 2);
        let msg0 = run_cmd(cmds.into_iter().next().unwrap()).unwrap();
        let sel = msg0.downcast_ref::<SelectedMsg>().unwrap();
        assert_eq!(sel.value, "/toolset-restart mcp-fs");
        assert!(sel.auto_submit);
    }
}
