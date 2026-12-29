//! Ports of docker-agent `pkg/tui/image/image_test.go` (Go subtests split
//! into separate Rust fns), plus the inline tests from the first image step.
//!
//! Tests that mutate package-global state (the inline registry, the
//! rendering-disabled switch) are not `t.Parallel()` in Go; Rust tests run
//! on parallel threads, so those share [`test_lock`].

use super::*;
use ruagent_core::context::Context;

/// Encodes a 2x1 RGBA PNG (optionally with a red pixel at (0, 0)) the way
/// Go's `png.Encode` + `image.NewRGBA` do in the tests.
fn test_png(red_pixel: bool) -> Vec<u8> {
    let mut buf = ::image::RgbaImage::new(2, 1);
    if red_pixel {
        buf.put_pixel(0, 0, ::image::Rgba([255, 0, 0, 255]));
    }
    let mut encoded = Vec::new();
    buf.write_to(
        &mut std::io::Cursor::new(&mut encoded),
        ::image::ImageOutputFormat::Png,
    )
    .expect("encode test png");
    encoded
}

/// `resetInlineRegistry`.
fn reset_inline_registry() {
    let mut registry = INLINE_REGISTRY.lock().expect("image registry lock");
    registry.entries.clear();
    registry.order.clear();
}

fn run_load(reference: &MarkdownReference) -> Option<Inline> {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("tokio test rt")
        .block_on(load_markdown_reference(&Context::background(), reference))
}

// ---------------------------------------------------------------------------
// Pre-existing inline tests (first image step), moved verbatim except that
// the marker tests now hold the global-state lock (render_markers registers
// into the shared registry).
// ---------------------------------------------------------------------------

/// `Inline` is plain data: defaults are empty and every field round-trips.
#[test]
fn inline_fields_and_default() {
    let d = Inline::default();
    assert_eq!(d.name, "");
    assert_eq!(d.mime, "");
    assert!(d.png_data.is_empty());
    assert_eq!(d.width, 0);
    assert_eq!(d.height, 0);

    let img = Inline {
        name: "image-1".into(),
        mime: "image/png".into(),
        png_data: vec![0x89, b'P', b'N', b'G'],
        width: 64,
        height: 32,
    };
    assert_eq!(img.name, "image-1");
    assert_eq!(img.mime, "image/png");
    assert_eq!(img.png_data, [0x89, b'P', b'N', b'G']);
    assert_eq!((img.width, img.height), (64, 32));
    assert_eq!(img, img.clone());
}

/// `cellSize` for the factory test's 1600x900 screenshot at width 40:
/// cols = min(36, 60) = 36, rows = (900*36 + 3199) / 3200 = 11.
#[test]
fn cell_size_and_markers() {
    let _guard = test_lock();
    let img = Inline {
        name: "screenshot.png".into(),
        mime: "image/png".into(),
        png_data: b"png".to_vec(),
        width: 1600,
        height: 900,
    };
    let (cols, rows) = cell_size(&img, 40);
    assert_eq!((cols, rows), (36, 11));

    let lines = render_markers(&img, 40);
    assert_eq!(lines.len(), 11);
    for (row, line) in lines.iter().enumerate() {
        assert!(line.starts_with("  \x1b_cagent-image;"), "line {row}");
        assert!(line.contains(";36;11;"), "line {row}");
        assert!(line.ends_with(&format!(";{row}\x1b\\")), "line {row}");
    }

    // Tall image: rows cap at 20 and cols shrink with the aspect.
    let tall = Inline {
        width: 100,
        height: 4000,
        png_data: b"tall".to_vec(),
        ..Default::default()
    };
    let (cols, rows) = cell_size(&tall, 60);
    assert_eq!(rows, MAX_IMAGE_ROWS);
    assert_eq!(cols, ((MAX_IMAGE_ROWS * 2) * 100 / 4000).clamp(1, 56));
}

/// Guard rows: no PNG data, non-positive dimensions and zero width
/// yield no markers. (The `renderingDisabled` switch is global
/// process state; toggling it here would race parallel tests, so it
/// is only exercised by the full image wave's tests.)
#[test]
fn render_markers_guards() {
    let _guard = test_lock();
    let img = Inline {
        png_data: b"png".to_vec(),
        width: 16,
        height: 16,
        ..Default::default()
    };
    assert!(render_markers(&Inline::default(), 40).is_empty());
    assert!(render_markers(
        &Inline {
            width: 0,
            ..img.clone()
        },
        40
    )
    .is_empty());
    assert!(render_markers(
        &Inline {
            height: 0,
            ..img.clone()
        },
        40
    )
    .is_empty());
    assert!(render_markers(&img, 0).is_empty());
}

// ---------------------------------------------------------------------------
// Ports of image_test.go
// ---------------------------------------------------------------------------

/// Go `TestMarkdownReferences`: angle-bracket sources and titles parse;
/// code spans and fenced blocks are skipped.
#[test]
fn test_markdown_references() {
    let refs = markdown_references(
        "before ![chart](./out/chart.png \"result\") and ![photo](<images/my photo.jpg>)\n\n`![not an image](ignored.png)`\n\n```md\n![also ignored](ignored.png)\n```",
    );
    assert_eq!(
        refs,
        vec![
            MarkdownReference {
                alt: "chart".into(),
                source: "./out/chart.png".into(),
                start: 7,
                end: 41,
            },
            MarkdownReference {
                alt: "photo".into(),
                source: "images/my photo.jpg".into(),
                start: 46,
                end: 77,
            },
        ]
    );
}

/// Extra coverage (no 1:1 Go test): `[![alt](src)](dest)` extends the
/// reference range to the whole link, including nested parens/escapes.
#[test]
fn test_markdown_references_linked_image_range() {
    let markdown = "see [![chart](c.png)](https://x.example/(a\\)) now) done";
    let refs = markdown_references(markdown);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].alt, "chart");
    assert_eq!(refs[0].source, "c.png");
    // The whole `[![...](...)](...)` span, escape-aware: the escaped `)`
    // inside the destination does not close the link early.
    let expected = "[![chart](c.png)](https://x.example/(a\\)) now)";
    assert_eq!(&markdown[refs[0].start..refs[0].end], expected);
    assert_eq!((refs[0].start, refs[0].end), (4, 50));
}

/// Go `TestLoadMarkdownReferenceDataURI`.
#[test]
fn test_load_markdown_reference_data_uri() {
    use base64::Engine as _;
    let encoded = test_png(true);
    let reference = MarkdownReference {
        alt: "generated chart".into(),
        source: format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&encoded)
        ),
        ..Default::default()
    };

    let inline = run_load(&reference).expect("data URI loads");
    assert_eq!(inline.name, "generated chart");
    assert_eq!(inline.width, 2);
    assert_eq!(inline.height, 1);
    assert!(!inline.png_data.is_empty());
}

/// Go `TestDecodeInlineResizeError` subtest "dimension policy": a wrapped
/// `chat.ErrImageDimensions` rejects before any pixel decode. DEVIATION:
/// Go's "the original must not be read" assertion is structural here —
/// `decode_inline` borrows a slice and returns before touching it.
#[test]
fn test_decode_inline_resize_error_dimension_policy() {
    let data = test_png(false);
    let policy_err = ruagent_core::chat::ResizeImageError::Dimensions {
        width: 100_000,
        height: 100_000,
        max_dimension: 2_000,
        max_pixels: 4_500_000,
    };
    let inline = decode_inline("chart", "image/png", &data, Some(&policy_err));
    assert!(inline.is_none());
}

/// Go `TestDecodeInlineResizeError` subtest "ordinary error with same text":
/// a non-sentinel error is survivable; the data decodes as-is. DEVIATION:
/// Go asserts the reader consumed bytes (`r.Len() < data.Len()`); in Rust
/// the slice is borrowed, so consumption is not observable.
#[test]
fn test_decode_inline_resize_error_ordinary_error() {
    let data = test_png(false);
    let ordinary = ruagent_core::chat::ResizeImageError::PickSmallestEncoding(
        "image dimensions too large: 100000x100000".into(),
    );
    let inline = decode_inline("chart", "image/png", &data, Some(&ordinary)).expect("decodes");
    assert_eq!(inline.width, 2);
    assert_eq!(inline.height, 1);
    assert_eq!(inline.mime, "image/png");
    assert!(!inline.png_data.is_empty());
}

/// `localSchemeURI` builds a syntactically valid URI for path — e.g.
/// `file:///tmp/chart.png` — so `LoadMarkdownReference` rejects it on its
/// scheme. Concatenating "file://" with a backslash path would produce an
/// unparseable URL and exercise the wrong code path.
fn local_scheme_uri(scheme: &str, path: &str) -> String {
    let mut p = path.replace('\\', "/");
    if !p.starts_with('/') {
        p = format!("/{p}"); // file URIs address drive letters as /C:/...
    }
    format!("{scheme}://{p}")
}

/// Go `TestLoadMarkdownReferenceRejectsLocalSchemes`.
#[test]
fn test_load_markdown_reference_rejects_local_schemes() {
    let encoded = test_png(false);
    // Go's t.TempDir(): unique per test, removed when the test ends.
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("chart.png");
    std::fs::write(&path, &encoded).expect("write chart.png");
    let path_str = path.to_str().expect("utf-8 temp path");

    for scheme in ["file", "sandbox"] {
        let source = local_scheme_uri(scheme, path_str);
        let inline = run_load(&MarkdownReference {
            alt: "chart".into(),
            source: source.clone(),
            ..Default::default()
        });
        assert!(inline.is_none(), "{source}");
    }

    // Bare paths remain supported for agent-generated local images —
    // including absolute Windows paths, whose drive letter must not be
    // mistaken for a URL scheme.
    let inline = run_load(&MarkdownReference {
        alt: "chart".into(),
        source: path_str.into(),
        ..Default::default()
    })
    .expect("bare path loads");
    assert_eq!(inline.name, "chart");
}

/// Go `TestIsWindowsDrivePath` (table-driven in Go; looped here).
#[test]
fn test_is_windows_drive_path() {
    let cases = [
        (r"C:\Users\me\chart.png", true),
        ("c:/users/me/chart.png", true),
        ("C:chart.png", false), // drive-relative: stays scheme-rejected
        ("file:///C:/chart.png", false),
        ("sandbox://host/chart.png", false),
        ("/tmp/chart.png", false),
        ("./out/chart.png", false),
        ("", false),
    ];
    for (source, want) in cases {
        assert_eq!(is_windows_drive_path(source), want, "{source:?}");
    }
}

/// Go `TestInlineRegistryIsBounded`.
#[test]
fn test_inline_registry_is_bounded() {
    let _guard = test_lock();
    reset_inline_registry();

    for id in 1..=u32::try_from(MAX_INLINE_REGISTRY_ENTRIES + 1).expect("id fits") {
        register_image(
            id,
            Inline {
                png_data: vec![id as u8],
                ..Default::default()
            },
        );
    }
    assert!(registered_image(1).is_none());
    let newest = registered_image(MAX_INLINE_REGISTRY_ENTRIES as u32 + 1).expect("newest present");
    assert_eq!(
        newest.png_data,
        vec![(MAX_INLINE_REGISTRY_ENTRIES + 1) as u8]
    );

    reset_inline_registry();
}

/// Go `TestInlineRegistryResolvesIDCollisions`.
#[test]
fn test_inline_registry_resolves_id_collisions() {
    let _guard = test_lock();
    reset_inline_registry();

    let first_id = register_image(
        42,
        Inline {
            png_data: b"first".to_vec(),
            ..Default::default()
        },
    );
    let second_id = register_image(
        42,
        Inline {
            png_data: b"second".to_vec(),
            ..Default::default()
        },
    );
    assert_eq!(first_id, 42);
    assert_eq!(second_id, 43);

    let first = registered_image(first_id).expect("first present");
    assert_eq!(first.png_data, b"first");
    let second = registered_image(second_id).expect("second present");
    assert_eq!(second.png_data, b"second");

    reset_inline_registry();
}

/// Go `TestRenderMarkersDisabledDoesNotReserveRows`. The switch is restored
/// before the assertion so a failure cannot leak disabled state into
/// parallel tests.
#[test]
fn test_render_markers_disabled_does_not_reserve_rows() {
    let _guard = test_lock();
    set_rendering_enabled(false);
    let markers = render_markers(
        &Inline {
            png_data: b"png".to_vec(),
            width: 10,
            height: 10,
            ..Default::default()
        },
        40,
    );
    set_rendering_enabled(true);
    assert!(markers.is_empty());
}

/// Go `TestCellSizePreservesAspectRatioWhenHeightIsCapped`.
#[test]
fn test_cell_size_preserves_aspect_ratio_when_height_is_capped() {
    let (cols, rows) = cell_size(
        &Inline {
            width: 1000,
            height: 1000,
            ..Default::default()
        },
        100,
    );
    assert_eq!((cols, rows), (40, 20));
}

/// Go `TestCellSizeUsesAvailableWidthForWideImage`.
#[test]
fn test_cell_size_uses_available_width_for_wide_image() {
    let (cols, rows) = cell_size(
        &Inline {
            width: 1600,
            height: 900,
            ..Default::default()
        },
        100,
    );
    assert_eq!((cols, rows), (60, 17));
}

/// Go `TestKittySequenceChunksLargePayload`.
#[test]
fn test_kitty_sequence_chunks_large_payload() {
    use base64::Engine as _;
    let data = vec![b'x'; 4096];
    let seq = kitty_sequence(&data, 10, 5);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&data);

    assert!(seq.contains("m=1"));
    assert!(seq.contains("\x1b_Gm=0;"));
    assert!(seq.contains(&encoded[..100]));
}

/// Go `TestFromBase64RejectsMalformedAndEmpty`.
#[test]
fn test_from_base64_rejects_malformed_and_empty() {
    assert!(from_base64("x", "image/png", "").is_none());
    assert!(from_base64("x", "image/png", "not-base64!!!").is_none());
}

/// Go `TestFromBase64RejectsOversizePayload`: one byte past
/// `base64.EncodedLen(MaxInlineBinarySize)`.
#[test]
fn test_from_base64_rejects_oversize_payload() {
    let encoded = "A".repeat(ruagent_core::chat::MAX_INLINE_BINARY_SIZE.div_ceil(3) * 4 + 1);
    assert!(from_base64("x", "image/png", &encoded).is_none());
}

/// Go `TestFromBase64RejectsWellFormedOversizePayload`:
/// `base64.EncodedLen(MaxInlineBinarySize+3)` well-formed all-`A` payload.
#[test]
fn test_from_base64_rejects_well_formed_oversize_payload() {
    let encoded = "A".repeat(ruagent_core::chat::MAX_INLINE_BINARY_SIZE.div_ceil(3) * 4);
    assert!(from_base64("x", "image/png", &encoded).is_none());
}
