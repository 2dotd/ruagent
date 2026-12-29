//! Port of `docker-agent/pkg/tui/dialog/session_browser_test.go`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use std::time::{Duration, SystemTime};

use ruagent_runtime::session::store::Summary;
use tempfile::TempDir;

use super::{
    new_session_browser_dialog, workspace_display_dir, SessionBrowserDialog, WorkspaceMatcher,
    SESSION_BROWSER_HEADER_ELSEWHERE, SESSION_BROWSER_HEADER_WORKSPACE,
    SESSION_BROWSER_LIST_START_Y,
};
use crate::bubbles::key;
use crate::core::layout::Model;
use crate::dialog::common::dialog::Dialog;
use crate::styles;
use crate::tea::{
    Key, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, WindowSizeMsg, KEY_DOWN, KEY_UP,
};

fn make_summary(id: &str, title: &str, working_dir: &str, offset_hours: u64) -> Summary {
    Summary {
        id: id.to_string(),
        title: title.to_string(),
        created_at: (SystemTime::now() - Duration::from_secs(offset_hours * 3600)).into(),
        starred: false,
        num_messages: 0,
        cost: 0.0,
        working_dir: working_dir.to_string(),
        attributes: BTreeMap::new(),
    }
}

fn filtered_ids(d: &SessionBrowserDialog) -> Vec<String> {
    d.filtered.iter().map(|s| s.id.clone()).collect()
}

fn workspace_test_sessions() -> Vec<Summary> {
    let sep = std::path::MAIN_SEPARATOR;
    let project = format!("{sep}work{sep}project");
    let other = format!("{sep}work{sep}other");
    vec![
        make_summary("here-1", "Newest here", &project, 0),
        make_summary("away-1", "Away one", &other, 1),
        make_summary("here-2", "Older here", &project, 2),
        make_summary("nodir", "No dir recorded", "", 3),
    ]
}

#[test]
fn session_browser_navigation() {
    let sessions = vec![
        make_summary("1", "Session 1", "", 0),
        make_summary("2", "Session 2", "", 0),
        make_summary("3", "Session 3", "", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    assert_eq!(d.selected, 0);
    let down_key = KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE));
    let up_key = KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE));
    assert!(key::matches(&down_key, &[&d.key_map.down]));
    assert!(key::matches(&up_key, &[&d.key_map.up]));

    let _ = d.update(Box::new(down_key.clone()));
    assert_eq!(d.selected, 1);
    let _ = d.update(Box::new(down_key.clone()));
    assert_eq!(d.selected, 2);
    let _ = d.update(Box::new(down_key));
    assert_eq!(d.selected, 2);
    let _ = d.update(Box::new(up_key));
    assert_eq!(d.selected, 1);
}

#[test]
fn session_browser_navigation_with_ctrl() {
    let sessions = vec![
        make_summary("1", "Session 1", "", 0),
        make_summary("2", "Session 2", "", 0),
        make_summary("3", "Session 3", "", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let ctrl_j = KeyPressMsg(Key::new('j' as u32, KeyMod::CTRL));
    let ctrl_k = KeyPressMsg(Key::new('k' as u32, KeyMod::CTRL));
    let ctrl_y = KeyPressMsg(Key::new('y' as u32, KeyMod::CTRL));

    let _ = d.update(Box::new(ctrl_j));
    assert_eq!(d.selected, 1);
    let _ = d.update(Box::new(ctrl_k));
    assert_eq!(d.selected, 0);

    assert!(key::matches(&ctrl_y, &[&d.key_map.copy_id]));
    assert!(!key::matches(&ctrl_y, &[&d.key_map.up]));
}

#[test]
fn session_browser_view_shows_selection() {
    let _guard = styles::test_lock();
    let sessions = vec![
        make_summary("1", "Session 1", "", 0),
        make_summary("2", "Session 2", "", 0),
        make_summary("3", "Session 3", "", 0),
    ];
    let mut d = new_session_browser_dialog(sessions, "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let view1 = d.view();
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let view2 = d.view();
    assert_ne!(view1, view2);
}

#[test]
fn session_browser_filters_empty_sessions() {
    let sessions = vec![
        make_summary("1", "Session 1", "", 0),
        make_summary("2", "", "", 0),
        make_summary("3", "Session 3", "", 0),
        make_summary("4", "", "", 0),
        make_summary("5", "Session 5", "", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    assert_eq!(d.sessions.len(), 3);
    assert_eq!(d.filtered.len(), 3);
    assert_eq!(d.sessions[0].id, "1");
    assert_eq!(d.sessions[1].id, "3");
    assert_eq!(d.sessions[2].id, "5");
}

#[test]
fn session_browser_all_empty_sessions() {
    let sessions = vec![make_summary("1", "", "", 0), make_summary("2", "", "", 0)];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    assert!(d.sessions.is_empty());
    assert!(d.filtered.is_empty());
}

#[test]
fn session_browser_scrolling() {
    let _guard = styles::test_lock();
    let sessions: Vec<Summary> = (0..20)
        .map(|i| make_summary(&(i + 1).to_string(), &format!("Session {}", i + 1), "", 0))
        .collect();
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 20,
    }));

    let max_visible = d.scrollview.visible_height();
    let down_key = KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE));
    for _ in 0..(max_visible + 2) {
        let _ = d.update(Box::new(down_key.clone()));
    }
    assert!(d.selected > max_visible - 1);

    let view = d.view();
    let scroll_offset = d.scrollview.scroll_offset();
    assert!(scroll_offset <= d.selected);
    assert!(d.selected < scroll_offset + max_visible);
    assert!(view.contains(&format!("Session {}", d.selected + 1)));
}

#[test]
fn session_browser_mouse_click_selects_session() {
    let _guard = styles::test_lock();
    let sessions = vec![
        make_summary("1", "Session 1", "", 0),
        make_summary("2", "Session 2", "", 0),
        make_summary("3", "Session 3", "", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    assert_eq!(d.selected, 0);

    let (dialog_row, _) = d.position();
    let list_start_y = dialog_row + SESSION_BROWSER_LIST_START_Y;

    let cmd = d.update(Box::new(MouseClickMsg(Mouse {
        x: 20,
        y: list_start_y + 1,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(d.selected, 1);
    assert!(cmd.is_none());

    let cmd = d.update(Box::new(MouseClickMsg(Mouse {
        x: 20,
        y: list_start_y + 2,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(d.selected, 2);
    assert!(cmd.is_none());
}

#[test]
fn session_browser_double_click_opens_session() {
    let _guard = styles::test_lock();
    let sessions = vec![
        make_summary("sess-1", "Session 1", "", 0),
        make_summary("sess-2", "Session 2", "", 0),
        make_summary("sess-3", "Session 3", "", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let (dialog_row, _) = d.position();
    let list_start_y = dialog_row + SESSION_BROWSER_LIST_START_Y;
    let click = MouseClickMsg(Mouse {
        x: 20,
        y: list_start_y + 1,
        button: MouseButton::Left,
        ..Default::default()
    });
    let _ = d.update(Box::new(click));
    assert_eq!(d.selected, 1);

    let cmd = d.update(Box::new(click));
    assert_eq!(d.selected, 1);
    assert!(!cmd.is_none());
}

#[test]
fn session_browser_click_outside_list_ignored() {
    let _guard = styles::test_lock();
    let sessions = vec![
        make_summary("1", "Session 1", "", 0),
        make_summary("2", "Session 2", "", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let cmd = d.update(Box::new(MouseClickMsg(Mouse {
        x: 5,
        y: 0,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(d.selected, 0);
    assert!(cmd.is_none());
}

#[test]
fn session_browser_workspace_grouping() {
    let _guard = styles::test_lock();
    let sep = std::path::MAIN_SEPARATOR;
    let project = format!("{sep}work{sep}project");
    let other = format!("{sep}work{sep}other");

    let mut d_box = new_session_browser_dialog(workspace_test_sessions(), &project);
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    assert_eq!(filtered_ids(d), vec!["here-1", "here-2", "away-1", "nodir"]);
    assert_eq!(d.workspace_count, 2);
    assert_eq!(d.elsewhere_count, 2);

    assert_eq!(d.rows.len(), 6);
    assert_eq!(d.rows[0].header, SESSION_BROWSER_HEADER_WORKSPACE);
    assert_eq!(d.rows[0].session_idx, -1);
    assert_eq!(d.rows[3].header, SESSION_BROWSER_HEADER_ELSEWHERE);
    assert_eq!(d.rows[3].session_idx, -1);
    assert_eq!(d.row_for_session, vec![1, 2, 4, 5]);

    let view = d.view();
    assert!(view.contains(SESSION_BROWSER_HEADER_WORKSPACE));
    assert!(view.contains(SESSION_BROWSER_HEADER_ELSEWHERE));
    assert!(view.contains(&other));
}

#[test]
fn session_browser_workspace_grouping_flat_without_workspace() {
    let mut d_box = new_session_browser_dialog(workspace_test_sessions(), "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();

    assert_eq!(filtered_ids(d), vec!["here-1", "away-1", "here-2", "nodir"]);
    assert_eq!(d.rows.len(), 4);
    for (i, row) in d.rows.iter().enumerate() {
        assert!(row.header.is_empty());
        assert_eq!(row.session_idx, i as isize);
    }
}

#[test]
fn session_browser_no_headers_when_single_group() {
    let sessions = vec![
        make_summary("1", "Session 1", "/work/project", 0),
        make_summary("2", "Session 2", "/work/project", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "/work/project");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    assert_eq!(d.rows.len(), 2);
    for row in &d.rows {
        assert!(row.header.is_empty());
    }
}

#[test]
fn session_browser_workspace_filter_cycle() {
    let sep = std::path::MAIN_SEPARATOR;
    let project = format!("{sep}work{sep}project");
    let mut d_box = new_session_browser_dialog(workspace_test_sessions(), &project);
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let ctrl_g = KeyPressMsg(Key::new('g' as u32, KeyMod::CTRL));
    assert!(key::matches(&ctrl_g, &[&d.key_map.filter_workspace]));

    let _ = d.update(Box::new(ctrl_g.clone()));
    assert_eq!(d.workspace_filter, 1);
    assert_eq!(filtered_ids(d), vec!["here-1", "here-2"]);
    assert_eq!(d.rows.len(), 2);

    let _ = d.update(Box::new(ctrl_g.clone()));
    assert_eq!(d.workspace_filter, 2);
    assert_eq!(filtered_ids(d), vec!["away-1", "nodir"]);

    let _ = d.update(Box::new(ctrl_g));
    assert_eq!(d.workspace_filter, 0);
    assert_eq!(d.filtered.len(), 4);
}

#[test]
fn session_browser_workspace_filter_noop_without_workspace() {
    let mut d_box = new_session_browser_dialog(workspace_test_sessions(), "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let _ = d.update(Box::new(KeyPressMsg(Key::new('g' as u32, KeyMod::CTRL))));
    assert_eq!(d.workspace_filter, 0);
    assert_eq!(d.filtered.len(), 4);
}

#[test]
fn session_browser_workspace_filter_combines_with_star_and_search() {
    let _guard = styles::test_lock();
    let mut sessions = workspace_test_sessions();
    sessions[0].starred = true;
    sessions[1].starred = true;

    let mut d_box = new_session_browser_dialog(sessions, "/work/project");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let _ = d.update(Box::new(KeyPressMsg(Key::new('g' as u32, KeyMod::CTRL))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new('f' as u32, KeyMod::CTRL))));
    assert_eq!(filtered_ids(d), vec!["here-1"]);

    d.text_input.set_value("zzz");
    d.filter_sessions();
    assert!(d.filtered.is_empty());
    assert!(d.rows.is_empty());
    assert!(!d.view().is_empty());
}

#[test]
fn session_browser_search_by_id() {
    let sessions = vec![
        make_summary("abc-123-def", "First session", "", 0),
        make_summary("xyz-789", "Second session", "", 0),
    ];
    let mut d_box = new_session_browser_dialog(sessions, "");
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    for (query, want) in [
        ("abc-123-def", vec!["abc-123-def"]),
        ("abc123def", vec!["abc-123-def"]),
        ("c-123-d", vec!["abc-123-def"]),
        ("c123d", vec!["abc-123-def"]),
        ("ABC123", vec!["abc-123-def"]),
        ("session", vec!["abc-123-def", "xyz-789"]),
        ("nope", vec![]),
    ] {
        d.text_input.set_value(query);
        d.filter_sessions();
        assert_eq!(filtered_ids(d), want, "query {query:?}");
    }
}

#[test]
fn session_browser_workspace_path_normalization() {
    for (session_dir, workspace_dir) in [
        ("/work/project", "/work/project"),
        ("/work/project/", "/work/project"),
        ("/work/./project/sub/..", "/work/project"),
    ] {
        let mut m = WorkspaceMatcher::new(workspace_dir);
        assert!(m.matches(session_dir));
    }
    assert!(!WorkspaceMatcher::new("/work/project").matches(""));
    assert!(!WorkspaceMatcher::new("").matches("/work/project"));
}

#[cfg(unix)]
#[test]
fn session_browser_workspace_symlink_normalization() {
    let real_dir = TempDir::new().unwrap();
    let link_parent = TempDir::new().unwrap();
    let link = link_parent.path().join("link");
    std::os::unix::fs::symlink(real_dir.path(), &link).unwrap();

    let mut m = WorkspaceMatcher::new(&real_dir.path().to_string_lossy());
    assert!(m.matches(&link.to_string_lossy()));
}

#[test]
fn session_browser_workspace_git_root_normalization() {
    let base_tmp = TempDir::new().unwrap();
    let base = base_tmp.path().to_path_buf();
    let repo = base.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let sub = repo.join("pkg").join("tui");
    fs::create_dir_all(&sub).unwrap();

    let gitdir = repo.join(".git").join("worktrees").join("wt");
    fs::create_dir_all(&gitdir).unwrap();
    fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    let wt = base.join("wt");
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();

    let mut m = WorkspaceMatcher::new(&repo.to_string_lossy());
    assert!(m.matches(&sub.to_string_lossy()));
    assert!(m.matches(&wt.to_string_lossy()));
    assert!(!m.matches(&base.to_string_lossy()));

    assert!(WorkspaceMatcher::new(&wt.to_string_lossy()).matches(&repo.to_string_lossy()));

    let canonical = |p: &PathBuf| fs::canonicalize(p).unwrap().to_string_lossy().into_owned();
    let got_sub = fs::canonicalize(workspace_display_dir(&sub.to_string_lossy()))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let got_wt = fs::canonicalize(workspace_display_dir(&wt.to_string_lossy()))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(got_sub, canonical(&repo));
    assert_eq!(got_wt, canonical(&repo));
    assert_eq!(
        workspace_display_dir(&base.to_string_lossy()),
        base.to_string_lossy()
    );
}

#[cfg(unix)]
#[test]
fn session_browser_workspace_display_dir_through_symlink() {
    let tmp1 = TempDir::new().unwrap();
    let repo = tmp1.path().join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let sub = repo.join("pkg");
    fs::create_dir_all(&sub).unwrap();

    let tmp2 = TempDir::new().unwrap();
    let link = tmp2.path().join("link");
    std::os::unix::fs::symlink(&sub, &link).unwrap();

    let tmp3 = TempDir::new().unwrap();
    let link_to_root = tmp3.path().join("root-link");
    std::os::unix::fs::symlink(&repo, &link_to_root).unwrap();
    assert_eq!(
        workspace_display_dir(&link_to_root.to_string_lossy()),
        link_to_root.to_string_lossy()
    );

    let resolved = fs::canonicalize(&repo).unwrap();
    assert_eq!(
        workspace_display_dir(&link.to_string_lossy()),
        resolved.to_string_lossy()
    );
}

#[test]
fn session_browser_header_rows_not_selectable() {
    let _guard = styles::test_lock();
    let sep = std::path::MAIN_SEPARATOR;
    let project = format!("{sep}work{sep}project");
    let mut d_box = new_session_browser_dialog(workspace_test_sessions(), &project);
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let (dialog_row, _) = d.position();
    let list_start_y = dialog_row + SESSION_BROWSER_LIST_START_Y;

    let cmd = d.update(Box::new(MouseClickMsg(Mouse {
        x: 20,
        y: list_start_y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(d.selected, 0);
    assert!(cmd.is_none());

    let _ = d.update(Box::new(MouseClickMsg(Mouse {
        x: 20,
        y: list_start_y + 1,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(d.selected, 0);

    let _ = d.update(Box::new(MouseClickMsg(Mouse {
        x: 20,
        y: list_start_y + 4,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(d.selected, 2);
}

#[test]
fn session_browser_navigation_skips_headers() {
    let sep = std::path::MAIN_SEPARATOR;
    let project = format!("{sep}work{sep}project");
    let mut d_box = new_session_browser_dialog(workspace_test_sessions(), &project);
    let d = d_box
        .as_any_mut()
        .downcast_mut::<SessionBrowserDialog>()
        .unwrap();
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let down_key = KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE));
    for _ in 0..3 {
        let _ = d.update(Box::new(down_key.clone()));
    }
    assert_eq!(d.selected, 3);
    let _ = d.update(Box::new(down_key));
    assert_eq!(d.selected, 3);

    let up_key = KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE));
    for _ in 0..5 {
        let _ = d.update(Box::new(up_key.clone()));
    }
    assert_eq!(d.selected, 0);
}
