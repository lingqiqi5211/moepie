# Google account request and reply coverage

Scope is the pure part of stages 6 (prepare) and 8–9 (interpret a reply).
There is no gateway hook yet. The reference is `internal/gateway` at
`53919f2f82` (0.1.17). The destination modules are under
`moepie-protocol/src/quirks`. Tests below are in `tests/unit-rust/tests`.

## Function inventory

| Source | Old functions | Destination and boundary |
| --- | --- | --- |
| codeassist.go 45–222 | accountAgent, antigravityTurnsAway, agLineRe, agSays, agSaysRe, antigravityTurnsCodexAway, antigravityTurnsHermesAway, antigravityTurnsRFCAway | `antigravity` identifies a prompt on the original text. 3c-4 supplies the selected account identity, never a provider label. |
| 127–334 | agYoure, antigravityReword, antigravityCloak, agCloakLines, antigravityCloakMessages | `antigravity` rewrites system text and only the two Codex phrases in user text unless PromptAsWritten is set. |
| 335–441, 2041–2071 | antigravityRefuses, antigravityTurnedAway, antigravityHint, antigravityForeseen, antigravityRound | `antigravity` supplies the prompt fact and hint. `core/outage` already owns account, status and wording. 3c-4 supplies status for in-stream failures, owns the six-hour observation, search rounds and client error delivery. |
| 452–513 | codeAssistID, codeAssistBody, buildCodeAssist, buildCodeAssistSent | `code_assist` wraps the Gemini body. 3c-4/T2-3 resolve OwnModelID, account variant, its level and final wire name from the catalog, supply the project and authorize. The variant shapes the request even with a wire override. |
| 513–959, 1743–1769, 2025 | googleToolsFor, dropSecondAnswers, pairFunctionTurns, geminiFuncName, geminiCallName, hasResponse | `request::for_upstream`, `request::gemini`, `textcalls::drop_pseudo_calls` and account-specific edits in `code_assist` / `antigravity`. |
| 960–1033 | thinkingConfig, geminiGeneration | Reuse Gemini generation settings, adapt tier, minimal level and Claude token limits in `code_assist`. |
| 1034–1578 | plainSchema, ownShape, foldUnion, requiredNames, distinctNames | `antigravity/schema` converts declarations to the restricted parameters dialect. API-key Gemini keeps JSON Schema. |
| 1579–1730, 1770, 1984–2024 | codeAssistDecoder.decode, geminiChunk, toolOfCall, stopFromGemini | `code_assist` delegates bare and wrapped candidates, errors, signatures, stops and counters to `reply` and framing to `sse`. Account-specific metadata and repeated grounding belong to the adapter. |
| 1785–1983 | text, flush, textCall, isIdent, closeBrace, textArgs, nextKey | `code_assist` handles the default_api notation across part boundaries and in failed-call messages. |
| vertex.go 39–127 | buildVertex, vertexThinking, vertexBudgets, vertexEffort | `vertex` handles translated Gemini requests. The caller uses `core::catalog::nearest_effort` and `providers::vertex::Vertex::protocol`. Native Gemini uses `gemini::native`. Partner and Claude paths stay in 4c. |
| 128–154 | vertexSignatureRefused, withoutSignatures | `vertex` handles a 400 rejecting a call signature. 3c-4 owns the single retry and remembers refused levels. |

## Reference tests

Names omit the `Test` prefix. The map separates library assertions from HTTP checks that depend on a later stage.

| Source and cases | Rust assertion or remaining owner |
| --- | --- |
| codeassist_test.go — BuildCodeAssistForGemini, BuildCodeAssistForAntigravity | `account_envelopes` |
| CodeAssistAntigravityLevels, CodeAssistReasoningOffAtLow | `account_levels` for the resolved variant, T2-3 for live family selection and classifier configuration |
| CodeAssistToolImagesAfterEveryResponse | `parallel_results` |
| CodeAssistDecoder, CodeAssistTextCalls | `reply_events`, `written_calls` |
| codeassist_names_test.go — CodeAssistToolNamesGoogleTakes, EmptyReplyAskedAgainOnce | `account_envelopes`, `reply_events`. Retry counts belong to 5d/3c-4. |
| codeassist_search_test.go — CodeAssistSearchesWithoutTools, CodeAssistImageModelAsksForImages, CodeAssistDecodesGrounding | `google_tools`, `grounding_and_media`. Search dispatch belongs to 3c-4. |
| SmallModelOfGemini, codeassist_missing_test.go — CodeAssistMissingModelRestsTheModel | Catalog selection in T2-3 and model rest in outage/5d. Neither is an envelope edit. |
| vertex_test.go — VertexToolCallsRoundTrip, VertexCallsItDidNotSign, VertexThoughtsApart | `signature_refusal`, `reply_events`. Storage and HTTP round trips in 3c-4. |
| VertexThinkingRange, VertexEffort, VertexOnlyForVertex | `vertex_levels`, `native_and_other_targets` |
| VertexMinimalTurnedAway, VertexMinimalRetryOnlyForVertex, VertexRetriesOnlyForVertex | `signature_refusal` for the body and predicate. Learned levels and retry limits in 3c-4/5d. |
| VertexGeminiClients, VertexUpstreamName, VertexPartnerModel, VertexClaudeModel | `native_and_other_targets` for scope. 4c owns protocol, path and sign-in, 3c-4 owns actual forwarding and trace. |
| gemini_first_turn, gemini_model_last — GeminiHistoryOpeningWithModel, GeminiHistoryOpeningWithUserUnchanged, NonGeminiHistoryOpeningWithModelUntouched, GeminiContentsNeverEndWithModel, GeminiToolResponseTurnHoldsNoText, AgyBackgroundTextAfterToolResultStaysUser | `history_edges`, `parallel_results`, existing Gemini tests. VertexNeverAskedEndingWithModel and VertexRelayNeverEndsWithModel need HTTP in 3c-4. |
| gemini_pending_call — GeminiInterruptedCallIsAnswered, GeminiParallelCallsOneAnswered, GeminiMessagesClientInterruptedCall, GeminiAnsweredCallsUnchanged, PairFunctionTurnsShapes, GeminiDropsASecondAnswer, SecondAnswerDroppedWithItsImages, GeminiClientUnnamedCallsAnsweredInOrder | `history_edges`, `parallel_results` and shared Gemini history tests |
| gemini_function_parts, gemini_signature, gemini_call_names, gemini_tools — GeminiFunctionResponseImage, ShortenedIDGoesUnsigned, GeminiFunctionPartsAlwaysNamed, ParseGeminiAllowedFunctionNames | `parallel_results`, `signature_refusal`, `history_edges`, `google_tools` and shared Gemini request/signature tests |
| gemini_bool_schema — AntigravityBooleanSchemaAndXKeys, PlainSchemaBooleansAndXKeysEverywhere | `schema_positions`, `schema_unions`, `schema_references` |
| gemini_image_config, gemini_gen_config — GeminiImageConfigReachesCodeAssist, GeminiGenConfigDrawModelKeepsMagpiesModalities | `google_tools`, `native_and_other_targets` |
| gemini_native_tools, gemini_image — CodeAssistSendsGoogleTools, CodeAssistDecodesRanCode, CodeAssistStreamsImages | `google_tools`, `grounding_and_media` |
| gemini_upstream_cut, gemini_empty_reply — GeminiEnds, GeminiUpstreamEndedShort, GeminiNonStreamEndedShort, GeminiEmptyReplyIsAnError | `stream_boundaries`. GeminiEmptyRepliesAskedAgain, LateRestsEmptyReply and GeminiEmptyReplyGroupFailover require retry and routing in 5d/3c-4. |
| antigravity_turned_away, antigravity_cloak | `prompt_refusal`, `prompt_scope` cover prompt, account and wording together. Foreseen skips and HTTP hints belong to 3c-4. |
