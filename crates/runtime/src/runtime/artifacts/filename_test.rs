//! Port of docker-agent `pkg/runtime/artifacts/filename_test.go`.

use ruagent_core::chat::MediaDelta;

use super::generated_media_prompt_filename::MAX_EXPLICIT_OUTPUT_FILENAME_BYTES;
use super::*;

/// Pins the strict explicit-naming grammar: a known cue phrase followed by
/// one quoted/backticked/unquoted filename with a known image extension,
/// exactly one candidate, bounded and control-character validated.
/// Comparative references, input-file mentions, and ambiguous prompts must
/// extract nothing.
#[test]
fn test_extract_explicit_output_filename() {
    let at_bound_name = format!(
        "{}.png",
        "a".repeat(MAX_EXPLICIT_OUTPUT_FILENAME_BYTES - ".png".len())
    );

    let tests: Vec<(&str, String, Option<&str>)> = vec![
        ("live repro prompt", "Generate an image as sunshine.jpg".to_string(), Some("sunshine.jpg")),
        ("of-phrase live repro prompt", "Generate an image of a red panda coding at a terminal as assets/red-panda-terminal.jpg".to_string(), Some("assets/red-panda-terminal.jpg")),
        ("of-phrase with quoted name", "draw a picture of my dog as `pets/rex holiday.png`".to_string(), Some("pets/rex holiday.png")),
        ("of-phrase across a sentence boundary is not a second candidate", "Generate an image of a cat. Save it as x.png".to_string(), Some("x.png")),
        ("of-phrase across a newline is not a second candidate", "Generate an image of a cat\nSave it as x.png".to_string(), Some("x.png")),
        ("of-phrase across a CRLF is not a second candidate", "Generate an image of a cat\r\nSave it as x.png".to_string(), Some("x.png")),
        ("of-phrase conjunction into a save-it-as cue dedupes to one candidate", "make a logo of a wolf and save it as logo.png".to_string(), Some("logo.png")),
        ("image-noun conjunction into a save-it-as cue dedupes to one candidate", "Generate an image of a cat and save it as cat.png".to_string(), Some("cat.png")),
        ("save as", "please save as cat.png".to_string(), Some("cat.png")),
        ("save it as", "make a logo and save it as logo.png".to_string(), Some("logo.png")),
        ("name it", "name it banner.webp".to_string(), Some("banner.webp")),
        ("call it", "call it pic.jpeg".to_string(), Some("pic.jpeg")),
        ("verb anchor with 'the'", "create the logo as logo.png".to_string(), Some("logo.png")),
        ("verb anchor without article", "regenerate image as fixed.png".to_string(), Some("fixed.png")),
        ("verb anchor with quoted name", r#"draw a picture as "my sun.png""#.to_string(), Some("my sun.png")),
        ("save to subdir", "save to images/out.png".to_string(), Some("images/out.png")),
        ("write to", "write to pics/x.png".to_string(), Some("pics/x.png")),
        ("output to", "output to result.png".to_string(), Some("result.png")),
        ("filename colon", "filename: sunset.png".to_string(), Some("sunset.png")),
        ("filename equals", "filename=sunset.png".to_string(), Some("sunset.png")),
        ("filename spaced equals", "filename = sunset.png".to_string(), Some("sunset.png")),
        ("double-quoted with space", r#"save it as "my picture.png""#.to_string(), Some("my picture.png")),
        ("single-quoted", "name it 'logo.webp'".to_string(), Some("logo.webp")),
        ("backticked subdir", "save it as `pics/cat.png`".to_string(), Some("pics/cat.png")),
        ("trailing sentence punctuation", "save it as sunshine.jpg.".to_string(), Some("sunshine.jpg")),
        ("trailing comma", "make an image as sunshine.jpg, please".to_string(), Some("sunshine.jpg")),
        ("uppercase cue and extension", "Save As PHOTO.JPG".to_string(), Some("PHOTO.JPG")),
        ("traversal is a valid untrusted candidate", "save to ../evil.png".to_string(), Some("../evil.png")),
        ("absolute is a valid untrusted candidate", "write to /tmp/out.png".to_string(), Some("/tmp/out.png")),
        ("exactly at the byte bound", format!("save as {at_bound_name}"), Some(at_bound_name.as_str())),
        ("input-file mention is not a cue", "add a border to photo.jpg".to_string(), None),
        ("comparative 'same style as' is a reference, not output intent", "Generate an image in the same style as sunshine.jpg".to_string(), None),
        ("comparative inside an of-phrase is a reference, not output intent", "Generate an image of a cat in the same style as old-render.png".to_string(), None),
        ("'like' inside an of-phrase is a reference, not output intent", "Generate an image of a panda just like my avatar as panda.png".to_string(), None),
        ("of-phrase without an 'as' cue", "Generate an image of assets/red-panda-terminal.jpg".to_string(), None),
        ("comparative 'same background as' is a reference, not output intent", "Make a banner with the same background as assets/bg.png".to_string(), None),
        ("comparative 'exact palette as' is a reference, not output intent", "Generate an image with the exact palette as sunshine.jpg".to_string(), None),
        ("comparative 'identical colors as' is a reference, not output intent", "Generate an image with identical colors as assets/ref.png".to_string(), None),
        ("'exact palette' inside an of-phrase is a reference, not output intent", "Generate an image of a beach with the exact palette as sunshine.jpg".to_string(), None),
        ("'identical colors' inside an of-phrase is a reference, not output intent", "Generate an image of a beach with identical colors as assets/ref.png".to_string(), None),
        ("comparative 'as tall as' inside an of-phrase is a reference, not output intent", "Generate an image of a tower as tall as tree.png".to_string(), None),
        ("attribute prepositions in an of-phrase subject are conservatively rejected", "Generate an image of a cat in a hat as cat-hat.png".to_string(), None),
        ("'the one called' references an existing file", "Generate an image similar to the one called old-render.png".to_string(), None),
        ("'called' without imperative output context", "an image called loop.gif".to_string(), None),
        ("bare 'as' without a generation-verb anchor", "as sunshine.jpg, please".to_string(), None),
        ("comparative 'as wide as' after a media noun", "make the image as wide as banner.png".to_string(), None),
        ("plural noun breaks the verb anchor", "generate images such as sunset.png".to_string(), None),
        ("plain filename mention without cue", "here is photo.jpg".to_string(), None),
        ("no filename at all", "generate an image of a sunset".to_string(), None),
        ("prose 'as' without a filename", "make it as good as new".to_string(), None),
        ("cue with non-image extension", r#"save as "notes.txt""#.to_string(), None),
        ("cue with bare word", "call it Bob".to_string(), None),
        ("extension only", "save it as .png".to_string(), None),
        ("quoted extension only", r#"call it ".png""#.to_string(), None),
        ("two candidates are ambiguous", "save it as a.png and call it b.png".to_string(), None),
        ("duplicate candidates are still ambiguous", "save as x.png, yes save as x.png".to_string(), None),
        ("distinct of-phrase and cue candidates are ambiguous", "Generate an image of a dog as dog.png and save it as cat.png".to_string(), None),
        ("same name at distinct occurrences is still ambiguous", "make an image of a sun as sun.png and save it as sun.png".to_string(), None),
        ("control character in name", "save as bad\x01name.png".to_string(), None),
        // Go case "invalid UTF-8 in name" is N/A: a Rust &str cannot hold invalid UTF-8.
        ("over the byte bound", format!("save as {}.png", "a".repeat(MAX_EXPLICIT_OUTPUT_FILENAME_BYTES)), None),
        ("empty prompt", "".to_string(), None),
    ];

    for (name, prompt, want) in tests {
        assert_eq!(
            want.map(str::to_string),
            extract_explicit_output_filename(&prompt),
            "{name}"
        );
    }
}

fn delta(requested_path: &str) -> MediaDelta {
    MediaDelta {
        requested_path: requested_path.into(),
        ..Default::default()
    }
}

/// Pins the fallback's guard conditions: exactly one blob, still unnamed
/// after marker pairing, unambiguous prompt.
#[test]
fn test_apply_user_prompt_requested_path() {
    // names the single unnamed blob
    let mut media = vec![MediaDelta {
        name: "provider".into(),
        ..Default::default()
    }];
    apply_user_prompt_requested_path(&mut media, "Generate an image as sunshine.jpg");
    assert_eq!("sunshine.jpg", media[0].requested_path);

    // a marker-named blob keeps its path
    let mut media = vec![delta("marker.png")];
    apply_user_prompt_requested_path(&mut media, "Generate an image as sunshine.jpg");
    assert_eq!(
        "marker.png", media[0].requested_path,
        "marker precedence must win over the prompt"
    );

    // multi-blob turns get no fallback
    let mut media = vec![delta(""), delta("")];
    apply_user_prompt_requested_path(&mut media, "Generate an image as sunshine.jpg");
    assert!(media[0].requested_path.is_empty());
    assert!(media[1].requested_path.is_empty());

    // partially marker-named multi-blob turns get no fallback
    let mut media = vec![delta("named.png"), delta("")];
    apply_user_prompt_requested_path(&mut media, "Generate an image as sunshine.jpg");
    assert!(media[1].requested_path.is_empty());

    // ambiguous prompt leaves the blob unnamed
    let mut media = vec![delta("")];
    apply_user_prompt_requested_path(&mut media, "save as a.png or save as b.png");
    assert!(media[0].requested_path.is_empty());

    // comparative reference leaves the blob unnamed
    let mut media = vec![delta("")];
    apply_user_prompt_requested_path(
        &mut media,
        "Generate an image in the same style as sunshine.jpg",
    );
    assert!(media[0].requested_path.is_empty());
}
