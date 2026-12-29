//! Port of `pkg/ahphost/translate`: converts between the ruagent runtime
//! and AHP chat content — a turn's runtime events into chat actions,
//! agents' questions into input requests, and users' answers back.

mod elicitation;
mod turn;

#[cfg(test)]
mod turn_tests;

pub use elicitation::{input_request, Elicitation, TranslateError};
pub use turn::{
    client_tool_category, resume, Turn, OPTION_APPROVE, OPTION_APPROVE_ALWAYS, OPTION_DENY,
};
