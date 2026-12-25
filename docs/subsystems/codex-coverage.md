# Codex request coverage

This is a stage 6 library for Responses requests. It has no gateway hook yet.
Names refer to 0.1.17 (`53919f2f82`), under `internal/gateway` unless qualified.
The destination files are in `moepie-protocol/src/quirks/codex/`.

## Function inventory

| Source | Functions | Destination or owner |
| --- | --- | --- |
| codex_backend.go 605–735 | hasSealedAgentMessage, mayBeAgentMessage, sealedAgentItem, withoutSealedMessages | seals.rs, including the reader predicate from sealedReader. 3c-4 supplies the lead and conversation providers and filters the plan with sealedReaders. |
| 949–990 | withModel, marshalJSON | Use the routed model at preparation and existing JSON facilities. relayOnCredits and codexUpstream require account state and transport in 3c-4. |
| 1707–1762 | withoutUnreadable, withoutItem | seals.rs applies the selected refusal. 5d-6 identifies the refused passthrough member, foreign reasoning or missing ID. 3c-4 handles codexKeyRefused and retry. |
| 2328–2552 | codexInput, codexInputAs, codexInputItemChanges, localCompactionTurn, previousModelCompaction, localCompactionMeta | compact.rs handles Codex input, portable summaries, triggers and turn metadata. 3c-4 selects native compaction. |
| 2553–2789 | withoutBareReasoning, reasoningOf, withoutReasoningText | seals.rs uses supplied refusal facts. bareReasoningRefused, refusesInput, reasoningTextRefused and refusesReasoningText classify responses and store learned settings in 5d-6. |
| 2790–3077 | callItemIDs, validatesItemIDs, boundItemID, plainItemIDs, boundCallIDs | ids.rs. itemIDsRefused and refusal matching belong to 5d-6. |
| 3078–3297 | forVendor, forVendorChanges, keepsAccessPrograms, withoutAccessPrograms, developerItemsAsSystem, userMessage | seals.rs and shared message construction. Preserve private fields only for the intended destinations. |
| 3633–3764 | compactItems, itemText, plainCompact, localSummary | compact.rs. 3c-4 decides when to ask again or use a local transcript. |
| 3765–3900 | compactResult.summary, calledTool, answeredWith, compactReply, recorder | Reply decoding, stream completion and buffering in 3c-4. |
| codex_compact_guard.go | compactKey | compact.rs. held, failed, done, wantsWhole, asksCompaction, askCompaction and askWhole use gateway state or request context in 3c-4. |
| codex_dropped.go | codexDropped, edgeMayDrop, edgeSaidDrop, codexReset | 3c-4 and 5d-6 classify transport failures and retry. No request edits. |
| provider/codex_request.go | codexSign, codexClientHeaders, codexAccountHeaders, sessionHeaders, codexUserAgent, codexOS | 3c-4 and T2-2 supply credentials, session and client headers. Use the prepared prompt_cache_key. |
| provider/codex_request.go | codexPromptsPath, codexPrompts, saveCodexPrompts, promptFile.drop/get, codexInstructions | T2-2 reads the prompt cache and supplies the chosen instructions. |
| provider/codex_request.go | codexBody, InstructionsAfterInput, DeveloperMessage, conversationKey, codexInput, orphanOutput, cachedSearch, DeclareSearch, declareSearch, declaresSearch, firstLine, containsAny | items.rs handles the account body and standalone search declaration. BoundCallID lives in ids.rs. |
| codexsummary/codexsummary.go | Message, UserMessage | compact.rs and items.rs. Encrypted builds a reply in 3c-4. |

The existing request codecs own cross-protocol conversion, missing tool replies and Claude envelopes. Generic vendor rules own replay for DeepSeek, image detail and xAI tool choice. The account path must see standalone notifications before any generic history repair converts them to user text. Image resizing belongs to T2-2. Learned refusal state and time stay outside this library.
