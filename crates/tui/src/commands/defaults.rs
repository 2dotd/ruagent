//! Port of `docker-agent/pkg/tui/commands/defaults/commands.go`: the
//! built-in command-palette items (Session / Settings / Help / Feedback),
//! the dynamic Agent-Commands / MCP-Prompts / Skills categories, and the
//! argument-completion seams.
//!
//! DEVIATION (ledger): Go's `BuildCommandCategories` takes `*app.App`
//! directly; ruagent-tui cannot depend on ruagent-app, so it takes any
//! [`CommandCategoriesSource`] instead. The per-helper source traits mirror
//! Go's minimal `toolsetStatusSource` / `effortLevelsSource` /
//! `attachedFilesSource` interfaces so tests can stub them.

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_config::types::{Command, Commands};
use ruagent_core::context::Context;
use ruagent_runtime::runtime::mcp::PromptInfo;
use ruagent_support::effort::Level;
use ruagent_tools::skills::Skill;
use ruagent_tools::status::ToolsetStatus;

use crate::commands::{ArgumentCandidate, Category, Item};
use crate::components::toolcommon::truncate_text;
use crate::core::cmd_handler;
use crate::messages::{
    AgentCommandMsg, AskSideQuestionMsg, AttachFileMsg, ClearSessionMsg, CompactSessionMsg,
    CopyLastResponseToClipboardMsg, CopySessionToClipboardMsg, DropAttachedFileMsg, EvalSessionMsg,
    ExitSessionMsg, ExportSessionMsg, ForkSessionMsg, MCPPromptMsg, NewSessionMsg,
    OpenLoginDialogMsg, OpenLogoutDialogMsg, OpenModelPickerMsg, OpenSessionBrowserMsg,
    OpenSettingsDialogMsg, OpenURLMsg, RegenerateTitleMsg, RestartToolsetMsg, SendMsg,
    SetSessionTitleMsg, SetThinkingLevelMsg, ShowContextDialogMsg, ShowCostDialogMsg,
    ShowMCPPromptInputMsg, ShowPermissionsDialogMsg, ShowPlanBrowserMsg, ShowSkillsDialogMsg,
    ShowSnapshotsDialogMsg, ShowToolsDialogMsg, StartShellMsg, StartTourMsg, TogglePauseMsg,
    ToggleSessionStarMsg, ToggleYoloMsg, UndoSnapshotMsg,
};

/// Go `feedback.Link` (`pkg/feedback/feedback.go`).
const FEEDBACK_LINK: &str = "https://docker.qualtrics.com/jfe/form/SV_cNsCIg92nQemlfw";
/// Bug-report URL from Go `builtInFeedbackCommands`.
const BUG_REPORT_URL: &str = "https://github.com/docker/docker-agent/issues/new/choose";
/// Go `chatgpt.ProviderName` (`pkg/chatgpt/chatgpt.go`).
const CHATGPT_PROVIDER: &str = "chatgpt";

fn built_in_session_commands() -> Vec<Item> {
    vec![
        Item {
            id: "session.clear".to_string(),
            label: "Clear".to_string(),
            slash_command: "/clear".to_string(),
            description: "Clear the current tab and start a new session".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ClearSessionMsg))),
            ..Default::default()
        },
        Item {
            id: "session.attach".to_string(),
            label: "Attach".to_string(),
            slash_command: "/attach".to_string(),
            description: "Attach a file to your message (usage: /attach [path])".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(AttachFileMsg {
                    file_path: arg.to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.compact".to_string(),
            label: "Compact".to_string(),
            slash_command: "/compact".to_string(),
            description:
                "Summarize the current conversation (usage: /compact [additional instructions])"
                    .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(CompactSessionMsg {
                    additional_prompt: arg.to_string(),
                    ..Default::default()
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.clipboard".to_string(),
            label: "Copy".to_string(),
            slash_command: "/copy".to_string(),
            description: "Copy the current conversation to the clipboard".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| {
                cmd_handler(CopySessionToClipboardMsg)
            })),
            ..Default::default()
        },
        Item {
            id: "session.copy_last_response".to_string(),
            label: "Copy Last Response".to_string(),
            slash_command: "/copy-last".to_string(),
            description: "Copy the last assistant message to the clipboard".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| {
                cmd_handler(CopyLastResponseToClipboardMsg)
            })),
            ..Default::default()
        },
        Item {
            id: "session.undo".to_string(),
            label: "Undo".to_string(),
            slash_command: "/undo".to_string(),
            description: "Restore file changes from the latest snapshot".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(UndoSnapshotMsg))),
            ..Default::default()
        },
        Item {
            id: "session.snapshots".to_string(),
            label: "Snapshots".to_string(),
            slash_command: "/snapshots".to_string(),
            description: "List captured snapshots".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ShowSnapshotsDialogMsg))),
            ..Default::default()
        },
        Item {
            id: "session.context".to_string(),
            label: "Context".to_string(),
            slash_command: "/context".to_string(),
            description: "Show what is consuming the context window, by category".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ShowContextDialogMsg))),
            ..Default::default()
        },
        Item {
            id: "session.drop".to_string(),
            label: "Drop".to_string(),
            slash_command: "/drop".to_string(),
            description: "Remove an attached file from the session context (usage: /drop [path])"
                .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                let arg = arg.trim();
                if !arg.is_empty() {
                    return cmd_handler(DropAttachedFileMsg {
                        path: arg.to_string(),
                    });
                }
                // Without an argument, the /context dialog is the inventory
                // from which attachments can be reviewed and dropped.
                cmd_handler(ShowContextDialogMsg)
            })),
            ..Default::default()
        },
        Item {
            id: "session.cost".to_string(),
            label: "Cost".to_string(),
            slash_command: "/cost".to_string(),
            description: "Show detailed cost breakdown for this session".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ShowCostDialogMsg))),
            ..Default::default()
        },
        Item {
            id: "session.effort".to_string(),
            label: "Effort".to_string(),
            slash_command: "/effort".to_string(),
            description: "Set the reasoning effort of the current model (usage: /effort [level])"
                .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(SetThinkingLevelMsg {
                    level: arg.trim().to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.eval".to_string(),
            label: "Eval".to_string(),
            slash_command: "/eval".to_string(),
            description: "Create an evaluation report (usage: /eval [filename])".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(EvalSessionMsg {
                    filename: arg.to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.fork".to_string(),
            label: "Fork".to_string(),
            slash_command: "/fork".to_string(),
            description: "Fork the current session into a new tab".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ForkSessionMsg))),
            ..Default::default()
        },
        Item {
            id: "session.btw".to_string(),
            label: "By the way".to_string(),
            slash_command: "/btw".to_string(),
            description:
                "Ask a side question without affecting the conversation (usage: /btw [question])"
                    .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(AskSideQuestionMsg {
                    question: arg.trim().to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.exit".to_string(),
            label: "Exit".to_string(),
            slash_command: "/exit".to_string(),
            description: "Exit the application".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ExitSessionMsg))),
            ..Default::default()
        },
        Item {
            id: "session.quit".to_string(),
            label: "Quit".to_string(),
            slash_command: "/quit".to_string(),
            description: "Quit the application (alias for /exit)".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ExitSessionMsg))),
            ..Default::default()
        },
        Item {
            id: "session.q".to_string(),
            label: "Quit".to_string(),
            slash_command: "/q".to_string(),
            hidden: true,
            description: "Quit the application (alias for /exit)".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ExitSessionMsg))),
            ..Default::default()
        },
        Item {
            id: "session.export".to_string(),
            label: "Export".to_string(),
            slash_command: "/export".to_string(),
            description: "Export the session as HTML (usage: /export [filename])".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(ExportSessionMsg {
                    filename: arg.to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.login".to_string(),
            label: "Login".to_string(),
            slash_command: "/login".to_string(),
            description: "Sign in to a supported model provider (usage: /login [provider])"
                .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(OpenLoginDialogMsg {
                    provider: arg.trim().to_string(),
                })
            })),
            complete_argument: Some(Arc::new(login_provider_candidates)),
            ..Default::default()
        },
        Item {
            id: "session.logout".to_string(),
            label: "Logout".to_string(),
            slash_command: "/logout".to_string(),
            description:
                "Sign out locally from a supported model provider (usage: /logout [provider])"
                    .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(OpenLogoutDialogMsg {
                    provider: arg.trim().to_string(),
                })
            })),
            complete_argument: Some(Arc::new(login_provider_candidates)),
            ..Default::default()
        },
        Item {
            id: "session.model".to_string(),
            label: "Model".to_string(),
            slash_command: "/model".to_string(),
            description: "Change the model for the current agent".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(OpenModelPickerMsg))),
            ..Default::default()
        },
        Item {
            id: "session.new".to_string(),
            label: "New".to_string(),
            slash_command: "/new".to_string(),
            description: "Start a new conversation (usage: /new [dir])".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(NewSessionMsg {
                    working_dir: arg.trim().to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.pause".to_string(),
            label: "Pause".to_string(),
            slash_command: "/pause".to_string(),
            description: "Pause/resume the runtime loop after the current request".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(TogglePauseMsg))),
            ..Default::default()
        },
        Item {
            id: "session.permissions".to_string(),
            label: "Permissions".to_string(),
            slash_command: "/permissions".to_string(),
            description: "Show tool permission rules for this session".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ShowPermissionsDialogMsg))),
            ..Default::default()
        },
        Item {
            id: "session.plans".to_string(),
            label: "Plans".to_string(),
            slash_command: "/plans".to_string(),
            description: "Browse and manage shared plans and this session's plan".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ShowPlanBrowserMsg))),
            ..Default::default()
        },
        Item {
            id: "session.history".to_string(),
            label: "Sessions".to_string(),
            slash_command: "/sessions".to_string(),
            description: "Browse and load past sessions".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(OpenSessionBrowserMsg))),
            ..Default::default()
        },
        Item {
            id: "session.shell".to_string(),
            label: "Shell".to_string(),
            slash_command: "/shell".to_string(),
            description: "Start a shell".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(StartShellMsg))),
            ..Default::default()
        },
        Item {
            id: "session.star".to_string(),
            label: "Star".to_string(),
            slash_command: "/star".to_string(),
            description: "Toggle star on current session".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| {
                cmd_handler(ToggleSessionStarMsg::default())
            })),
            ..Default::default()
        },
        Item {
            id: "session.tools".to_string(),
            label: "Tools".to_string(),
            slash_command: "/tools".to_string(),
            description: "Show every toolset (with lifecycle state) and the tools they expose"
                .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ShowToolsDialogMsg))),
            ..Default::default()
        },
        Item {
            id: "session.skills".to_string(),
            label: "Skills".to_string(),
            slash_command: "/skills".to_string(),
            description: "List skills available to the current agent".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ShowSkillsDialogMsg))),
            ..Default::default()
        },
        Item {
            id: "session.toolset.restart".to_string(),
            label: "Restart Toolset".to_string(),
            slash_command: "/toolset-restart".to_string(),
            description:
                "Force a supervisor-driven restart of one toolset (usage: /toolset-restart <name>)"
                    .to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                cmd_handler(RestartToolsetMsg {
                    name: arg.trim().to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.title".to_string(),
            label: "Title".to_string(),
            slash_command: "/title".to_string(),
            description: "Set or regenerate session title (usage: /title [new title])".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg: &str| {
                let arg = arg.trim();
                if arg.is_empty() {
                    // No argument: regenerate title
                    return cmd_handler(RegenerateTitleMsg);
                }
                // With argument: set title
                cmd_handler(SetSessionTitleMsg {
                    title: arg.to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "session.yolo".to_string(),
            label: "Yolo".to_string(),
            slash_command: "/yolo".to_string(),
            description: "Toggle automatic approval of tool calls".to_string(),
            category: "Session".to_string(),
            immediate: true,
            execute: Some(Arc::new(|_arg: &str| cmd_handler(ToggleYoloMsg))),
            ..Default::default()
        },
    ]
}

fn built_in_settings_commands() -> Vec<Item> {
    vec![Item {
        id: "settings.open".to_string(),
        label: "Settings".to_string(),
        slash_command: "/settings".to_string(),
        description: "Manage appearance, behavior, and notification preferences".to_string(),
        category: "Settings".to_string(),
        immediate: true,
        execute: Some(Arc::new(|_arg: &str| cmd_handler(OpenSettingsDialogMsg))),
        ..Default::default()
    }]
}

fn built_in_help_commands() -> Vec<Item> {
    vec![Item {
        id: "help.getting-started".to_string(),
        label: "Getting Started Tour".to_string(),
        slash_command: "/getting-started".to_string(),
        description: "Learn docker agent by doing, a 2-minute interactive tour".to_string(),
        category: "Help".to_string(),
        immediate: true,
        execute: Some(Arc::new(|_arg: &str| cmd_handler(StartTourMsg))),
        ..Default::default()
    }]
}

fn built_in_feedback_commands() -> Vec<Item> {
    vec![
        Item {
            id: "feedback.feedback".to_string(),
            label: "Give Feedback".to_string(),
            description: "Provide feedback about docker agent".to_string(),
            category: "Feedback".to_string(),
            execute: Some(Arc::new(|_arg: &str| {
                cmd_handler(OpenURLMsg {
                    url: FEEDBACK_LINK.to_string(),
                })
            })),
            ..Default::default()
        },
        Item {
            id: "feedback.bug".to_string(),
            label: "Report Bug".to_string(),
            description: "Report a bug or issue".to_string(),
            category: "Feedback".to_string(),
            execute: Some(Arc::new(|_arg: &str| {
                cmd_handler(OpenURLMsg {
                    url: BUG_REPORT_URL.to_string(),
                })
            })),
            ..Default::default()
        },
    ]
}

/// Returns items that are not hidden (Go `visibleOnly`).
fn visible_only(items: &[Item]) -> Vec<Item> {
    items.iter().filter(|item| !item.hidden).cloned().collect()
}

/// Returns items sorted alphabetically by label (Go `sortByLabel`). Go uses
/// the unstable `slices.SortFunc` over `strings.Compare(ToLower, ToLower)`;
/// the stable [`Vec::sort_by_key`] with the same key only differs in tie
/// order, which no Go test observes.
fn sort_by_label(mut items: Vec<Item>) -> Vec<Item> {
    items.sort_by_key(|item| item.label.to_lowercase());
    items
}

/// Go `snapshotCommandIDs`: the set of IDs that depend on the snapshot
/// feature. They are stripped from the palette and the slash-command parser
/// when snapshots are turned off.
const SNAPSHOT_COMMAND_IDS: [&str; 2] = ["session.undo", "session.snapshots"];

/// Returns items whose IDs are not in `ids` (Go `removeByIDs`).
fn remove_by_ids(items: Vec<Item>, ids: &[&str]) -> Vec<Item> {
    items
        .into_iter()
        .filter(|item| !ids.contains(&item.id.as_str()))
        .collect()
}

/// Builds the command-palette / slash-command [`Item`] for a single agent
/// command (Go `newAgentCommandItem`). SlashCommand and Immediate are set so
/// the command dispatches from the keyboard (not only from the palette);
/// Execute forwards the slash command, with any argument appended, to the
/// agent as an [`AgentCommandMsg`].
fn new_agent_command_item(command_name: &str, cmd: &Command) -> Item {
    let command_name = command_name.to_string();
    Item {
        id: format!("agent.command.{command_name}"),
        label: command_name.clone(),
        description: truncate_text(&cmd.display_text(), 60),
        category: "Agent Commands".to_string(),
        slash_command: format!("/{command_name}"),
        immediate: true,
        execute: Some(Arc::new(move |arg: &str| {
            let mut input = format!("/{command_name}");
            let arg = arg.trim();
            if !arg.is_empty() {
                input.push(' ');
                input.push_str(arg);
            }
            cmd_handler(AgentCommandMsg { command: input })
        })),
        ..Default::default()
    }
}

/// Builds the command-palette / slash-command [`Item`] for a single MCP
/// prompt (Go `newMCPPromptItem`). SlashCommand and Immediate are set so the
/// prompt dispatches from the keyboard (not only from the palette dialog);
/// Execute maps a non-empty argument string to the prompt's first declared
/// argument, and otherwise runs with empty arguments (no required args) or
/// opens the input dialog (a required argument is missing).
fn new_mcp_prompt_item(prompt_name: &str, prompt_info: PromptInfo) -> Item {
    // Build description with argument info
    let mut description = prompt_info.description.clone();
    if !prompt_info.arguments.is_empty() {
        // Count required arguments
        let required_count = prompt_info
            .arguments
            .iter()
            .filter(|arg| arg.required)
            .count();
        if required_count > 0 {
            if !description.is_empty() {
                description.push(' ');
            }
            if required_count == 1 {
                description.push_str("(1 required arg)");
            } else {
                description.push_str(&format!("({required_count} required args)"));
            }
        }
    }

    // Truncate long descriptions to fit on one line
    let description = truncate_text(&description, 55);

    let prompt_name = prompt_name.to_string();
    Item {
        id: format!("mcp.prompt.{prompt_name}"),
        label: prompt_name.clone(),
        description,
        category: "MCP Prompts".to_string(),
        slash_command: format!("/{prompt_name}"),
        immediate: true,
        execute: Some(Arc::new(move |arg: &str| {
            let arg = arg.trim();

            // Slash command with argument: map to the first declared prompt
            // argument.
            if !arg.is_empty() && !prompt_info.arguments.is_empty() {
                return cmd_handler(MCPPromptMsg {
                    prompt_name: prompt_name.clone(),
                    arguments: HashMap::from([(
                        prompt_info.arguments[0].name.clone(),
                        arg.to_string(),
                    )]),
                });
            }

            // No arg provided (palette click or slash with no arg): original
            // behavior.
            let has_required_args = prompt_info.arguments.iter().any(|a| a.required);

            if !has_required_args {
                // Execute prompt with empty arguments
                return cmd_handler(MCPPromptMsg {
                    prompt_name: prompt_name.clone(),
                    arguments: HashMap::new(),
                });
            }
            // Show parameter input dialog for prompts with required arguments
            cmd_handler(ShowMCPPromptInputMsg {
                prompt_name: prompt_name.clone(),
                prompt_info: Some(Box::new(prompt_info.clone())),
            })
        })),
        ..Default::default()
    }
}

/// The minimal surface [`toolset_restart_candidates`] needs (Go
/// `toolsetStatusSource`). The application satisfies it; tests can supply a
/// stub instead of constructing a full application.
pub trait ToolsetStatusSource: Send + Sync {
    fn current_agent_toolset_statuses(&self) -> Vec<ToolsetStatus>;
}

/// Returns one [`ArgumentCandidate`] per toolset of the current agent, in
/// declaration order, deduplicated by name (preferring the restartable entry
/// when duplicate names disagree — display names are not guaranteed unique,
/// mirroring runtime.RestartToolset's own matching). Non-restartable
/// toolsets are marked disabled rather than omitted, so the popup teaches
/// users the full toolset inventory and why a restart isn't offered for some
/// of them (Go `toolsetRestartCandidates`).
fn toolset_restart_candidates(source: &dyn ToolsetStatusSource) -> Vec<ArgumentCandidate> {
    let statuses = source.current_agent_toolset_statuses();
    let mut by_name: HashMap<String, ToolsetStatus> = HashMap::with_capacity(statuses.len());
    let mut order: Vec<String> = Vec::with_capacity(statuses.len());
    for s in &statuses {
        if s.name.is_empty() {
            continue;
        }
        let is_new = !by_name.contains_key(&s.name);
        let existing_restartable = by_name.get(&s.name).is_some_and(|e| e.restartable);
        if is_new {
            by_name.insert(s.name.clone(), s.clone());
            order.push(s.name.clone());
        } else if !existing_restartable && s.restartable {
            by_name.insert(s.name.clone(), s.clone());
        }
    }

    let mut candidates = Vec::with_capacity(order.len());
    for name in order {
        let Some(s) = by_name.get(&name) else {
            continue;
        };
        let kind = if s.kind.is_empty() {
            "Built-in"
        } else {
            &s.kind
        };
        candidates.push(ArgumentCandidate {
            label: s.name.clone(),
            description: format!("{kind} · {}", s.state),
            disabled: !s.restartable,
        });
    }
    candidates
}

/// Wires the toolset-name argument completer onto the `/toolset-restart`
/// item (Go `attachToolsetRestartCompletion`). Attached post-hoc (rather than
/// inline in [`built_in_session_commands`]) so that function stays free of
/// any status-source dependency.
fn attach_toolset_restart_completion(items: &mut [Item], source: Arc<dyn ToolsetStatusSource>) {
    for item in items.iter_mut() {
        if item.id != "session.toolset.restart" {
            continue;
        }
        item.complete_argument = Some(Arc::new(move || {
            toolset_restart_candidates(source.as_ref())
        }));
        return;
    }
}

/// The minimal surface [`effort_candidates`] needs (Go
/// `effortLevelsSource`). The application satisfies it; tests can supply a
/// stub instead of constructing a full application.
pub trait EffortLevelsSource: Send + Sync {
    fn current_agent_thinking_levels(&self, ctx: &Context) -> Vec<Level>;
}

/// Returns one [`ArgumentCandidate`] per thinking-effort level the current
/// agent's active model supports, in the source's canonical order (Go
/// `effortCandidates`). Unlike [`toolset_restart_candidates`], unsupported
/// levels are never listed (let alone disabled): SetAgentThinkingLevel
/// hard-rejects any level outside this set, so offering it would
/// complete-then-fail. A source with no resolvable levels (remote runtime,
/// non-reasoning model) yields no candidates, and the popup simply doesn't
/// open.
///
/// DEVIATION (ledger): Go wraps the context with
/// `harness.WithNonBlockingDiscovery(ctx)` here; the Rust harness has no
/// such option yet, so the context is passed through unchanged and the
/// discovery policy belongs to the source implementation.
fn effort_candidates(ctx: &Context, source: &dyn EffortLevelsSource) -> Vec<ArgumentCandidate> {
    let levels = source.current_agent_thinking_levels(ctx);
    levels
        .into_iter()
        .map(|level| ArgumentCandidate {
            label: level.as_str().to_string(),
            ..Default::default()
        })
        .collect()
}

/// Wires the effort-level argument completer onto the `/effort` item (Go
/// `attachEffortCompletion`). Attached post-hoc (rather than inline in
/// [`built_in_session_commands`]) so that function stays free of any
/// effort-levels-source dependency. `ctx` is the long-lived TUI context,
/// closed over by the completer so it can re-resolve the model on every
/// call.
fn attach_effort_completion(items: &mut [Item], ctx: Context, source: Arc<dyn EffortLevelsSource>) {
    for item in items.iter_mut() {
        if item.id != "session.effort" {
            continue;
        }
        item.complete_argument = Some(Arc::new(move || effort_candidates(&ctx, source.as_ref())));
        return;
    }
}

/// The minimal surface [`drop_candidates`] needs (Go
/// `attachedFilesSource`). The application satisfies it; tests can supply a
/// stub instead of constructing a full application.
pub trait AttachedFilesSource: Send + Sync {
    fn attached_files(&self) -> Vec<String>;
}

/// Returns one [`ArgumentCandidate`] per file currently attached to the
/// session, in attachment order (Go `dropCandidates`). Labels are the exact
/// recorded (absolute) paths: completing them hits the exact-match branch of
/// resolveAttachedFile, and paths containing spaces stay safe because the
/// completion Value carries the full command line, not just the label. Every
/// attached file is droppable, so disabled never applies here.
fn drop_candidates(source: &dyn AttachedFilesSource) -> Vec<ArgumentCandidate> {
    source
        .attached_files()
        .into_iter()
        .map(|path| ArgumentCandidate {
            label: path,
            ..Default::default()
        })
        .collect()
}

/// Wires the attached-file argument completer onto the `/drop` item (Go
/// `attachDropCompletion`). Attached post-hoc (rather than inline in
/// [`built_in_session_commands`]) so that function stays free of any
/// attached-files-source dependency.
fn attach_drop_completion(items: &mut [Item], source: Arc<dyn AttachedFilesSource>) {
    for item in items.iter_mut() {
        if item.id != "session.drop" {
            continue;
        }
        item.complete_argument = Some(Arc::new(move || drop_candidates(source.as_ref())));
        return;
    }
}

/// Returns the providers supported by `/login` for slash-command argument
/// completion (Go `loginProviderCandidates`). Today only ChatGPT (legacy
/// Codex OAuth) is implemented.
fn login_provider_candidates() -> Vec<ArgumentCandidate> {
    vec![ArgumentCandidate {
        label: CHATGPT_PROVIDER.to_string(),
        description: "ChatGPT account (legacy Codex OAuth)".to_string(),
        ..Default::default()
    }]
}

/// The command-palette entries the active agent contributes beyond the
/// built-ins (Go `app.App.CurrentAgentCommands`).
pub trait AgentCommandsSource: Send + Sync {
    fn current_agent_commands(&self, ctx: &Context) -> Commands;
}

/// The MCP prompts of the active agent (Go `app.App.CurrentMCPPrompts`).
pub trait McpPromptsSource: Send + Sync {
    fn current_mcp_prompts(&self, ctx: &Context) -> HashMap<String, PromptInfo>;
}

/// The skills available to the active agent (Go
/// `app.App.CurrentAgentSkills`).
pub trait AgentSkillsSource: Send + Sync {
    fn current_agent_skills(&self, ctx: &Context) -> Vec<Skill>;
}

/// Whether automatic snapshots are active (Go `app.App.SnapshotsEnabled`).
pub trait SnapshotsSource: Send + Sync {
    fn snapshots_enabled(&self) -> bool;
}

/// Everything [`build_command_categories`] needs from the application. Go
/// takes `*app.App` directly; ruagent-tui cannot depend on ruagent-app, so
/// the application (or a test double) implements this instead. The
/// per-helper traits above mirror Go's minimal source interfaces.
pub trait CommandCategoriesSource:
    ToolsetStatusSource
    + EffortLevelsSource
    + AttachedFilesSource
    + AgentCommandsSource
    + McpPromptsSource
    + AgentSkillsSource
    + SnapshotsSource
{
}

impl<T> CommandCategoriesSource for T where
    T: ToolsetStatusSource
        + EffortLevelsSource
        + AttachedFilesSource
        + AgentCommandsSource
        + McpPromptsSource
        + AgentSkillsSource
        + SnapshotsSource
{
}

/// Builds the list of command categories for the command palette (Go
/// `BuildCommandCategories`).
pub fn build_command_categories<S>(ctx: &Context, source: Arc<S>) -> Vec<Category>
where
    S: CommandCategoriesSource + 'static,
{
    // Get session commands and filter based on model capabilities
    let mut session_commands = built_in_session_commands();
    if !source.snapshots_enabled() {
        session_commands = remove_by_ids(session_commands, &SNAPSHOT_COMMAND_IDS);
    }
    attach_toolset_restart_completion(&mut session_commands, source.clone());
    attach_effort_completion(&mut session_commands, ctx.clone(), source.clone());
    attach_drop_completion(&mut session_commands, source.clone());

    let mut categories = vec![Category {
        name: "Session".to_string(),
        commands: session_commands,
    }];

    let agent_commands = source.current_agent_commands(ctx);
    if !agent_commands.is_empty() {
        let items: Vec<Item> = agent_commands
            .iter()
            .map(|(name, cmd)| new_agent_command_item(name, cmd))
            .collect();

        categories.push(Category {
            name: "Agent Commands".to_string(),
            commands: items,
        });
    }

    let mcp_prompts = source.current_mcp_prompts(ctx);
    if !mcp_prompts.is_empty() {
        let mcp_commands: Vec<Item> = mcp_prompts
            .iter()
            .map(|(name, info)| new_mcp_prompt_item(name, info.clone()))
            .collect();

        categories.push(Category {
            name: "MCP Prompts".to_string(),
            commands: mcp_commands,
        });
    }

    // Add skill commands if skills are enabled for the current agent
    let skills_list = source.current_agent_skills(ctx);
    if !skills_list.is_empty() {
        let skill_commands: Vec<Item> = skills_list
            .iter()
            .map(|skill| {
                let skill_name = skill.name.clone();
                Item {
                    id: format!("skill.{skill_name}"),
                    label: skill_name.clone(),
                    description: truncate_text(&skill.description, 55),
                    category: "Skills".to_string(),
                    slash_command: format!("/{skill_name}"),
                    immediate: true,
                    execute: Some(Arc::new(move |arg: &str| {
                        let mut input = format!("/{skill_name}");
                        let arg = arg.trim();
                        if !arg.is_empty() {
                            input.push(' ');
                            input.push_str(arg);
                        }
                        cmd_handler(SendMsg {
                            content: input,
                            bypass_queue: true,
                            ..Default::default()
                        })
                    })),
                    ..Default::default()
                }
            })
            .collect();

        categories.push(Category {
            name: "Skills".to_string(),
            commands: skill_commands,
        });
    }

    // Settings, Help, and Feedback are always last, in that order.
    categories.push(Category {
        name: "Settings".to_string(),
        commands: built_in_settings_commands(),
    });
    categories.push(Category {
        name: "Help".to_string(),
        commands: built_in_help_commands(),
    });
    categories.push(Category {
        name: "Feedback".to_string(),
        commands: built_in_feedback_commands(),
    });

    // Filter out hidden commands and sort by label in all categories.
    for category in &mut categories {
        let visible = visible_only(&category.commands);
        category.commands = sort_by_label(visible);
        // All defaults use core.CmdHandler. Custom commands may perform I/O.
        for item in &mut category.commands {
            item.message_only = true;
        }
    }

    categories
}

#[cfg(test)]
#[path = "defaults_tests.rs"]
mod defaults_tests;
