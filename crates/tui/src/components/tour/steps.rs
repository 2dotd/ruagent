//! Port of `docker-agent/pkg/tui/components/tour/steps.go`: the scripted
//! steps and their message-matching checks. The card copy is rendered by the
//! TUI itself (deterministic, no tokens); only the actions the user performs
//! go through the real agent.

use ruagent_runtime::runtime::ResumeType;

use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::toolconfirmation::RuntimeResumeMsg;
use crate::messages;
use crate::tea::Msg;

use super::Step;

/// Returns the tour's scripted steps (`buildSteps`).
pub(super) fn build_steps() -> Vec<Step> {
    vec![
        Step {
            title: "Talk to your agent",
            body: "This is a conversation, not a form. Plain language works.",
            action: "Type anything in the chat and press Enter. Try \"write a haiku about containers\".",
            check: Some(check_message_sent),
            celebrate: "Message away. The reply streams in live.",
        },
        Step {
            title: "Tools run with your OK",
            body: "Agents get real work done with tools: shell, files, fetch. Anything with side effects waits for your approval.",
            action: "Ask \"run ls in the shell\" and approve the tool call. (Ctrl+y toggles yolo: auto-approve)",
            check: Some(check_tool_call_approved),
            celebrate: "That's the approval flow. You decide what runs.",
        },
        Step {
            title: "One menu for everything",
            body: "The command palette holds every feature: searchable, nothing to memorize.",
            action: "Press Ctrl+k and look around. (Esc closes it)",
            check: Some(check_palette_opened),
            celebrate: "You found the control room.",
        },
        Step {
            title: "Slash commands",
            body: "Prefer typing? Slash commands are the shortcut: /model, /sessions, /theme, /compact…",
            action: "Try /model to see and switch the current model.",
            check: Some(check_slash_command_used),
            celebrate: "Slash commands unlocked.",
        },
        Step {
            title: "Agents are just YAML",
            body: concat!(
                "The agent you're talking to is one YAML file: a model, instructions, and tools.\n\n",
                "Build your own:\n  docker agent new\n\n",
                "Or run one from an OCI registry:\n  docker agent run myorg/agent:tag",
            ),
            action: "",
            check: None,
            celebrate: "",
        },
        Step {
            title: "🎉 You're all set",
            body: concat!(
                "Where to go from here:\n\n",
                "  Ctrl+h            every key binding\n",
                "  /getting-started  replay this tour\n\n",
                "Something to tell us? Ctrl+k → \"Give Feedback\".",
            ),
            action: "",
            check: None,
            celebrate: "",
        },
    ]
}

/// Matches the user sending a regular chat message (slash commands don't
/// count; they have their own step).
fn check_message_sent(msg: &Msg) -> bool {
    let Some(send) = msg.downcast_ref::<messages::SendMsg>() else {
        return false;
    };
    let content = send.content.trim();
    !content.is_empty() && !content.starts_with('/')
}

/// Matches the user approving the pending tool call in the confirmation
/// dialog, whatever the approval scope (once, always this tool, all tools).
/// Rejections and tools that run without confirmation don't count: the step
/// completes at the moment the user validates a tool call, not before.
fn check_tool_call_approved(msg: &Msg) -> bool {
    let Some(resume) = msg.downcast_ref::<RuntimeResumeMsg>() else {
        return false;
    };
    matches!(
        resume.request.kind,
        ResumeType::Approve
            | ResumeType::ApproveTool
            | ResumeType::ApproveBalanced
            | ResumeType::ApproveAutonomous
    )
}

/// Matches the command palette actually opening, which covers every way to
/// reach it (Ctrl+k or a status-bar click).
fn check_palette_opened(msg: &Msg) -> bool {
    msg.downcast_ref::<OpenDialogMsg>()
        .is_some_and(|open| open.model.is_command_palette())
}

/// Matches the messages produced by the slash commands the step suggests. The
/// command palette can emit them too; either way the user learned a
/// discoverable path to the feature.
fn check_slash_command_used(msg: &Msg) -> bool {
    msg.is::<messages::OpenModelPickerMsg>()
        || msg.is::<messages::OpenSessionBrowserMsg>()
        || msg.is::<messages::OpenThemePickerMsg>()
        || msg.is::<messages::ShowToolsDialogMsg>()
        || msg.is::<messages::ShowCostDialogMsg>()
}
