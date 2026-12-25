use super::*;

#[test]
fn key_strings_match_bubbletea() {
    for (key, want) in [
        (Key::rune('a'), "a"),
        (Key::rune(' '), "space"),
        (Key::new(KEY_ENTER, KeyMod::NONE), "enter"),
        (Key::new('c' as u32, KeyMod::CTRL), "ctrl+c"),
        (Key::new(KEY_TAB, KeyMod::SHIFT), "shift+tab"),
        (Key::new('a' as u32, KeyMod::SHIFT | KeyMod::ALT | KeyMod::CTRL), "ctrl+alt+shift+a"),
        (Key::new(key_f(1), KeyMod::NONE), "f1"),
        (Key::new(key_f(63), KeyMod::NONE), "f63"),
        (Key::new(KEY_ESC, KeyMod::NONE), "esc"),
        (Key::new(KEY_PGDOWN, KeyMod::NONE), "pgdown"),
        (Key::new(KEY_LEFT_CTRL, KeyMod::CTRL), "leftctrl"),
        (Key::new('1' as u32, KeyMod::CTRL), "ctrl+1"),
        (Key::new(KEY_SPACE, KeyMod::CTRL), "ctrl+space"),
        (
            Key {
                code: KEY_EXTENDED,
                text: "👩\u{200d}💻".into(),
                ..Default::default()
            },
            "👩\u{200d}💻",
        ),
        (
            Key {
                code: 'é' as u32,
                base_code: 'e' as u32,
                modifiers: KeyMod::ALT,
                ..Default::default()
            },
            "alt+e",
        ),
    ] {
        assert_eq!(key.to_string(), want, "{key:?}");
    }
}

#[test]
fn batch_and_sequence_drop_none() {
    assert!(batch(vec![]).is_none());
    assert!(batch(vec![Cmd::none(), Cmd::none()]).is_none());
    assert!(sequence(vec![Cmd::none()]).is_none());
    assert!(!batch(vec![Cmd::msg(1u8)]).is_none());
}

struct Counter {
    n: i32,
    seen: Vec<i32>,
}

impl Model for Counter {
    fn init(&mut self) -> Cmd {
        batch(vec![Cmd::msg(1i32), Cmd::msg(2i32)])
    }
    fn update(&mut self, m: Msg) -> Cmd {
        if let Some(v) = m.downcast_ref::<i32>() {
            self.n += v;
            self.seen.push(*v);
            if self.n == 3 {
                return sequence(vec![Cmd::msg(10i32), tick(std::time::Duration::from_millis(5), |_| msg(20i32))]);
            }
            if self.n == 33 {
                return quit();
            }
        }
        Cmd::none()
    }
    fn view(&mut self) -> View {
        View::new(self.n.to_string())
    }
}

#[tokio::test]
async fn program_runs_batches_sequences_and_quits() {
    let frames = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let f = frames.clone();
    let p = Program::new(
        Counter { n: 0, seen: vec![] },
        ProgramOptions {
            on_frame: Some(Box::new(move |v| f.lock().unwrap().push(v.content.clone()))),
        },
    );
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run()).await.unwrap();
    assert_eq!(model.n, 33);
    assert_eq!(&model.seen[2..], &[10, 20]);
    assert_eq!(frames.lock().unwrap().first().map(String::as_str), Some("0"));
}

#[tokio::test]
async fn handle_sends_and_quits() {
    let p = Program::new(Counter { n: 0, seen: vec![] }, ProgramOptions::default());
    let h = p.handle();
    h.send_value(100i32);
    h.quit();
    let model = p.run().await;
    assert!(model.seen.contains(&100));
}
