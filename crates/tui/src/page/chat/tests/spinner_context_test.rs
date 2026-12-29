use super::new_test_chat_page;

#[test]
fn pending_spinner_context() {
    let cases = [
        (vec![], "", ""),
        (vec!["root"], "", ""),
        (
            vec!["root", "researcher"],
            "researcher",
            "root → researcher",
        ),
        (
            vec!["root", "researcher", "librarian"],
            "librarian",
            "researcher → librarian",
        ),
    ];

    for (stack, want_sender, want_label) in cases {
        let mut p = new_test_chat_page();
        p.agent_stack = stack.into_iter().map(str::to_string).collect();
        let (sender, label) = p.pending_spinner_context();
        assert_eq!(sender, want_sender);
        assert_eq!(label, want_label);
    }
}
