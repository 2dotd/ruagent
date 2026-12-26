//! Ports of `factory_test.go` (package `tool`).
//!
//! Deviation: Go's `assert.Same(t, selected, inner)` pointer identity
//! becomes behavioural equivalence — the builder records its label and
//! init counter in shared state, and the rendered view is compared
//! against the label / the generic renderer's output. `Box<dyn Model>`
//! is not pointer-comparable.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::ansi;
use crate::animation::Runtime;
use crate::components::tool::{defaulttool, new, Registry, Builder};
use crate::core::layout::{Model, Sizeable};
use crate::image::Inline;
use crate::service::{SessionStateReader, StaticSessionState};
use crate::tea::{Cmd, Msg};
use crate::types::{tool_call_message, Message, ToolStatus};

/// Go's `registryTestView`.
struct RegistryTestView {
    label: &'static str,
    inits: Arc<AtomicUsize>,
}

impl Model for RegistryTestView {
    fn init(&mut self) -> Cmd {
        self.inits.fetch_add(1, Ordering::SeqCst);
        Cmd::none()
    }

    fn update(&mut self, _msg: Msg) -> Cmd {
        Cmd::none()
    }

    fn view(&mut self) -> String {
        self.label.to_string()
    }
}

impl Sizeable for RegistryTestView {
    fn set_size(&mut self, _width: usize, _height: usize) -> Cmd {
        Cmd::none()
    }
}

/// `TestRegistryDispatch`: the resolution tiers — custom before
/// builtin, exact before category, nil builders fall through to the
/// generic renderer — with and without inline images.
#[test]
fn test_registry_dispatch() {
    struct Case {
        name: &'static str,
        custom_exact: bool,
        builtin_exact: bool,
        custom_category: bool,
        builtin_category: bool,
        nil_result: bool,
        want: &'static str,
    }
    let cases = [
        Case { name: "generic fallback", custom_exact: false, builtin_exact: false, custom_category: false, builtin_category: false, nil_result: false, want: "" },
        Case { name: "builtin category", custom_exact: false, builtin_exact: false, custom_category: false, builtin_category: true, nil_result: false, want: "builtin category" },
        Case { name: "custom category", custom_exact: false, builtin_exact: false, custom_category: true, builtin_category: false, nil_result: false, want: "custom category" },
        Case { name: "custom overrides builtin category", custom_exact: false, builtin_exact: false, custom_category: true, builtin_category: true, nil_result: false, want: "custom category" },
        Case { name: "builtin exact", custom_exact: false, builtin_exact: true, custom_category: false, builtin_category: false, nil_result: false, want: "builtin exact" },
        Case { name: "custom exact", custom_exact: true, builtin_exact: false, custom_category: false, builtin_category: false, nil_result: false, want: "custom exact" },
        Case { name: "builtin exact before custom category", custom_exact: false, builtin_exact: true, custom_category: true, builtin_category: false, nil_result: false, want: "builtin exact" },
        Case { name: "custom exact before builtin category", custom_exact: true, builtin_exact: false, custom_category: true, builtin_category: true, nil_result: false, want: "custom exact" },
        Case { name: "custom overrides all tiers", custom_exact: true, builtin_exact: true, custom_category: true, builtin_category: true, nil_result: false, want: "custom exact" },
        Case { name: "nil custom exact skips builtin and category", custom_exact: true, builtin_exact: true, custom_category: true, builtin_category: true, nil_result: true, want: "custom exact" },
        Case { name: "nil builtin exact skips category", custom_exact: false, builtin_exact: true, custom_category: true, builtin_category: true, nil_result: true, want: "builtin exact" },
        Case { name: "nil custom category skips builtin category", custom_exact: false, builtin_exact: false, custom_category: true, builtin_category: true, nil_result: true, want: "custom category" },
        Case { name: "nil builtin category falls back", custom_exact: false, builtin_exact: false, custom_category: false, builtin_category: true, nil_result: true, want: "builtin category" },
    ];

    for tc in cases {
        for &images in &[false, true] {
            let r = Registry::new();
            let ar = Runtime::new();
            let state: Arc<dyn SessionStateReader> = Arc::new(StaticSessionState::default());
            let msg = Arc::new(Mutex::new(tool_call_message(
                "root",
                ToolCall {
                    id: "call-1".into(),
                    function: FunctionCall {
                        name: "weather".into(),
                        arguments: r#"{"city":"Paris"}"#.into(),
                    },
                    ..Default::default()
                },
                Tool {
                    name: "weather".into(),
                    category: "external".into(),
                    ..Default::default()
                },
                ToolStatus::Completed,
            )));
            if images {
                msg.lock().unwrap().images = vec![Inline {
                    name: "screenshot.png".into(),
                    mime: "image/png".into(),
                    png_data: b"png".to_vec(),
                    width: 1600,
                    height: 900,
                }];
            }

            let calls: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
            let selected_inits = Arc::new(AtomicUsize::new(0));
            let nil_result = tc.nil_result;

            let builder = |label: &'static str| -> Builder {
                let calls = calls.clone();
                let selected_inits = selected_inits.clone();
                let expect_ar = ar.clone();
                let expect_msg = msg.clone();
                let expect_state = state.clone();
                Arc::new(move |got_ar, got_msg, got_state| {
                    assert!(Arc::ptr_eq(&got_ar, &expect_ar), "runtime must pass through");
                    assert!(Arc::ptr_eq(&got_msg, &expect_msg), "message must pass through");
                    assert!(Arc::ptr_eq(&got_state, &expect_state), "session state must pass through");
                    calls.lock().unwrap().push(label);
                    if nil_result {
                        return None;
                    }
                    Some(Box::new(RegistryTestView {
                        label,
                        inits: selected_inits.clone(),
                    }))
                })
            };

            if tc.custom_exact {
                r.register("weather", builder("custom exact"));
            }
            if tc.builtin_exact {
                r.register_builtin("weather", builder("builtin exact"));
            }
            if tc.custom_category {
                r.register("category:external", builder("custom category"));
            }
            if tc.builtin_category {
                r.register_builtin("category:external", builder("builtin category"));
            }

            let mut view = r.new_view(ar.clone(), msg.clone(), state.clone());
            let calls_seen = calls.lock().unwrap().clone();
            if tc.want.is_empty() {
                assert!(calls_seen.is_empty(), "{}", tc.name);
            } else {
                assert_eq!(vec![tc.want], calls_seen, "{}", tc.name);
            }
            assert_eq!(
                0,
                selected_inits.load(Ordering::SeqCst),
                "the factory must not initialize the view"
            );

            view.set_size(40, 0);
            let rendered = view.view();
            // Content comparisons use the stripped text: the global
            // theme is mutable and parallel style tests re-apply
            // palettes mid-run, so two separately rendered views can
            // carry different colors. Marker assertions below use the
            // raw render (strip removes the APC markers too).
            let rendered_plain = ansi::strip(&rendered);

            if tc.nil_result || tc.want.is_empty() {
                let mut expected = defaulttool::new(ar.clone(), msg.clone(), state.clone());
                expected.set_size(40, 0);
                let expected_plain = ansi::strip(&expected.view());
                if images {
                    // Go compares the unwrapped inner view; the wrapper
                    // renders content (trimmed) + marker rows, so the
                    // generic output must be a prefix of the render.
                    assert!(
                        rendered_plain.starts_with(expected_plain.trim_end_matches('\n')),
                        "{} (images): generic fallback content",
                        tc.name
                    );
                } else {
                    assert_eq!(expected_plain, rendered_plain, "{}", tc.name);
                }
            } else if !images {
                assert_eq!(tc.want, rendered, "{}", tc.name);
            }

            if images {
                assert!(rendered.contains("cagent-image"), "{}", tc.name);
                assert!(
                    rendered.contains(";36;"),
                    "images must stay inside the tool width: {}",
                    tc.name
                );
                assert!(
                    rendered.split('\n').count() <= 22,
                    "{}: marker rows",
                    tc.name
                );
                if !tc.nil_result && !tc.want.is_empty() {
                    assert!(rendered.starts_with(tc.want), "{}: selected label", tc.name);
                }
            } else {
                assert!(
                    !rendered.contains("cagent-image"),
                    "{}: no images",
                    tc.name
                );
            }
        }
    }
}

/// `TestRegistrySkipsEmptyCategory`.
#[test]
fn test_registry_skips_empty_category() {
    let r = Registry::default();
    let called = Arc::new(AtomicBool::new(false));
    let called_flag = called.clone();
    r.register(
        "category:",
        Arc::new(move |_ar, _msg, _state| {
            called_flag.store(true, Ordering::SeqCst);
            None
        }),
    );
    let msg = Arc::new(Mutex::new(tool_call_message(
        "root",
        ToolCall {
            function: FunctionCall {
                name: "unknown".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: "unknown".into(),
            ..Default::default()
        },
        ToolStatus::Completed,
    )));
    let _view = r.new_view(
        Runtime::new(),
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    assert!(
        !called.load(Ordering::SeqCst),
        "an empty category must not be resolved"
    );
}

/// `TestRegistryDefaults`: the shipped registry resolves fetch to the
/// API renderer and everything else to the generic one.
#[test]
fn test_registry_defaults() {
    /// Go's `Builder` function type (uncaptured).
    type BuilderFn =
        fn(Arc<Runtime>, Arc<Mutex<Message>>, Arc<dyn SessionStateReader>) -> Box<dyn Model>;
    struct Case {
        name: &'static str,
        category: &'static str,
        builder: BuilderFn,
    }
    let cases = [
        Case {
            name: ruagent_tools::builtin::fetch::TOOL_NAME_FETCH,
            category: "",
            builder: |ar, msg, ss| crate::components::tool::api::new(ar, msg, ss),
        },
        Case {
            name: "remote",
            category: "api",
            builder: |ar, msg, ss| crate::components::tool::api::new(ar, msg, ss),
        },
        Case {
            name: "shell",
            category: "",
            builder: |ar, msg, ss| defaulttool::new(ar, msg, ss),
        },
        Case {
            name: "read_file",
            category: "",
            builder: |ar, msg, ss| defaulttool::new(ar, msg, ss),
        },
    ];

    for tc in cases {
        let ar = Runtime::new();
        let state: Arc<dyn SessionStateReader> = Arc::new(StaticSessionState::default());
        let msg = Arc::new(Mutex::new(tool_call_message(
            "root",
            ToolCall {
                function: FunctionCall {
                    name: tc.name.into(),
                    arguments: r#"{"url":"https://example.com","cmd":"pwd","path":"test.txt"}"#.into(),
                },
                ..Default::default()
            },
            Tool {
                name: tc.name.into(),
                category: tc.category.into(),
                ..Default::default()
            },
            ToolStatus::Completed,
        )));
        msg.lock().unwrap().content = "result body".into();

        let mut expected = (tc.builder)(ar.clone(), msg.clone(), state.clone());
        expected.set_size(100, 0);
        // Compare stripped text: the global theme is mutable and
        // parallel style tests re-apply palettes mid-run, so two
        // separately rendered views can carry different colors; the
        // renderer selection is the behavioural contract.
        let expected_plain = ansi::strip(&expected.view());

        for view in [
            Registry::new().new_view(ar.clone(), msg.clone(), state.clone()),
            new(ar.clone(), msg.clone(), state.clone()),
        ] {
            let mut view = view;
            view.set_size(100, 0);
            assert_eq!(expected_plain, ansi::strip(&view.view()), "{}", tc.name);
        }
    }
}

/// `TestRegistryRegistrationIsIndependent`.
#[test]
fn test_registry_registration_is_independent() {
    let first = Registry::default();
    let second = Registry::new();
    let msg = || {
        Arc::new(Mutex::new(tool_call_message(
            "root",
            ToolCall {
                function: FunctionCall {
                    name: "weather".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: "weather".into(),
                ..Default::default()
            },
            ToolStatus::Completed,
        )))
    };
    let state = || Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>;
    let builder = |label: &'static str| -> Builder {
        Arc::new(move |_ar, _msg, _state| {
            Some(Box::new(RegistryTestView {
                label,
                inits: Arc::new(AtomicUsize::new(0)),
            }))
        })
    };

    first.register_builtin("weather", builder("first builtin"));
    first.register_builtin("weather", builder("replacement builtin"));
    let mut view = first.new_view(Runtime::new(), msg(), state());
    assert_eq!("replacement builtin", view.view());

    first.register("weather", builder("first custom"));
    first.register("weather", builder("replacement custom"));
    second.register_builtin("weather", builder("second builtin"));

    let mut view = first.new_view(Runtime::new(), msg(), state());
    assert_eq!("replacement custom", view.view());
    let mut view = second.new_view(Runtime::new(), msg(), state());
    assert_eq!("second builtin", view.view());

    second.register("weather", builder("second custom"));
    let mut view = first.new_view(Runtime::new(), msg(), state());
    assert_eq!("replacement custom", view.view());
    let mut view = second.new_view(Runtime::new(), msg(), state());
    assert_eq!("second custom", view.view());

    assert!(
        Registry::new().resolve("weather").is_none(),
        "a fresh registry has no weather renderer"
    );
}

/// `TestRegistryConcurrentRegistrationAndLookup`: registration, lookup
/// and invalidation race safely.
#[test]
fn test_registry_concurrent_registration_and_lookup() {
    let r = Arc::new(Registry::new());
    let builder: Builder = Arc::new(|_ar, _msg, _state| {
        Some(Box::new(RegistryTestView {
            label: "custom",
            inits: Arc::new(AtomicUsize::new(0)),
        }))
    });
    r.register("weather", builder.clone());
    r.register("category:external", builder.clone());
    r.register_builtin("builtin-weather", builder.clone());
    r.register_builtin("category:internal", builder.clone());
    let invalidations = Arc::new(std::sync::atomic::AtomicI64::new(0));

    std::thread::scope(|scope| {
        for _ in 0..8 {
            let r = r.clone();
            let builder = builder.clone();
            let invalidations = invalidations.clone();
            scope.spawn(move || {
                let ar = Runtime::new();
                let weather = |name: &'static str, category: &'static str| {
                    Arc::new(Mutex::new(tool_call_message(
                        "root",
                        ToolCall {
                            function: FunctionCall {
                                name: name.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                        Tool {
                            name: name.into(),
                            category: category.into(),
                            ..Default::default()
                        },
                        ToolStatus::Completed,
                    )))
                };
                let msgs = [
                    weather("weather", ""),
                    weather("builtin-weather", ""),
                    weather("external-weather", "external"),
                    weather("internal-weather", "internal"),
                ];
                for _ in 0..50 {
                    r.register("weather", builder.clone());
                    r.register("category:external", builder.clone());
                    r.register_builtin("builtin-weather", builder.clone());
                    r.register_builtin("category:internal", builder.clone());
                    let invalidations2 = invalidations.clone();
                    r.register_cache_invalidator(Arc::new(move || {
                        invalidations2.fetch_add(1, Ordering::SeqCst);
                    }));
                    for msg in &msgs {
                        let state: Arc<dyn SessionStateReader> =
                            Arc::new(StaticSessionState::default());
                        let mut view = r.new_view(ar.clone(), msg.clone(), state);
                        assert_eq!("custom", view.view());
                    }
                    r.invalidate_caches();
                }
            });
        }
    });

    assert!(
        invalidations.load(Ordering::SeqCst) > 0,
        "invalidation hooks must run"
    );
}

/// `TestRegistryCacheInvalidatorsAreIndependentAndReentrant`: hooks
/// added during invalidation run on the next pass; registries do not
/// share hooks.
#[test]
fn test_registry_cache_invalidators_are_independent_and_reentrant() {
    let first = Arc::new(Registry::new());
    let second = Arc::new(Registry::new());
    let calls: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));

    {
        let hook_registry = first.clone();
        let hook_calls = calls.clone();
        first.register_cache_invalidator(Arc::new(move || {
            hook_calls.lock().unwrap().push("first");
            hook_registry.register(
                "weather",
                Arc::new(|_ar, _msg, _state| None::<Box<dyn Model>>),
            );
            let later_calls = hook_calls.clone();
            hook_registry.register_cache_invalidator(Arc::new(move || {
                later_calls.lock().unwrap().push("later");
            }));
        }));
    }
    {
        let next_calls = calls.clone();
        first.register_cache_invalidator(Arc::new(move || {
            next_calls.lock().unwrap().push("next");
        }));
    }
    {
        let second_calls = calls.clone();
        second.register_cache_invalidator(Arc::new(move || {
            second_calls.lock().unwrap().push("second");
        }));
    }

    first.invalidate_caches();
    assert_eq!(
        vec!["first", "next"],
        calls.lock().unwrap().clone(),
        "hooks added during invalidation run on the next pass"
    );
    calls.lock().unwrap().clear();
    first.invalidate_caches();
    assert_eq!(vec!["first", "next", "later"], calls.lock().unwrap().clone());
    calls.lock().unwrap().clear();
    second.invalidate_caches();
    assert_eq!(vec!["second"], calls.lock().unwrap().clone());
}
