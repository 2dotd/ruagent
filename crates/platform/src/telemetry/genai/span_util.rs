//! Shared span plumbing: every GenAI span starts from the context's parent,
//! carries its OTel context back to the caller, and records errors the same
//! way.

use std::borrow::Cow;
use std::error::Error as StdError;

use opentelemetry::global;
use opentelemetry::trace::{SpanKind, Status, TraceContextExt, Tracer};
use opentelemetry::{Array, KeyValue, StringValue, Value};
use ruagent_core::Context;

use super::context::{parent, OtelParent};
use super::errors::classify_error;

/// Go `instrumentationName`.
pub const INSTRUMENTATION_NAME: &str = "github.com/docker/docker-agent/pkg/telemetry/genai";

/// Go `attribute.StringSlice`.
pub fn string_slice(key: &'static str, values: &[String]) -> KeyValue {
    KeyValue::new(
        key,
        Value::Array(Array::String(
            values.iter().cloned().map(StringValue::from).collect(),
        )),
    )
}

/// A started span: the OTel context holding it, for children and updates.
#[derive(Debug, Clone)]
pub(crate) struct Handle {
    pub(crate) cx: opentelemetry::Context,
}

/// Go `tracer.Start(ctx, name, WithSpanKind, WithAttributes)`.
pub(crate) fn start(
    ctx: &Context,
    name: impl Into<Cow<'static, str>>,
    kind: SpanKind,
    attrs: Vec<KeyValue>,
) -> (Context, Handle) {
    start_with_tracer(ctx, INSTRUMENTATION_NAME, name, kind, attrs)
}

pub(crate) fn start_with_tracer(
    ctx: &Context,
    tracer_name: &'static str,
    name: impl Into<Cow<'static, str>>,
    kind: SpanKind,
    attrs: Vec<KeyValue>,
) -> (Context, Handle) {
    let parent_cx = parent(ctx);
    let tracer = global::tracer(tracer_name);
    let span = tracer
        .span_builder(name)
        .with_kind(kind)
        .with_attributes(attrs)
        .start_with_context(&tracer, &parent_cx);
    let cx = parent_cx.with_span(span);
    (ctx.with_value(OtelParent(cx.clone())), Handle { cx })
}

impl Handle {
    pub(crate) fn set(&self, attrs: Vec<KeyValue>) {
        self.cx.span().set_attributes(attrs);
    }

    /// Go `span.RecordError` + `SetStatus(codes.Error, …)` + `error.type`.
    /// With content capture off only the class is recorded: error text can
    /// quote the request.
    pub(crate) fn record_error(
        &self,
        err: &(dyn StdError + 'static),
        err_type: &str,
        capture_off: bool,
    ) -> String {
        let err_type = if err_type.is_empty() {
            classify_error(err)
        } else {
            err_type.to_owned()
        };
        let span = self.cx.span();
        if capture_off {
            span.set_status(Status::error(err_type.clone()));
        } else {
            span.record_error(err);
            span.set_status(Status::error(err.to_string()));
        }
        span.set_attribute(KeyValue::new("error.type", err_type.clone()));
        err_type
    }

    pub(crate) fn end(&self) {
        self.cx.span().end();
    }
}
