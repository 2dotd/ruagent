# `crates/acp` (`ruagent-acp`)

Owner: `ru-eval`. Ports docker-agent `pkg/acp` (6.2k LOC, 40 test files, 361 test funcs) and the transport layer of `github.com/coder/acp-go-sdk` that it is built on.

## Pinned protocol revision

- Go SDK: `github.com/coder/acp-go-sdk v0.13.5` (docker-agent `go.mod`).
- ACP schema: **v0.13.5** (`schema/version` in the SDK), **protocol version 1** (`meta.json` `version`).
- The schema files the SDK generates from are vendored in `crates/acp/schema/` (`schema.json`, `meta.json`, `schema.unstable.json`, `meta.unstable.json`) for type checks and golden tests.

### Why not the `agent-client-protocol` crate

crates.io has `agent-client-protocol` 5.10.0 on `agent-client-protocol-schema` 1.26.x (Dec 2026). That is a different, newer schema line than the Go SDK's v0.13.5, and docker-agent uses unstable v0.13.5 shapes (`session/delete`, `elicitation/create`, `logout`). Wire compatibility with the Go server matters more than reuse, so the SDK is ported by hand (`ruagent_acp::sdk`): JSON-RPC connection, errors, extension methods, and only the protocol types `pkg/acp` uses, with field names and order taken from the pinned schema and the Go SDK's `types_gen.go`.

## Structure (Go → Rust)

| Go | Rust | State |
|---|---|---|
| acp-go-sdk `errors.go` | `sdk::errors` | done |
| acp-go-sdk `connection.go` (line-delimited JSON-RPC 2.0, `$/cancel_request`, ordered notification queue with response watermark barrier, drain on disconnect) | `sdk::connection` | next |
| acp-go-sdk `extensions.go` | `sdk::extensions` | next |
| acp-go-sdk `types_gen.go`, `constants_gen.go`, `helpers*.go` (subset) | `sdk::types` | todo |
| acp-go-sdk `agent_gen.go` (agent-side dispatch), `client_gen.go` (client side, tests only) | `sdk::agent`, `sdk::client` | todo |
| `agent.go`, `run.go`, `registry.go` | `agent`, `run`, `registry` | todo |
| `authentication.go`, `commands.go`, `configuration.go`, `content.go`, `delete.go`, `elicitation*.go`, `filesystem.go`, `lifecycle.go`, `list.go`, `mcp.go`, `message_ids.go`, `outcome.go`, `replay.go`, `resume.go`, `steering.go`, `terminal*.go`, `toolcall.go`, `tool_lifecycle.go`, `tool_name.go`, `tracing.go`, `usage.go`, `pathcase_*.go` | one module per file, same names | todo |

## Patterns

- `acp.Agent` interface → `sdk::agent::Agent` trait (async, one method per ACP agent method); optional Go interfaces (`AgentLoader`, `ExtensionMethodHandler`) → separate traits checked through capability methods.
- `context.Context` → `ruagent_core::Context` (`CancellationToken`); inbound request cancellation (`$/cancel_request`) cancels the handler's child context.
- Goroutine per inbound request / one notification worker → `tokio::spawn` per request and one task draining a bounded `mpsc` (1024, overflow closes the connection like Go).
- Runtime: code against the frozen `ruagent_runtime::Runtime` trait and `runtime::Event`. Team loading (`teamloader.LoadWithConfig` with the ACP toolset registry) is a `TeamLoader` seam until `crates/teamloader` lands.
- Tests: `tokio::io::duplex` pipes for stdio, a Rust client-side connection as the peer, paused time instead of `synctest`.

## Dependencies still missing (Rust)

- `crates/teamloader` (`LoadWithConfig`, `WithToolsetRegistry`, defaults): seam.
- `tools` filesystem/shell tool-name constants and wrappable toolsets (`FilesystemToolset` intercepts by tool name): to request from `ru-tools-mcp`.
- `session` SQLite store from `crates/runtime`; `modelcatalog`; `telemetry/genai`, `promptattach`, `upstream`, `js` (unassigned).

## Deviations

None yet.

## Test ledger

### acp-go-sdk (transport, ported with the SDK)

| Go file | Go test | Rust test | Status |
|---|---|---|---|
| connection_cancel_test.go | TestConnectionInboundCancelRequest_CancelsHandler | | pending |
| connection_cancel_test.go | TestConnectionInboundCancelRequest_CanonicalizesEquivalentIDs | | pending |
| connection_cancel_test.go | TestConnectionInboundCancelRequest_CanonicalizesEquivalentNumericIDs | | pending |
| connection_cancel_test.go | TestCanonicalJSONRPCIDKey_LargeNumericIDsDoNotCollide | | pending |
| connection_cancel_test.go | TestCanonicalJSONRPCIDKey_NumericRepresentationsMatch | | pending |
| connection_cancel_test.go | TestCanonicalJSONRPCIDKey_RejectsOversizedExponent | | pending |
| connection_cancel_test.go | TestConnectionResponseID_CanonicalizesEquivalentNumericRepresentations | | pending |
| connection_cancel_test.go | TestConnectionInboundCancelRequest_ImmediateCancelNoRace | | pending |
| connection_cancel_test.go | TestConnectionOutboundCancelRequest_SendsNotification | | pending |
| connection_cancel_test.go | TestConnectionOutboundRequestTimeout_ReturnsInternalError | | pending |
| connection_cancel_test.go | TestConnectionOutboundCancelRequest_DoesNotBlockWhenPeerStopsReading | | pending |
| connection_cancel_test.go | TestConnectionSendCancelRequest_BoundsPendingQueue | | pending |
| connection_cancel_test.go | TestConnectionWaitForResponse_PeerDisconnectWinsOverDerivedContextCancel | | pending |
| connection_notification_barrier_test.go | TestSendRequest_WaitsForPreResponseNotification | | pending |
| connection_notification_barrier_test.go | TestSendRequest_DoesNotWaitForPostResponseNotification | | pending |
| connection_notification_barrier_test.go | TestSendRequest_ConcurrentRequestsDoNotPanic | | pending |
| connection_notification_barrier_test.go | TestLoadSession_NotificationReplayOrdering | | pending |
| connection_notification_barrier_test.go | TestShutdownDrainsNotifications_WithBarrier | | pending |
| acp_test.go | TestConnectionHandlesErrorsBidirectional | | pending |
| acp_test.go | TestConnectionHandlesConcurrentRequests | | pending |
| acp_test.go | TestConnectionHandlesMessageOrdering | | pending |
| acp_test.go | TestConnectionHandlesNotifications | | pending |
| acp_test.go | TestConnectionDoesNotCancelInboundContextBeforeDrainingNotificationsOnDisconnect | | pending |
| acp_test.go | TestConnectionCancelsRequestHandlersOnDisconnectEvenWithNotificationBacklog | | pending |
| acp_test.go | TestConnectionFailsFastOnNotificationQueueOverflow | | pending |
| acp_test.go | TestConnectionHandlesInitialize | | pending |
| acp_test.go | TestPromptCancellationSendsCancelAndAllowsNewSession | | pending |
| acp_test.go | TestPromptWaitsForSessionUpdatesComplete | | pending |
| acp_test.go | TestRequestHandlerCanMakeNestedRequest | | pending |
| acp_test.go | TestExtensionMethods_ClientToAgentRequest | | pending |
| acp_test.go | TestExtensionMethods_UnknownRequest_ReturnsMethodNotFound | | pending |
| acp_test.go | TestExtensionMethods_UnknownNotification_DoesNotLog | | pending |
| acp_test.go | TestExtensionMethods_AgentToClientRequest | | pending |
| acp_test.go | TestAgentDispatch_AllowsPartialUnstableMethodImplementation | | pending |
| json_parity_test.go | TestJSONGolden_ContentBlocks | | pending |
| json_parity_test.go | TestJSONGolden_ToolCallContent | | pending |
| json_parity_test.go | TestJSONGolden_RequestPermissionOutcome | | pending |
| json_parity_test.go | TestJSONGolden_SessionUpdates | | pending |
| json_parity_test.go | TestJSONGolden_MethodPayloads | | pending |

### docker-agent `pkg/acp` (361 test funcs)

| Go file | Go test | Rust test | Status |
|---|---|---|---|
| agent_test.go | TestBuildUserContent_ResourceLinkFallbackDoesNotExposeAbsoluteURI | | pending |
| agent_test.go | TestResourceLinkNameIsSafeAndBounded | | pending |
| agent_test.go | TestBuildUserMessage_ImageContent | | pending |
| agent_test.go | TestResolveSessionPathUsesSessionRoots | | pending |
| agent_test.go | TestACPSessionPersistence | | pending |
| audio_test.go | TestPromptAudioPreservesBytesMIMEAndOrder | | pending |
| audio_test.go | TestPromptAudioInvalidAndSizeBounds | | pending |
| audio_test.go | TestPromptAudioProviderFilteringPersistenceAndCache | | pending |
| audio_test.go | TestAudioCapabilityAndColdLoadReplay | | pending |
| audio_test.go | TestAudioReplayBoundsAndExclusions | | pending |
| audio_test.go | TestPromptAudioWireToProvider | | pending |
| authentication_test.go | TestACPAuthenticationCredentialRefreshAndLogout | | pending |
| authentication_test.go | TestACPAuthenticationRejectsInvalidMethodsAndErrors | | pending |
| authentication_test.go | TestACPAuthenticationLaterCredentialFailure | | pending |
| authentication_test.go | TestACPAuthenticationCancellationWinsCredentialFailure | | pending |
| authentication_test.go | TestACPLogoutCanceledWaiterJoinsWithStop | | pending |
| authentication_test.go | TestACPLogoutCancelsLateAuthenticationAndConstruction | | pending |
| authentication_test.go | TestACPLogoutCleanupErrorStickyAndIsolated | | pending |
| authentication_test.go | TestACPAuthenticationFailedReloadStaysBlocked | | pending |
| authentication_test.go | TestACPAuthenticationRefreshWaitsForLiveSessions | | pending |
| authentication_test.go | TestACPAuthenticationWire | | pending |
| authentication_test.go | TestACPLogoutRetiresMCPAndDrainsForeground | | pending |
| authentication_test.go | TestACPLogoutJoinsAdmittedDeletion | | pending |
| authentication_test.go | TestACPAuthenticationStopAndDeadline | | pending |
| authentication_test.go | TestACPAuthenticationRestoredOverrideRefresh | | pending |
| authentication_test.go | TestACPAuthenticationCanceledCleanupWireDoesNotLeak | | pending |
| capability_matrix_test.go | TestACPCapabilityMatrix | | pending |
| capability_matrix_test.go | TestACPCapabilityWireDefaultsAndUnsupportedRequests | | pending |
| commands_test.go | TestCommandDiscoveryIsMetadataOnly | | pending |
| commands_test.go | TestPromptDispatchesLiteralCommandPreservingContent | | pending |
| commands_test.go | TestCommandsNeverInterpretResourceContents | | pending |
| commands_test.go | TestCommandsRejectUnsupportedWithoutSideEffects | | pending |
| commands_test.go | TestBuiltinsRejectAttachmentsBeforeReading | | pending |
| commands_test.go | TestAgentSwitchCommandUsesOriginalDefinition | | pending |
| commands_test.go | TestUsageCommandDoesNotChangeHistory | | pending |
| commands_test.go | TestCompactCommandOutcomes | | pending |
| commands_test.go | TestCompactCommandDrainsAfterCancelOrSendFailure | | pending |
| commands_test.go | TestCommandsAdvertisedOnSessionSetupWithoutTools | | pending |
| commands_test.go | TestCommandUnicodeWhitespace | | pending |
| commands_test.go | TestCompactCommandPersistsAndUsesRuntimeScope | | pending |
| commands_test.go | TestCommandAdvertisementsCannotOvertakeEachOther | | pending |
| commands_test.go | TestCommandDiscoveryFailureDoesNotFailSessionSetup | | pending |
| commands_test.go | TestUsageWhileRemoteSkillDiscoveryIsStalled | | pending |
| commands_test.go | TestRemoteSkillDiscoveryStartsWhenProviderBecomesReady | | pending |
| commands_test.go | TestRemoteSkillDiscoveryDoesNotAdvertiseAfterAgentSwitch | | pending |
| commands_test.go | TestInlineSkillCommands | | pending |
| commands_test.go | TestInlineSkillCommandsUseNextRequestAgent | | pending |
| configuration_test.go | TestSessionConfigurationPersistenceAndReasoning | | pending |
| configuration_test.go | TestSessionConfigurationRollbackAndSafety | | pending |
| configuration_test.go | TestSessionConfigurationRejectsInvalidAndBusyRequests | | pending |
| configuration_test.go | TestSessionConfigurationCommandSwitchRefreshesSelection | | pending |
| configuration_test.go | TestSessionConfigurationCloseJoinsPersistence | | pending |
| configuration_test.go | TestSessionConfigurationExplicitNoneAndDefaultRemainDistinct | | pending |
| configuration_test.go | TestSessionConfigurationPersistsMatchingRuntimeSelection | | pending |
| configuration_test.go | TestSessionConfigurationBackgroundWorkBlocksMutationAndHidesVolatileSelectors | | pending |
| configuration_test.go | TestSessionConfigurationUnsupportedModelKinds | | pending |
| configuration_test.go | TestSessionConfigurationPostCommitNotificationFailureDoesNotRollback | | pending |
| configuration_test.go | TestSessionConfigurationModelCancellationRestoresExactProviders | | pending |
| configuration_test.go | TestSessionConfigurationSelectorsReturnAfterBusyReconnect | | pending |
| configuration_test.go | TestSessionConfigurationStalePersistedModelFailsColdLoad | | pending |
| configuration_test.go | TestSessionConfigurationWireContract | | pending |
| content_test.go | testPNGBase64 | | pending |
| content_test.go | TestPromptDocumentsPreservePayloadAndOrder | | pending |
| content_test.go | TestPromptDocumentMIMEDefaultsAndEmptyResources | | pending |
| content_test.go | TestPromptInvalidResourcesUseSafePlaceholder | | pending |
| content_test.go | TestPromptImageBoundsAndResize | | pending |
| content_test.go | TestResourceLinkPathDecodesOnce | | pending |
| content_test.go | TestResourceLinkReadsExactClientPathAndPreservesText | | pending |
| content_test.go | TestResourceLinkUnsafeAndCanceledNeverReads | | pending |
| content_test.go | TestPromptDocumentsReachProviderRedactedAndPersist | | pending |
| content_test.go | TestPromptDocumentsBypassTextResponseCache | | pending |
| content_test.go | TestPromptMediaMIMETextSurvivesRuntimeFiltering | | pending |
| content_test.go | TestPromptParameterizedBinaryMIME | | pending |
| content_test.go | TestPromptImageUsesActualMIME | | pending |
| content_test.go | TestToolCompletionDoesNotBypassTextTransformsWithAttachments | | pending |
| delete_test.go | TestDeleteSessionSQLiteTreeAndIdempotency | | pending |
| delete_test.go | TestDeleteWaitsForDrainAndBlocksReconnectionThroughStoreCall | | pending |
| delete_test.go | TestDeleteCancelsPromptAndDrainsBeforeDeletion | | pending |
| delete_test.go | TestDeleteCanceledOwnerDrainsButRetainsHistory | | pending |
| delete_test.go | TestDeleteWaiterCancellationDoesNotCancelOwner | | pending |
| delete_test.go | TestStopJoinsDeletionStoreCall | | pending |
| delete_test.go | TestDeleteFailuresPreserveHistory | | pending |
| delete_test.go | TestDeleteRejectsLoadedDescendantsAndDirectChildren | | pending |
| delete_test.go | TestDeleteCancelsSameSessionConstructor | | pending |
| delete_test.go | TestDeleteRejectsUnknownConcurrentConstructor | | pending |
| delete_test.go | TestDeleteWireAndCapability | | pending |
| delete_test.go | TestDeleteIgnoresFailedUnpersistedNewRoot | | pending |
| delete_test.go | TestDeleteJoinsLoadReplay | | pending |
| delete_test.go | TestDeleteRejectsClosingDescendant | | pending |
| delete_test.go | TestDeleteStopsClientMCPBackgroundWork | | pending |
| elicitation_bridge_test.go | TestElicitationNegotiationAndActions | | pending |
| elicitation_bridge_test.go | TestElicitationRejectsUnsafeOrLossyRequests | | pending |
| elicitation_bridge_test.go | TestElicitationResponseSchemaValidation | | pending |
| elicitation_bridge_test.go | TestElicitationSchemaSubset | | pending |
| elicitation_bridge_test.go | TestElicitationTransportScopeAndWrites | | pending |
| elicitation_bridge_test.go | TestNegotiatedElicitationRealRuntimeAndColdResume | | pending |
| elicitation_bridge_test.go | TestElicitationCancellationAndDisconnect | | pending |
| elicitation_bridge_test.go | TestElicitationTransportPassesUnrelatedResponses | | pending |
| elicitation_bridge_test.go | TestElicitationRejectsCredentialPromptsInAllLabels | | pending |
| elicitation_bridge_test.go | TestElicitationRejectsMixedEnumBranches | | pending |
| elicitation_bridge_test.go | TestElicitationNumbersBeforeSDKDecoding | | pending |
| elicitation_bridge_test.go | TestElicitationReaderPreservesOtherTraffic | | pending |
| elicitation_bridge_test.go | TestElicitationConcurrentSessionsAndURLIDs | | pending |
| elicitation_bridge_test.go | TestElicitationClientStdioMCPMultiRoundTrip | | pending |
| elicitation_bridge_test.go | TestElicitationPromptCancelCloseDeleteAndStop | | pending |
| elicitation_bridge_test.go | TestElicitationReaderChecksEquivalentIDsAndEmptyMethod | | pending |
| elicitation_bridge_test.go | TestElicitationPendingRequestsReleaseOnCancellation | | pending |
| elicitation_bridge_test.go | TestBackgroundElicitationUsesOwningACPSession | | pending |
| elicitation_bridge_test.go | TestElicitationReaderMatchesSDKEnvelope | | pending |
| elicitation_bridge_test.go | TestElicitationWireRejectsEnvelopePrecisionBypasses | | pending |
| elicitation_bridge_test.go | TestElicitationReaderBoundsNormalizedReplies | | pending |
| elicitation_bridge_test.go | TestElicitationOversizedNormalizedReplyDoesNotDisconnect | | pending |
| elicitation_test.go | TestPromptDeclinesUnsupportedElicitation | | pending |
| filediff_test.go | TestEditDiffCapturesWholeFile | | pending |
| filediff_test.go | TestEditRefusesAmbiguousOldText | | pending |
| filediff_test.go | TestEditRefusesOverlappingOldText | | pending |
| filediff_test.go | TestWriteCompletionDoesNotReadOrInventBeforeState | | pending |
| filediff_test.go | TestFileDiffOmittedOnFailureOrHooks | | pending |
| filediff_test.go | TestEditDiffDoesNotReuseSnapshotAfterTargetChanges | | pending |
| filediff_test.go | TestFileDiffMetadataIsPresentationOnly | | pending |
| filediff_test.go | TestToolLocationsUseSessionWorkspace | | pending |
| filediff_test.go | TestToolLocationHomeExpansion | | pending |
| filediff_test.go | TestWindowsToolLocations | | pending |
| filediff_test.go | TestEditDiffSizeBudget | | pending |
| filediff_test.go | TestLargeEditCompletesWithoutDiff | | pending |
| filediff_test.go | TestRuntimeEditSnapshotSurvivesOutputTransform | | pending |
| filesystem_capabilities_test.go | TestFilesystemCapabilities | | pending |
| filesystem_capabilities_test.go | TestFilesystemCapabilitiesSessionDiscovery | | pending |
| filesystem_capabilities_test.go | TestFilesystemUnsupportedHandlersDoNotFallback | | pending |
| filesystem_capabilities_test.go | TestFilesystemIndependentReadAndWriteCapabilities | | pending |
| filesystem_multiple_test.go | TestReadMultipleFilesClientBuffers | | pending |
| filesystem_multiple_test.go | TestReadMultipleFilesEmptyAndFailures | | pending |
| filesystem_multiple_test.go | TestReadMultipleFilesCancellation | | pending |
| filesystem_multiple_test.go | TestReadMultipleFilesValidatesArgumentsAndSession | | pending |
| filesystem_multiple_test.go | TestReadMultipleFilesRechecksAdditionalRoots | | pending |
| filesystem_multiple_test.go | TestReadMultipleFilesClientFailureNeverReadsDisk | | pending |
| filesystem_multiple_test.go | TestReadMultipleFilesSessionIsolation | | pending |
| filesystem_policy_test.go | TestFilesystemPolicyRejectsBeforeRPC | | pending |
| filesystem_policy_test.go | TestFilesystemPolicyAdditionalRoots | | pending |
| filesystem_policy_test.go | TestFilesystemPolicySymlinks | | pending |
| filesystem_policy_test.go | TestFilesystemPolicyRechecksEditBeforeWrite | | pending |
| filesystem_policy_test.go | TestFilesystemRegistryRejectsUnreadableIgnoreRules | | pending |
| filesystem_policy_test.go | TestFilesystemPostEditCommands | | pending |
| filesystem_policy_test.go | TestFilesystemPostEditRequiresSharedFiles | | pending |
| filesystem_policy_test.go | TestFilesystemPostEditUsesCanonicalTarget | | pending |
| filesystem_policy_test.go | TestFilesystemPostEditSkipsFailedEdit | | pending |
| filesystem_policy_test.go | TestFilesystemPolicyAllowsUnignoredPaths | | pending |
| filesystem_policy_test.go | TestFilesystemPolicyExpandsHomeDirectory | | pending |
| filesystem_test.go | TestResolvePath | | pending |
| filesystem_test.go | TestResolvePath_AdditionalDirectories | | pending |
| filesystem_test.go | TestNormalizePathForComparison | | pending |
| filesystem_test.go | TestResolvePath_SymlinkEscape | | pending |
| filesystem_test.go | TestResolvePath_SymlinkWithinWorkingDir | | pending |
| filesystem_test.go | TestResolvePath_NonExistentPathWithSymlinkAncestor | | pending |
| filesystem_test.go | TestFilesystemToolset_ReadFileForwardsLineRange | | pending |
| filesystem_test.go | TestFilesystemToolset_ReadFileRejectsInvalidRange | | pending |
| filesystem_test.go | TestFilesystemToolset_EditFileRejectsEmptyOldText | | pending |
| filesystem_test.go | TestFilesystemToolset_EditFileAppliesNonEmptyEdit | | pending |
| lifecycle_test.go | TestCloseWaitsForRuntimeAndToolsets | | pending |
| lifecycle_test.go | TestCanceledCloseWaiterDoesNotReopenSession | | pending |
| lifecycle_test.go | TestCloseCachesCleanupFailures | | pending |
| lifecycle_test.go | TestCloseCancelsAndJoinsColdSessionRead | | pending |
| lifecycle_test.go | TestCloseJoinsCanceledTeamConstruction | | pending |
| lifecycle_test.go | TestStopCancelsInitializationOutsideAgentLock | | pending |
| lifecycle_test.go | TestConcurrentStopJoinsValidationTeamCleanup | | pending |
| lifecycle_test.go | TestUnknownLifecycleRequestsDoNotAccumulate | | pending |
| lifecycle_test.go | TestLosingResumeCleansCandidateBeforeReplacingRoots | | pending |
| lifecycle_test.go | TestCloseCancelsQueuedLoadWithoutStartingIt | | pending |
| lifecycle_test.go | TestStopDrainsStoreUsersBeforeOwnerClosesStore | | pending |
| lifecycle_test.go | TestCloseResponseWaitsOnWire | | pending |
| lifecycle_test.go | TestCloseRetainsPendingToolsetStopFailure | | pending |
| lifecycle_test.go | TestCloseCancelsAndJoinsRealBackgroundAgent | | pending |
| lifecycle_test.go | TestCloseToolsetTimeoutDoesNotPermitResume | | pending |
| list_test.go | TestListSessionsWorkspaceMetadata | | pending |
| list_test.go | TestListSessionsFilterIsLexical | | pending |
| list_test.go | TestListSessionsPagination | | pending |
| list_test.go | TestListSessionsCursorSurvivesDeletedAnchor | | pending |
| list_test.go | TestListSessionsRejectsInvalidParams | | pending |
| list_test.go | TestListSessionsStoreSummariesExcludeChildren | | pending |
| list_test.go | TestListSessionsWireMetadata | | pending |
| list_test.go | TestListCursorRoundTripsZeroTimestamp | | pending |
| list_test.go | TestListSessionsDoesNotLoadCorruptMessageHistory | | pending |
| list_test.go | TestListSessionsCursorRejectsChangedFilterOnWire | | pending |
| load_test.go | TestLoadReplaysHistoryWithoutExecution | | pending |
| load_test.go | TestLoadReplaysTodoPlan | | pending |
| load_test.go | TestLoadBoundsTodoPlanTooLargeToReplay | | pending |
| load_test.go | TestLoadToolOccurrencesAndMissingResults | | pending |
| load_test.go | TestLoadInlineAttachmentsAndFrameLimits | | pending |
| load_test.go | TestLoadSQLiteColdAndPromptContinuation | | pending |
| load_test.go | TestLoadWireReplayPrecedesResponse | | pending |
| load_test.go | TestLoadReplayBlocksPromptsAndReconnects | | pending |
| load_test.go | TestLoadReplayFailureClosesAndCanRetry | | pending |
| load_test.go | TestLoadCancellationAndCloseJoinReplay | | pending |
| load_test.go | TestLoadWorkspaceValidationAndRootReplacement | | pending |
| load_test.go | TestLoadRegistrationLoserReplaysWinner | | pending |
| load_test.go | TestLoadCanceledColdConstructionCleansCandidate | | pending |
| load_test.go | TestLoadReplacesClientMCPWithoutInvokingTools | | pending |
| load_test.go | TestInitializeAdvertisesLoadSession | | pending |
| load_test.go | TestLoadAbandonedCallDoesNotConsumeReusedIDResult | | pending |
| load_test.go | TestLoadOversizedOptionalMetadataDoesNotPreventReplay | | pending |
| load_test.go | TestLoadSQLiteActiveIncludesPersistedPartialAndError | | pending |
| load_test.go | TestLoadNeverExposesPreTransformToolInput | | pending |
| load_test.go | TestLoadDoesNotCancelRunningOrDrainingPrompt | | pending |
| load_test.go | TestLoadColdPublishedCandidateBlocksPrompts | | pending |
| load_test.go | TestLoadColdReplayFailureClosesCandidate | | pending |
| main_test.go | TestMain | | pending |
| mcp_remote_test.go | TestClientRemoteMCPIntegration | | pending |
| mcp_remote_test.go | TestClientRemoteMCPHelper | | pending |
| mcp_remote_test.go | TestClientRemoteMCPValidation | | pending |
| mcp_test.go | TestACPStdioServer | | pending |
| mcp_test.go | TestClientMCPNewResumeAndIsolation | | pending |
| mcp_test.go | TestClientMCPSetupFailurePreservesSession | | pending |
| mcp_test.go | TestClientMCPReplacementCancelsAdmittedCalls | | pending |
| mcp_test.go | TestClientMCPValidation | | pending |
| mcp_test.go | TestClientMCPCanceledSetupAndClose | | pending |
| mcp_test.go | TestClientMCPBusyResumeStartsNoProcess | | pending |
| mcp_test.go | TestClientMCPSwapRetiresOldHandlersAtPublication | | pending |
| mcp_test.go | TestClientMCPCleanupFailureBlocksQueuedPrompt | | pending |
| mcp_test.go | TestClientMCPToolsReachRuntime | | pending |
| mcp_test.go | TestClientMCPHonorsAgentReadOnly | | pending |
| mcp_test.go | TestClientMCPLongToolNamesDispatchExactly | | pending |
| mcp_test.go | TestClientMCPFailedSessionRejectsAlreadyAdmittedResume | | pending |
| mcp_test.go | TestClientMCPPersistenceFailureStopsChild | | pending |
| mcp_test.go | TestClientMCPCloseStopsBackgroundCall | | pending |
| message_ids_test.go | TestMessageIDsLivePersistenceAndReplay | | pending |
| message_ids_test.go | TestMessageIDsLegacyNestedAndRichReplay | | pending |
| message_ids_test.go | TestMessageIDsCacheHitsAreVisibleAndDistinct | | pending |
| message_ids_test.go | TestToolNameWriterBoundaries | | pending |
| message_ids_test.go | TestToolNamesLiveReplayAndPermissionWire | | pending |
| outcome_test.go | TestPromptOutcomeUsesOnlyRootSession | | pending |
| outcome_test.go | TestPromptModelFinishReasons | | pending |
| outcome_test.go | TestPromptOutcomeWaitsForDrainAndCancellationWins | | pending |
| outcome_test.go | TestPromptStructuredErrorsOnWire | | pending |
| outcome_test.go | TestPromptFatalModelError | | pending |
| outcome_test.go | TestPromptIterationLimitOutcome | | pending |
| outcome_test.go | TestPromptFinalFollowupOverridesEarlierFinishReason | | pending |
| outcome_test.go | TestPromptOutcomeFallbackAndFatalCodes | | pending |
| outcome_test.go | TestPromptCompactionDiagnosticDoesNotOverrideRecovery | | pending |
| outcome_test.go | TestPromptNaturalStopAtIterationCap | | pending |
| plan_redaction_test.go | TestRunAgentRedactedTodosEmitPlanUpdates | | pending |
| plan_test.go | TestRunAgentEmptyPlanSnapshots | | pending |
| plan_test.go | TestPromptTodoStorageClearsDisplayedPlan | | pending |
| resume_test.go | TestResumeReplacesAdditionalRoots | | pending |
| resume_test.go | TestResumeRejectsWorkspaceChange | | pending |
| resume_test.go | TestResumePreservesEmptyWorkspaceProvenance | | pending |
| resume_test.go | TestResumeAcceptsSameDirectoryAliases | | pending |
| resume_test.go | TestResumeWorkspaceIdentityRespectsFilesystemCase | | pending |
| resume_test.go | TestResumeRejectsRunningAndDrainingTurns | | pending |
| resume_test.go | TestResumeRootsSnapshotsAreIndependent | | pending |
| resume_test.go | TestResumeRevocationBlocksFilesystemRPC | | pending |
| resume_test.go | TestResumeRegistrationRaceRejectsInvalidWinner | | pending |
| resume_test.go | TestColdResumeReplacesRootsWithoutMutatingStoredWorkspace | | pending |
| resume_test.go | TestResumeCanceledRequestDoesNotReplaceRoots | | pending |
| resume_test.go | TestResumeRejectsRemovedRegistration | | pending |
| resume_test.go | TestResumeWireValidation | | pending |
| resume_test.go | TestResumeCancellationDuringConstructionCleansUp | | pending |
| resume_test.go | TestResumeRejectsUnavailableSavedWorkspace | | pending |
| runagent_drain_test.go | TestPrompt_DrainsBeforeReleasingTurn | | pending |
| runagent_test.go | TestPrompt_EscapingGeneratedMediaCompletesWithoutElicitation | | pending |
| runagent_test.go | TestPromptReplacementCancelsQueuedTurnWithoutSideEffects | | pending |
| runagent_test.go | TestPromptRejectsCanceledContextBeforeAdmission | | pending |
| runagent_test.go | TestCloseSessionCancelsActiveAndQueuedPrompts | | pending |
| runagent_test.go | TestRunAgent_EmitsAvailableCommandsFirst | | pending |
| runagent_test.go | TestRunAgent_StreamsAssistantAndDiagnosticEvents | | pending |
| runagent_test.go | TestRunAgent_SessionTitleUpdate | | pending |
| runagent_test.go | TestRunAgent_TokenUsageUpdates | | pending |
| runagent_test.go | TestRunAgent_ToolCallLifecycle | | pending |
| runagent_test.go | TestRunAgent_ToolCallResponseWithoutStartCreatesTerminalCall | | pending |
| runagent_test.go | TestRunAgent_ToolCallConfirmationRequestFields | | pending |
| runagent_test.go | TestRunAgent_ToolCallConfirmationOutcomes | | pending |
| runagent_test.go | TestRunAgent_AlwaysAllowKeepsOtherToolsGated | | pending |
| runagent_test.go | TestRunAgent_ToolCallConfirmationBadOutcomeFailsRun | | pending |
| runagent_test.go | TestRunAgent_MaxIterationsReachedRequestFields | | pending |
| runagent_test.go | TestRunAgent_MaxIterationsReachedOutcomes | | pending |
| runagent_test.go | TestRunAgent_TodoToolEmitsPlanUpdate | | pending |
| runagent_test.go | TestRunAgent_SendUpdateFailureStopsRun | | pending |
| runagent_test.go | TestRunAgent_AvailableCommandsFailureIsNonFatal | | pending |
| runagent_test.go | TestRunAgent_ContextCancellationStopsEventLoop | | pending |
| runtime_config_test.go | TestACPRuntimeConfig_ModelSwitchingIsSessionOwned | | pending |
| runtime_config_test.go | TestACPRuntimeConfig_DeclaredBudgetsRemainOmittedAcrossTurns | | pending |
| run_test.go | TestRunMalformedInput | | pending |
| steering_test.go | TestInitializeAdvertisesSteering | | pending |
| steering_test.go | TestSteerRejectsInvalidRequests | | pending |
| steering_test.go | TestSteerInjectsIntoRunningTurn | | pending |
| steering_test.go | TestSteerWhileIdleStartsTurn | | pending |
| steering_test.go | TestSteerWhileIdleWithPromptRequired | | pending |
| terminal_cleanup_test.go | TestTerminalRetirementIsSynchronous | | pending |
| terminal_cleanup_test.go | TestTerminalCleanupRunsBeforeTurnDrainAndAlongsideRuntime | | pending |
| terminal_cleanup_test.go | TestTerminalCleanupFailureIsCachedBySession | | pending |
| terminal_cleanup_test.go | TestTerminalAdmissionRacingSessionClose | | pending |
| terminal_cleanup_test.go | TestTerminalCleanupConcurrentFirstClosers | | pending |
| terminal_test.go | TestClientTerminalShellRequestAndEnvironment | | pending |
| terminal_test.go | TestClientTerminalShellAliasAndValidation | | pending |
| terminal_test.go | TestClientTerminalOutputAndFailures | | pending |
| terminal_test.go | TestClientTerminalCancellationWaitAndLateCreate | | pending |
| terminal_test.go | TestClientTerminalTimeoutAndUnknownCreate | | pending |
| terminal_test.go | TestClientTerminalReleaseRetriesOnlyDuringFinalCleanup | | pending |
| terminal_test.go | TestClientTerminalConcurrentOwnershipAndClose | | pending |
| terminal_test.go | TestClientTerminalValidationBeforeCreate | | pending |
| terminal_test.go | TestClientTerminalCapabilityRegistryAndReadonly | | pending |
| terminal_test.go | TestClientTerminalRealRuntimeTransformsOutputAndKeepsApproval | | pending |
| terminal_test.go | TestClientTerminalSessionCloseAndDeleteRetainCleanupFailure | | pending |
| terminal_test.go | TestClientTerminalQueuedPromptRechecksCleanupHealth | | pending |
| terminal_test.go | TestClientTerminalDefinitiveRejectionDoesNotPoisonOwner | | pending |
| terminal_test.go | TestClientTerminalInterpreterIsAbsolute | | pending |
| terminal_test.go | TestClientTerminalCloseJoinsLateCreateAndBackgroundWait | | pending |
| terminal_test.go | TestClientTerminalWaitErrorAndMissingCreateID | | pending |
| terminal_test.go | TestClientTerminalSessionIsolationAndDisconnectNoFallback | | pending |
| terminal_test.go | TestClientTerminalCompletedCommandNotTimedOutBySlowOutput | | pending |
| terminal_test.go | TestClientTerminalCancellationDoesNotLeakUntransformedOutput | | pending |
| terminal_test.go | TestClientTerminalCancellationDuringRedaction | | pending |
| toolcall_test.go | TestDetermineToolKind | | pending |
| toolcall_test.go | TestParseToolCallArguments | | pending |
| toolcall_test.go | TestExtractLocations | | pending |
| toolcall_test.go | TestBuildToolCallComplete | | pending |
| toolcall_test.go | TestBuildToolCallStart | | pending |
| toolcall_test.go | TestBuildToolCallUpdate | | pending |
| toolcall_test.go | TestToolCallTitleDetail | | pending |
| toolcall_test.go | TestIsTodoTool | | pending |
| toolcall_test.go | TestBuildPlanUpdateFromTodos | | pending |
| toolcall_test.go | TestMapTodoStatusToACP | | pending |
| tool_lifecycle_test.go | TestToolLifecyclePendingRunningCompletion | | pending |
| tool_lifecycle_test.go | TestToolLifecycleSuppressesRejectedSyntheticStart | | pending |
| tool_lifecycle_test.go | TestToolLifecycleScopesAndReusesRuntimeIDs | | pending |
| tool_lifecycle_test.go | TestToolLifecycleRuntimeRejectAndPolicyDeny | | pending |
| tool_lifecycle_test.go | TestCanceledPromptPreservesLateToolResultAfterSlowDrain | | pending |
| tool_lifecycle_test.go | TestToolCompletionSurvivesCancellationBeforeSend | | pending |
| tool_lifecycle_test.go | TestToolCompletionWriteFailureIsNotRetried | | pending |
| tool_lifecycle_test.go | TestInterruptedToolWithoutResultClosesAfterDrain | | pending |
| tool_lifecycle_test.go | TestToolLifecycleDoesNotExposePartialArgumentsOrOutput | | pending |
| tool_lifecycle_test.go | TestToolLifecycleRepeatedStartUpdatesExistingCall | | pending |
| tracing_test.go | TestACPTraceMetadata | | pending |
| tracing_test.go | TestACPTracePromptIsolationWire | | pending |
| tracing_test.go | TestACPTraceOutboundBoundaries | | pending |
| tracing_test.go | TestACPTracePermissionsAndHostileReplies | | pending |
| tracing_test.go | TestACPTraceEveryAgentBoundary | | pending |
| tracing_test.go | TestACPTraceMCPSetupDoesNotAnnotateRequestSpan | | pending |
| tracing_test.go | TestACPTraceNativeCompactDoesNotAnnotateBoundary | | pending |
| usage_test.go | TestUsageAggregatesSessionsWithoutReplacingRootContext | | pending |
| usage_test.go | TestUsageUnknownAndInvalidSnapshots | | pending |
| usage_test.go | TestUsageRestoredLiveChildrenAndCompaction | | pending |
| usage_test.go | TestUsageCommandUsesAggregateForTextAndUpdate | | pending |
| usage_test.go | TestUsageAccountingSurvivesCancellationAndSendFailure | | pending |
| usage_test.go | TestUsageRealRuntimeDelegation | | pending |
| usage_test.go | TestUsageBackgroundRuntimeRecordsWithoutClientIO | | pending |
| usage_test.go | TestUsageConcurrentSnapshots | | pending |
| usage_test.go | TestUsageCompactKeepsAccountingAfterError | | pending |
| usage_test.go | TestUsageInvalidRootHistoryKeepsValidContributions | | pending |
| usage_test.go | TestUsageEvaluatorSnapshotReplacesRatherThanAdds | | pending |
| workspace_test.go | TestSessionsOwnWorkspaceToolsets | | pending |
| workspace_test.go | TestSessionWorkspaceFallbackAndResume | | pending |
| workspace_test.go | TestSessionReloadsConfigWithoutChangingExistingTeam | | pending |
| workspace_test.go | TestNewSessionCleansUpAfterStoreFailure | | pending |
| workspace_test.go | TestResumeSessionCleansUpLosingTeam | | pending |
| workspace_test.go | TestStopWaitsForSessionConstruction | | pending |
| workspace_test.go | TestCloseSessionDrainsBeforeStoppingToolsets | | pending |
| workspace_test.go | TestSessionWorkspaceUsesProcessDirectoryFallback | | pending |
| workspace_test.go | TestInitializeRejectsInvalidConfig | | pending |
| workspace_test.go | TestNewSessionCleansUpAfterRuntimeFailure | | pending |
| workspace_test.go | TestSessionCleanupClosesRuntimeBeforeToolsets | | pending |
| workspace_test.go | TestSessionTeamLoadsAreSerialized | | pending |
