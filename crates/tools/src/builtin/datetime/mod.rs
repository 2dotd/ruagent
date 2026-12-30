//! Port of `pkg/tools/builtin/datetime`: the current date and time in a
//! model-chosen Go time layout. Tool-name constants are frozen API.
//!
//! Deviations (see `docs/port/tools.md`):
//! - Go's `time.LoadLocation` + embedded `time/tzdata` → `jiff` reading the
//!   system zoneinfo database (no bundled tzdb, so Windows hosts without a
//!   zoneinfo directory only know `UTC` and `Local`).
//! - Go's `time.Local` → the IANA name the OS reports (`iana-time-zone`),
//!   falling back to the fixed offset chrono reports for that instant.
//! - The `js`/WASM `localTime` variant (`local_js.go`) is not ported: there
//!   is no browser build of this crate.

mod layout;

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use jiff::tz::{Offset, TimeZone};
use jiff::{Timestamp, ZonedDateTime};
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::new_handler;

/// Go `ToolNameGetDatetime`.
pub const TOOL_NAME_GET_DATETIME: &str = "get_datetime";

type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

/// Go `Args`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Args {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub timezone: String,
}

/// Go `tools.MustSchemaFor[Args]()`.
pub fn args_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "format": {
                "description": "Go time layout using the reference Mon Jan 2 15:04:05 MST 2006. Examples: 2006-01-02 for date, 15:04:05 for time, 2006-01-02T15:04:05Z07:00 for RFC3339 datetime, Monday, January 2, 2006 for a long date. Use Go layouts, not strftime or YYYY-MM-DD tokens.",
                "type": "string"
            },
            "timezone": {
                "description": "Optional IANA timezone, e.g. Europe/Paris, America/New_York, or UTC. Omit or use Local for the host's local timezone.",
                "type": "string"
            }
        },
        "required": ["format"],
        "type": "object"
    })
}

/// Go `ToolSet`.
pub struct DatetimeToolSet {
    now: Clock,
}

impl DatetimeToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Arc::new(Timestamp::now),
        })
    }

    /// Go `CreateToolSet` (registry entry point).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }

    #[cfg(test)]
    fn with_clock(now: Clock) -> Self {
        Self { now }
    }

    /// Go `get`.
    pub(crate) fn get(&self, a: &Args) -> ToolCallResult {
        if a.format.trim().is_empty() {
            return ToolCallResult::error(
                "Error: format is required; use a Go time layout such as 2006-01-02 or 15:04:05.",
            );
        }
        let tz = if a.timezone.is_empty() || a.timezone == "Local" {
            None
        } else {
            match load_location(&a.timezone) {
                Ok(tz) => Some(tz),
                Err(e) => {
                    return ToolCallResult::error(format!(
                        "Error: invalid timezone {:?}: {e}",
                        a.timezone
                    ))
                }
            }
        };
        let now = (self.now)();
        let zoned = match tz {
            Some(tz) => now.to_zoned_datetime(tz),
            None => local_time(now),
        };
        ToolCallResult::success(layout::format(&zoned, &a.format))
    }
}

/// Go `time.LoadLocation`: `UTC` is built in; names that could escape the
/// zoneinfo directory are refused before any lookup.
fn load_location(name: &str) -> std::result::Result<TimeZone, String> {
    if name == "UTC" {
        return Ok(TimeZone::UTC);
    }
    let escapes = name.split(['/', '\\']).any(|seg| seg == "..")
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\0');
    if escapes {
        return Err("time: invalid location name".into());
    }
    TimeZone::get(name).map_err(|_| format!("unknown time zone {name}"))
}

/// Go `localTime` (`local_js.go`): the browser's IANA zone, else the
/// `Date` offset at `now` (a fixed zone, as Go's WASM `time.Local` is).
#[cfg(target_family = "wasm")]
fn local_time(now: Timestamp) -> ZonedDateTime {
    if let Some(tz) = browser_location() {
        return now.to_zoned_datetime(tz);
    }
    let date = js_sys::Date::new(&js_sys::wasm_bindgen::JsValue::from_f64(
        now.as_millisecond() as f64,
    ));
    let offset_minutes = date.get_timezone_offset() as i32;
    let offset = Offset::from_seconds(-offset_minutes * 60).unwrap_or(Offset::UTC);
    now.to_zoned_datetime(TimeZone::fixed(offset))
}

/// Go `browserLocation`: `Intl` may be missing or throw in restricted hosts,
/// so every step goes through `Reflect` and yields `None` on failure.
#[cfg(target_family = "wasm")]
fn browser_location() -> Option<TimeZone> {
    use js_sys::wasm_bindgen::{JsCast as _, JsValue};
    use js_sys::{Array, Function, Reflect};

    let intl = Reflect::get(&js_sys::global(), &JsValue::from_str("Intl")).ok()?;
    if !intl.is_object() {
        return None;
    }
    let ctor = Reflect::get(&intl, &JsValue::from_str("DateTimeFormat"))
        .ok()?
        .dyn_into::<Function>()
        .ok()?;
    let format = Reflect::apply(&ctor, &intl, &Array::new()).ok()?;
    let resolved = Reflect::get(&format, &JsValue::from_str("resolvedOptions"))
        .ok()?
        .dyn_into::<Function>()
        .ok()?;
    let options = Reflect::apply(&resolved, &format, &Array::new()).ok()?;
    let zone = Reflect::get(&options, &JsValue::from_str("timeZone"))
        .ok()?
        .as_string()?;
    if zone.is_empty() || zone == "Local" {
        return None;
    }
    load_location(&zone).ok()
}

/// Go `localTime` (`local_native.go`): the host's local zone.
#[cfg(not(target_family = "wasm"))]
fn local_time(now: Timestamp) -> ZonedDateTime {
    if let Ok(name) = iana_time_zone::get_timezone() {
        if let Ok(tz) = TimeZone::get(&name) {
            return now.to_zoned_datetime(tz);
        }
    }
    let secs = chrono::DateTime::from_timestamp(now.as_second(), 0)
        .map(|utc| {
            use chrono::Offset as _;
            utc.with_timezone(&chrono::Local)
                .offset()
                .fix()
                .local_minus_utc()
        })
        .unwrap_or(0);
    let offset = Offset::from_seconds(secs).unwrap_or(Offset::UTC);
    now.to_zoned_datetime(TimeZone::fixed(offset))
}

impl Instructable for DatetimeToolSet {
    fn instructions(&self) -> String {
        r#"## Date and Time

Call get_datetime to obtain the current date, time, or datetime rather than guessing.
Choose format using Go's reference time: Mon Jan 2 15:04:05 MST 2006.
Examples: "2006-01-02" (date), "15:04:05" (time), "2006-01-02T15:04:05Z07:00" (datetime).
Do not use strftime directives or YYYY-MM-DD tokens. The result is the formatted string only.
Timezone defaults to the host's local timezone; set timezone to an IANA name or UTC when needed."#
            .to_string()
    }
}

#[async_trait]
impl ToolSet for DatetimeToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let now = Arc::clone(&self.now);
        let handler = new_handler(args_schema(), move |_ctx, a: Args| {
            let ts = DatetimeToolSet {
                now: Arc::clone(&now),
            };
            async move { Ok(ts.get(&a)) }
        });
        Ok(vec![Tool {
            name: TOOL_NAME_GET_DATETIME.into(),
            category: "datetime".into(),
            description: "Obtain the current date, time, or datetime in the chosen Go time layout, optionally in a specific timezone. Returns only the formatted string. Read-only, no side effects.".into(),
            parameters: args_schema(),
            output_schema: json!({"type": "string"}),
            handler: Some(handler),
            allow_repeated_calls: true,
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                title: "Date and Time".into(),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "datetime_tests.rs"]
mod tests;
