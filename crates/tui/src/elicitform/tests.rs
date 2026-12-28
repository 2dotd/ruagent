use serde_json::json;

use super::*;

// TestDefaultAnswer (field_test.go)
#[test]
fn default_answer_cases() {
    assert_eq!(
        default_answer(&Field {
            field_type: FieldType::Boolean,
            default: Some(json!(true)),
            ..Default::default()
        }),
        Answer {
            bool_val: true,
            ..Default::default()
        }
    );
    assert_eq!(
        default_answer(&Field {
            field_type: FieldType::Enum,
            enum_values: vec!["a".to_string(), "b".to_string()],
            default: Some(json!("b")),
            ..Default::default()
        }),
        Answer {
            choice: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        default_answer(&Field {
            field_type: FieldType::Enum,
            enum_values: vec!["a".to_string()],
            default: Some(json!("zzz")),
            ..Default::default()
        }),
        Answer::default()
    );
    assert_eq!(
        default_answer(&Field {
            field_type: FieldType::MultiSelect,
            enum_values: vec!["a".to_string(), "b".to_string()],
            default: Some(json!(["b"])),
            ..Default::default()
        }),
        Answer {
            checked: vec![false, true],
            ..Default::default()
        }
    );
    assert_eq!(
        default_answer(&Field {
            field_type: FieldType::Integer,
            default: Some(json!(42)),
            ..Default::default()
        }),
        Answer {
            text: "42".to_string(),
            ..Default::default()
        }
    );
    assert_eq!(
        default_answer(&Field {
            field_type: FieldType::String,
            ..Default::default()
        }),
        Answer::default()
    );
}

// TestCollect (field_test.go)
#[test]
fn collect_cases() {
    let fields = vec![
        Field {
            name: "name".to_string(),
            field_type: FieldType::String,
            required: true,
            ..Default::default()
        },
        Field {
            name: "age".to_string(),
            field_type: FieldType::Integer,
            has_minimum: true,
            minimum: 0.0,
            ..Default::default()
        },
        Field {
            name: "secret".to_string(),
            field_type: FieldType::String,
            format: "password".to_string(),
            ..Default::default()
        },
        Field {
            name: "ok".to_string(),
            field_type: FieldType::Boolean,
            ..Default::default()
        },
        Field {
            name: "color".to_string(),
            field_type: FieldType::Enum,
            enum_values: vec!["red".to_string(), "blue".to_string()],
            ..Default::default()
        },
        Field {
            name: "pets".to_string(),
            field_type: FieldType::MultiSelect,
            enum_values: vec!["cat".to_string(), "dog".to_string()],
            min_items: 1,
            ..Default::default()
        },
    ];

    // valid answers
    let answers = [
        Answer {
            text: "  Ada ".to_string(),
            ..Default::default()
        },
        Answer {
            text: "36".to_string(),
            ..Default::default()
        },
        Answer {
            text: " pw ".to_string(),
            ..Default::default()
        },
        Answer {
            bool_val: true,
            ..Default::default()
        },
        Answer {
            choice: 1,
            ..Default::default()
        },
        Answer {
            checked: vec![true, false],
            ..Default::default()
        },
    ];
    let (content, errs, first) = collect(&fields, |i| answers[i].clone());
    assert_eq!(first, None);
    assert!(errs.is_empty());
    let mut expected = BTreeMap::new();
    expected.insert("name".to_string(), json!("Ada"));
    expected.insert("age".to_string(), json!(36));
    expected.insert("secret".to_string(), json!(" pw "));
    expected.insert("ok".to_string(), json!(true));
    expected.insert("color".to_string(), json!("blue"));
    expected.insert("pets".to_string(), json!(["cat"]));
    assert_eq!(content, expected);

    // reports every invalid field
    let bad_answers = [
        Answer::default(),
        Answer {
            text: "-1".to_string(),
            ..Default::default()
        },
        Answer::default(),
        Answer::default(),
        Answer {
            choice: 0,
            ..Default::default()
        },
        Answer {
            checked: vec![false, false],
            ..Default::default()
        },
    ];
    let (content, errs, first) = collect(&fields, |i| bad_answers[i].clone());
    assert_eq!(first, Some(0));
    let mut expected_errs = HashMap::new();
    expected_errs.insert(0, "This field is required".to_string());
    expected_errs.insert(1, "Must be at least 0".to_string());
    expected_errs.insert(5, "Select at least 1".to_string());
    assert_eq!(errs, expected_errs);
    assert!(!content.contains_key("secret"));
}

// TestFreeForm (field_test.go)
#[test]
fn free_form_cases() {
    assert_eq!(free_form("   "), None);
    let mut expected = BTreeMap::new();
    expected.insert("response".to_string(), json!("yes"));
    assert_eq!(free_form(" yes "), Some(expected));
}

// TestParseSchema (schema_test.go)
#[test]
fn parse_schema_cases() {
    let cases: Vec<(&str, Option<Value>, Vec<Field>)> = vec![
        ("nil schema", None, vec![]),
        ("empty schema", Some(json!({})), vec![]),
        (
            "schema with string property",
            Some(json!({
                "type": "object",
                "properties": {
                    "username": {
                        "type": "string",
                        "description": "Your username"
                    }
                }
            })),
            vec![Field {
                name: "username".to_string(),
                field_type: FieldType::String,
                description: "Your username".to_string(),
                ..Default::default()
            }],
        ),
        (
            "schema with required fields",
            Some(json!({
                "type": "object",
                "properties": {
                    "email": {"type": "string", "description": "Your email address"},
                    "name": {"type": "string", "description": "Your name"}
                },
                "required": ["email"]
            })),
            vec![
                Field {
                    name: "email".to_string(),
                    field_type: FieldType::String,
                    description: "Your email address".to_string(),
                    required: true,
                    ..Default::default()
                },
                Field {
                    name: "name".to_string(),
                    field_type: FieldType::String,
                    description: "Your name".to_string(),
                    required: false,
                    ..Default::default()
                },
            ],
        ),
        (
            "schema with boolean property",
            Some(json!({
                "type": "object",
                "properties": {
                    "remember_me": {
                        "type": "boolean",
                        "description": "Remember this device",
                        "default": true
                    }
                }
            })),
            vec![Field {
                name: "remember_me".to_string(),
                field_type: FieldType::Boolean,
                description: "Remember this device".to_string(),
                default: Some(json!(true)),
                ..Default::default()
            }],
        ),
        (
            "schema with number property",
            Some(json!({
                "type": "object",
                "properties": {
                    "count": {
                        "type": "integer",
                        "description": "Number of items",
                        "default": 10.0
                    }
                }
            })),
            vec![Field {
                name: "count".to_string(),
                field_type: FieldType::Integer,
                description: "Number of items".to_string(),
                default: Some(json!(10.0)),
                ..Default::default()
            }],
        ),
        (
            "schema with enum property",
            Some(json!({
                "type": "object",
                "properties": {
                    "color": {
                        "type": "string",
                        "description": "Choose a color",
                        "enum": ["red", "green", "blue"]
                    }
                }
            })),
            vec![Field {
                name: "color".to_string(),
                field_type: FieldType::Enum,
                description: "Choose a color".to_string(),
                enum_values: vec!["red".into(), "green".into(), "blue".into()],
                ..Default::default()
            }],
        ),
        (
            "schema with multiple properties sorted",
            Some(json!({
                "type": "object",
                "properties": {
                    "zebra": {"type": "string"},
                    "apple": {"type": "string"},
                    "required_field": {"type": "string"}
                },
                "required": ["required_field"]
            })),
            vec![
                Field {
                    name: "required_field".to_string(),
                    field_type: FieldType::String,
                    required: true,
                    ..Default::default()
                },
                Field {
                    name: "apple".to_string(),
                    field_type: FieldType::String,
                    required: false,
                    ..Default::default()
                },
                Field {
                    name: "zebra".to_string(),
                    field_type: FieldType::String,
                    required: false,
                    ..Default::default()
                },
            ],
        ),
        (
            "schema with property title used for display",
            Some(json!({
                "type": "object",
                "properties": {
                    "user_email": {
                        "type": "string",
                        "title": "Email Address",
                        "description": "Your email"
                    }
                }
            })),
            vec![Field {
                name: "user_email".to_string(),
                title: "Email Address".to_string(),
                field_type: FieldType::String,
                description: "Your email".to_string(),
                ..Default::default()
            }],
        ),
        (
            "primitive string schema with title",
            Some(json!({
                "type": "string",
                "title": "Display Name",
                "description": "Your display name",
                "minLength": 3,
                "maxLength": 50,
                "default": "user@example.com"
            })),
            vec![Field {
                name: "Display Name".to_string(),
                title: "Display Name".to_string(),
                field_type: FieldType::String,
                description: "Your display name".to_string(),
                required: true,
                default: Some(json!("user@example.com")),
                min_length: 3,
                max_length: 50,
                ..Default::default()
            }],
        ),
        (
            "primitive string schema without title",
            Some(json!({
                "type": "string",
                "description": "Enter a value"
            })),
            vec![Field {
                name: "value".to_string(),
                field_type: FieldType::String,
                description: "Enter a value".to_string(),
                required: true,
                ..Default::default()
            }],
        ),
        (
            "primitive boolean schema",
            Some(json!({
                "type": "boolean",
                "title": "Accept Terms",
                "default": true
            })),
            vec![Field {
                name: "Accept Terms".to_string(),
                title: "Accept Terms".to_string(),
                field_type: FieldType::Boolean,
                required: true,
                default: Some(json!(true)),
                ..Default::default()
            }],
        ),
        (
            "primitive integer schema",
            Some(json!({
                "type": "integer",
                "title": "Age",
                "default": 25.0
            })),
            vec![Field {
                name: "Age".to_string(),
                title: "Age".to_string(),
                field_type: FieldType::Integer,
                required: true,
                default: Some(json!(25.0)),
                ..Default::default()
            }],
        ),
        (
            "schema with titled single select",
            Some(json!({
                "type": "object",
                "properties": {
                    "color": {
                        "type": "string",
                        "oneOf": [
                            {"const": "r", "title": "Red", "description": "Warm"},
                            {"const": "b", "title": "Blue"},
                            {"const": "g"}
                        ]
                    }
                }
            })),
            vec![Field {
                name: "color".to_string(),
                field_type: FieldType::Enum,
                enum_values: vec!["r".into(), "b".into(), "g".into()],
                enum_titles: vec!["Red".into(), "Blue".into(), "g".into()],
                enum_descriptions: vec!["Warm".into(), "".into(), "".into()],
                ..Default::default()
            }],
        ),
        (
            "schema with multiselect enum",
            Some(json!({
                "type": "object",
                "properties": {
                    "pets": {
                        "type": "array",
                        "title": "Pets",
                        "items": {"type": "string", "enum": ["cat", "dog", "fish"]},
                        "default": ["dog"],
                        "minItems": 1,
                        "maxItems": 2
                    }
                }
            })),
            vec![Field {
                name: "pets".to_string(),
                title: "Pets".to_string(),
                field_type: FieldType::MultiSelect,
                enum_values: vec!["cat".into(), "dog".into(), "fish".into()],
                default: Some(json!(["dog"])),
                min_items: 1,
                max_items: 2,
                ..Default::default()
            }],
        ),
        (
            "schema with titled multiselect",
            Some(json!({
                "type": "object",
                "properties": {
                    "pets": {
                        "type": "array",
                        "items": {
                            "anyOf": [
                                {"const": "cat", "title": "Cat", "description": "Purrs"},
                                {"const": "dog", "title": "Dog"}
                            ]
                        }
                    }
                }
            })),
            vec![Field {
                name: "pets".to_string(),
                field_type: FieldType::MultiSelect,
                enum_values: vec!["cat".into(), "dog".into()],
                enum_titles: vec!["Cat".into(), "Dog".into()],
                enum_descriptions: vec!["Purrs".into(), "".into()],
                ..Default::default()
            }],
        ),
        (
            "array without choices stays a text field",
            Some(json!({
                "type": "object",
                "properties": {
                    "tags": {"type": "array", "items": {"type": "string"}}
                }
            })),
            vec![Field {
                name: "tags".to_string(),
                field_type: FieldType::Other("array".to_string()),
                ..Default::default()
            }],
        ),
    ];

    for (name, schema, expected) in cases {
        let fields = parse_schema(schema.as_ref());
        assert_eq!(fields, expected, "case {name}");
    }
}

// TestGetCompiledPattern (validation_test.go)
#[test]
fn compiled_pattern_cases() {
    let pattern = "^test-[0-9]+$";
    let c1 = get_compiled_pattern(pattern).unwrap();
    let c2 = get_compiled_pattern(pattern).unwrap();
    assert!(Arc::ptr_eq(&c1, &c2));

    assert!(get_compiled_pattern("[invalid(regex").is_err());

    let c3 = get_compiled_pattern("^[A-Z]{3}-[0-9]{4}$").unwrap();
    assert!(c3.is_match("ABC-1234"));
    assert!(!c3.is_match("abc-1234"));
    assert!(!c3.is_match("ABCD-1234"));
}

// TestValidateStringField (validation_test.go)
#[test]
fn validate_string_field_cases() {
    let cases = [
        ("valid string no constraints", "hello", Field::default(), true),
        (
            "minLength fails",
            "hi",
            Field {
                min_length: 5,
                ..Default::default()
            },
            false,
        ),
        (
            "minLength passes",
            "hello world",
            Field {
                min_length: 5,
                ..Default::default()
            },
            true,
        ),
        (
            "maxLength fails",
            "abcd",
            Field {
                max_length: 3,
                ..Default::default()
            },
            false,
        ),
        (
            "maxLength passes",
            "abc",
            Field {
                max_length: 3,
                ..Default::default()
            },
            true,
        ),
        (
            "lengths count characters not bytes",
            "héé",
            Field {
                min_length: 3,
                max_length: 3,
                ..Default::default()
            },
            true,
        ),
        (
            "invalid email format",
            "not-an-email",
            Field {
                format: "email".into(),
                ..Default::default()
            },
            false,
        ),
        (
            "valid email format",
            "test@example.com",
            Field {
                format: "email".into(),
                ..Default::default()
            },
            true,
        ),
        (
            "invalid uri format",
            "not-a-url",
            Field {
                format: "uri".into(),
                ..Default::default()
            },
            false,
        ),
        (
            "valid uri format",
            "https://example.com/path",
            Field {
                format: "uri".into(),
                ..Default::default()
            },
            true,
        ),
        (
            "invalid date format",
            "2024/01/15",
            Field {
                format: "date".into(),
                ..Default::default()
            },
            false,
        ),
        (
            "valid date format",
            "2024-01-15",
            Field {
                format: "date".into(),
                ..Default::default()
            },
            true,
        ),
        (
            "invalid date-time format",
            "2024-01-15",
            Field {
                format: "date-time".into(),
                ..Default::default()
            },
            false,
        ),
        (
            "valid date-time format",
            "2024-01-15T10:30:00Z",
            Field {
                format: "date-time".into(),
                ..Default::default()
            },
            true,
        ),
        (
            "unknown format is permissive",
            "anything",
            Field {
                format: "custom-unknown-format".into(),
                ..Default::default()
            },
            true,
        ),
        (
            "pattern fails",
            "abc123",
            Field {
                pattern: "^[A-Z]+$".into(),
                ..Default::default()
            },
            false,
        ),
        (
            "pattern passes",
            "ABC",
            Field {
                pattern: "^[A-Z]+$".into(),
                ..Default::default()
            },
            true,
        ),
        (
            "invalid pattern returns false",
            "test",
            Field {
                pattern: "[invalid(regex".into(),
                ..Default::default()
            },
            false,
        ),
    ];

    for (name, val, field, expected) in cases {
        assert_eq!(validate_string(val, &field).is_ok(), expected, "case {name}");
    }
}

// TestValidateNumberField (validation_test.go)
#[test]
fn validate_number_field_cases() {
    let cases = [
        (
            "valid number no constraints",
            42.5,
            Field {
                field_type: FieldType::Number,
                ..Default::default()
            },
            true,
        ),
        (
            "minimum fails",
            5.0,
            Field {
                field_type: FieldType::Number,
                minimum: 10.0,
                has_minimum: true,
                ..Default::default()
            },
            false,
        ),
        (
            "minimum passes",
            15.0,
            Field {
                field_type: FieldType::Number,
                minimum: 10.0,
                has_minimum: true,
                ..Default::default()
            },
            true,
        ),
        (
            "maximum fails",
            150.0,
            Field {
                field_type: FieldType::Number,
                maximum: 100.0,
                has_maximum: true,
                ..Default::default()
            },
            false,
        ),
        (
            "maximum passes",
            50.0,
            Field {
                field_type: FieldType::Number,
                maximum: 100.0,
                has_maximum: true,
                ..Default::default()
            },
            true,
        ),
        (
            "within range",
            50.0,
            Field {
                field_type: FieldType::Number,
                minimum: 10.0,
                maximum: 100.0,
                has_minimum: true,
                has_maximum: true,
                ..Default::default()
            },
            true,
        ),
        (
            "outside range - below",
            5.0,
            Field {
                field_type: FieldType::Number,
                minimum: 10.0,
                maximum: 100.0,
                has_minimum: true,
                has_maximum: true,
                ..Default::default()
            },
            false,
        ),
        (
            "outside range - above",
            150.0,
            Field {
                field_type: FieldType::Number,
                minimum: 10.0,
                maximum: 100.0,
                has_minimum: true,
                has_maximum: true,
                ..Default::default()
            },
            false,
        ),
        (
            "boundary - exact minimum",
            10.0,
            Field {
                field_type: FieldType::Number,
                minimum: 10.0,
                has_minimum: true,
                ..Default::default()
            },
            true,
        ),
        (
            "boundary - exact maximum",
            100.0,
            Field {
                field_type: FieldType::Number,
                maximum: 100.0,
                has_maximum: true,
                ..Default::default()
            },
            true,
        ),
    ];

    for (name, val, field, expected) in cases {
        assert_eq!(validate_number(val, &field).is_ok(), expected, "case {name}");
    }
}

// TestValidateFormat (validation_test.go)
#[test]
fn validate_format_cases() {
    let cases = [
        ("empty format always valid", "anything", "", true),
        ("valid email", "test@example.com", "email", true),
        ("invalid email - no @", "testexample.com", "email", false),
        (
            "valid uri with path",
            "https://example.com/path?query=1",
            "uri",
            true,
        ),
        ("invalid uri - no scheme", "example.com", "uri", false),
        ("valid date", "2024-12-25", "date", true),
        ("invalid date - wrong format", "25/12/2024", "date", false),
        (
            "valid datetime",
            "2024-12-25T14:30:00Z",
            "date-time",
            true,
        ),
        ("invalid datetime - no time", "2024-12-25", "date-time", false),
        ("unknown format is permissive", "any value", "unknown-format", true),
    ];

    for (name, val, format, expected) in cases {
        assert_eq!(validate_format(val, format).is_ok(), expected, "case {name}");
    }
}
