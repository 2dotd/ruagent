//! Port of `pkg/tui/components/latex/render_test.go`.

use super::*;
use crate::testutil::assert_golden;

const DIR: &str = "src/components/latex/testdata";

#[test]
fn example_render() {
    assert_eq!(
        render(r"\mathbb{C}^3 \to \mathbb{C}^3", false).unwrap(),
        "ℂ³ → ℂ³"
    );
}

#[test]
fn render_goldens() {
    let tests: &[(&str, &str, bool)] = &[
        ("blackboard and scripts", r"\mathbb{C}^3 \to \mathbb{C}^3", false),
        ("fraction", r"F_1 = -\frac{1}{4x^2}", false),
        (
            "operators",
            r"\sum_{i=0}^n \alpha_i + \int_0^\infty e^{-x^2}\,dx",
            false,
        ),
        ("root and relation", r"x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}", false),
        ("matrix", r"\begin{pmatrix}1&200\\3000&4\end{pmatrix}", false),
        (
            "matrix equation",
            "A =\n\\begin{pmatrix}\n1 & 2 \\\\\n3 & 4\n\\end{pmatrix},\n\\qquad\n\\det(A) = -2",
            true,
        ),
        (
            "display fraction",
            r"\frac{0.1\ \text{lux}}{100\ \text{lm/W}}",
            true,
        ),
    ];
    for (name, source, display) in tests {
        let rendered = render(source, *display).unwrap_or_else(|| panic!("{name}: not rendered"));
        assert_golden(DIR, name, &rendered);
    }
}

#[test]
fn render_rejects_unsupported_and_malformed() {
    for source in [r"x + \unknown{y}", r"\frac{1}", "{x"] {
        assert!(render(source, false).is_none(), "{source}");
    }
}

// Edge cases beyond the Go suite.

#[test]
fn render_empty_and_trailing_backslash() {
    assert_eq!(render("", false).as_deref(), Some(""));
    assert!(render("x\\", false).is_none());
    assert!(render("}", false).is_none());
}

#[test]
fn render_non_ascii_command_is_rejected_without_panicking() {
    assert!(render("\\α", false).is_none());
    assert!(render("\\begin{α}x\\end{α}", false).is_none());
}

#[test]
fn render_cases_environment() {
    let out = render(
        r"\begin{cases} 1 & x > 0 \\ 0 & \text{otherwise} \end{cases}",
        false,
    )
    .unwrap();
    assert_eq!(out, "⎧ 1 if x > 0\n⎩ 0 otherwise");
}

#[test]
fn render_misc_commands() {
    assert_eq!(render(r"\sqrt[3]{8}", false).unwrap(), "∛8");
    assert_eq!(render(r"\sqrt[5]{x+1}", false).unwrap(), "⁵√(x+1)");
    assert_eq!(render(r"\not\in", false).unwrap(), "∉");
    assert_eq!(render(r"\hat{x}", false).unwrap(), "x\u{0302}");
    assert_eq!(render(r"\binom{n}{k}", false).unwrap(), "(n choose k)");
    assert_eq!(render(r"\tfrac{1}{2}", true).unwrap(), "1/2");
    assert_eq!(render(r"\sin x", false).unwrap(), "sin x");
}
