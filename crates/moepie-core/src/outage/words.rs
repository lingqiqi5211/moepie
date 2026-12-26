//! Error vocabulary from 0.1.17. Evaluate only on the relevant error path.
use regex::Regex;
use std::sync::LazyLock;

// Keep the ASCII case folding, word boundaries and Perl classes used by
// regex-lite. Wildcards and negated classes opt into Unicode locally so
// length limits count complete characters, including non-ASCII text.
pub(super) fn compile(pattern: &str) -> Result<Regex, regex::Error> {
    regex::RegexBuilder::new(pattern).unicode(false).build()
}
macro_rules! pattern {
    ($name:ident, $s:literal) => {
        pub(super) static $name: LazyLock<Regex> =
            LazyLock::new(|| super::words::compile($s).expect(stringify!($name)));
    };
}
pattern!(
    OVERLOAD_WORDS,
    r##"(?i)overload|server_is_overloaded|overloaded_error"##
);
pattern!(ID_RUN, r##"[0-9a-fA-F][0-9a-fA-F-]{11,}|\d{6,}"##);
pattern!(
    CREDIT_SOON,
    r##"(?i)openrouter_in_flight_budget|can only afford|fewer max_tokens|(?:try again|retry)(?: after| in)?\s*\d|\d+\s*(?:秒|分钟|小时)(?u-i:[后後])"##
);
pattern!(
    CREDIT_WORDS,
    r##"(?i)insufficient(?u:.)?(balance|credit|fund)|balance|credit|billing|payment|arrear|overdue|suspended|余额|欠费|充值|账户(?u:.)*(不足|停)"##
);
pattern!(
    BROKE_WORDS,
    r##"(?i)insufficient(?u:.)?(balance|credit|fund)|\bcredits? (are )?exhausted\b|余额不足|欠费|请充值"##
);
pattern!(
    USED_UP_WORDS,
    r##"(?i)quota|usage(?u:.)?limit|out of budget|budget (exceeded|exhausted)|limit(?u:.)?reached|(?:hit|reached) your (?u:.)*limit|limit(?u:.){0,24}resets|exceeded(?u:.)*(plan|limit)|额度|用量|套餐|上限"##
);
pattern!(
    RATE_WORDS,
    r##"(?i)rate(?u:.)?limit|frequency(?u:.)?limit|too many requests|per(?u:.)?(second|sec|minute|min)\b|\b[rt]pm\b|频率|太频繁|过于频繁|速率"##
);
pattern!(
    PLANNED_WORDS,
    r##"(?i)quota|usage(?u:.)?limit|(?:hit|reached) your (?u:.)*limit|limit(?u:.){0,24}resets|per(?u:.)?(day|week|month)|daily|weekly|monthly|额度|用量|套餐|限额已用完"##
);
pattern!(
    MINUTE_WORDS,
    r##"(?i)per(?u:.)?(second|minute)|per(?u:.)?(sec|min)\b|\b[rt]p[ms]\b|(token|call|request) rate limit|每分钟|每秒"##
);
pattern!(
    LONG_WORDS,
    r##"(?i)usage(?u:.)?limit|(?:hit|reached) your (?u:.)*limit|limit(?u:.){0,24}resets|per(?u:.)?(hour|day|week|month)|\bhours?\b|hourly|daily|weekly|monthly|\b[rt]p[dh]\b|额度已用|用量|套餐|限额已用完|小时|每天|每日|每周|每月"##
);
pattern!(URL_WORDS, r##"https?://(?u-i:[^[:space:]])+"##);
pattern!(
    CLAUDE_FAMILY_WORDS,
    r##"(?:hit|reached) your ([a-z][a-z0-9.]*) limit"##
);
pattern!(
    OTHER_MODELS,
    r##"(?i)switch(?:ing)? to (?:the )?other models?|切换(?:到)?其他模型"##
);
pattern!(
    CLAUDE_WINDOW_WORDS,
    r##"5(?u:.)?hour|five(?u:.)?hour|session|weekly|7(?u:.)?day|seven(?u:.)?day|usage limit|your limit|organization|overage|extra usage"##
);
pattern!(
    MODEL_COOLING,
    r##"(?i)credentials for (?:the requested )?model (?u:.){0,200}?cooling down"##
);
pattern!(CLINE_FREE_LIMIT, r##"(?i)free limit reached on model"##);
pattern!(FREE_USAGE_LIMIT, r##"(?i)\bFreeUsageLimitError\b"##);
pattern!(
    QUOTA_CODES,
    r##"(?i)limit reached\|\d{10}\b|usage_limit_reached|RESOURCE_EXHAUSTED"##
);
pattern!(
    DEMAND_WORDS,
    r##"(?i)high demand|(?:heavy|high|unusually high|increased) (?:load|traffic|volume)|experiencing (?:high|heavy|unusually high|increased) (?:demand|load|traffic|volume)|(?:at|over) capacity|capacity (?:issues?|constraints?)|(?:servers?|service|system|model) (?:is |are )?(?:currently |temporarily )?(?:busy|overloaded)|\boverloaded\b|try again shortly|服务器?(?:繁忙|忙碌)|系统繁忙|负载(?:过高|较高|已满)|访问(?:量|人数)?过(?:多|大)"##
);
pattern!(
    SPENT_SAID_WORDS,
    r##"(?i)quota|usage(?u:.)?limit|limit(?u:.)?reached|(?:hit|reached) your (?u:.)*limit|limit(?u:.){0,24}resets|out of budget|budget(?u:.){0,32}(exceeded|exhausted)|exhausted your capacity|额度|用量|套餐|限额|使用上限"##
);
pattern!(
    CUT_WORDS,
    r##"(?i)tool call, written as text, was cut short|native tool call has no name; it is not sent on as a tool"##
);
pattern!(PROXY_DOWN, r##"proxyconnect |socks connect "##);
pattern!(
    DASH_SCOPE_TOKEN_RATE,
    r##"Allocated quota exceeded, please increase your quota limit|"(?:code|type)"\s*:\s*"insufficient_quota""##
);
pattern!(
    CLAUDE_OFF_WORDS,
    r##"(?i)this organization has been disabled|account is on hold and can(?:'|’|no)t use Claude|organization has disabled Claude subscription access|OAuth authentication is currently not allowed for this organization|account can(?:'|’|no)t receive (?:replies|responses) from Claude"##
);
pattern!(
    GOOGLE_TO_S,
    r##"(?i)disabled in this account for violation of Terms of Service"##
);
pattern!(
    QUOTA_WORDS,
    r##"(?i)quota|insufficient|balance|credit|billing|out of budget|budget (exceeded|exhausted)|exceeded|rate(?u:.)?limit|usage(?u:.)?limit|limit(?u:.)?reached|(?:hit|reached) your (?u:.)*limit|limit(?u:.){0,24}resets|too many requests|overloaded|余额|额度|欠费|限流|频率|频繁|速率|套餐|用量|上限"##
);
pattern!(
    POOL_LAST_ERROR,
    r##"(?i)no auth available \(providers=(?u-i:[^;)"])*; last upstream error: ((?u-i:[^"\n])+)"##
);
pattern!(
    RETIRED_WORDS,
    r##"(?i)"ModelDeprecated"|model_deprecated|model(?u:.){0,80}(has been|was|is now|is) (deprecated|retired|discontinued|decommissioned|sunset)"##
);
pattern!(
    ZEN_MODEL_GONE,
    r##"(^|[\s:"])Model (?u-i:[^"[:space:]])+ is not supported("|\s*$)"##
);
pattern!(
    REFUSED_WORDS,
    r##"(?i)unapproved channel|illegal api invocation"##
);
pattern!(
    SHAPE_WORDS,
    r##"(?i)failed to deserialize|unknown (item |content |input )?(type|variant|field|parameter)|unknown_parameter|unrecognized (request argument|field|parameter)|extra (inputs|fields) are not permitted|additional properties are not allowed|schema exceeds the maximum (nesting )?depth|schema(?u-i:[^"]){0,60}\bnesting depth\b|function_declarations\[\d+\]\.parameters\b"##
);
pattern!(
    UNSAID_WORDS,
    r##"(?i)(^|"|\\"|: )invalid request error trace_id: [0-9a-f]{16,}(\\?"|\s*$)"##
);
pattern!(
    REGION_WORDS,
    r##"(?i)\buser location is not supported for the api use\b|unsupported_country_region_territory|country, region,? or territory not supported"##
);
pattern!(
    GOOGLE_REGION_WORDS,
    r##"(?i)\buser location is not supported for the api use\b"##
);
pattern!(
    PROTECTION_WORDS,
    r##"(?i)response protection is unavailable"##
);
pattern!(
    ZDR_CODED,
    r##"\\?"(type|code)\\?"\s*:\s*\\?"cmd_zdr_no_providers\\?""##
);
pattern!(POLICY_CODE, r##"^[a-z]+_policy$"##);
pattern!(SENSITIVE_CODE, r##"SensitiveContentDetected$"##);
pattern!(FLAGGED_WORDS, r##"(?i)flagged|usage polic"##);
pattern!(
    NIM_SCREENED_WORDS,
    r##"(?i)^input rejected by content safety screening\.?$"##
);
pattern!(
    HTTP_SAID,
    r##"(?u-i:[(（])\s*HTTP\s*(429|5\d\d)\s*(?u-i:[)）])"##
);
pattern!(
    TOO_LONG_RE,
    r##"(?i)context_length_exceeded|prompt is too long|input is too long|(exceeds?|exceeded|over|beyond)( the)?( model'?s?)?( maximum)? context|context (length|limit|window) (exceeded|is exceeded)|context (window )?(is )?full\b|maximum context length|too many (input |prompt )?tokens|上下文(长度)?(超|过长)|超(过|出)(了)?(模型)?(的)?(最大)?上下文|input token count(?u:.)*exceeds the maximum|maximum prompt length is \d|reduce the length of the messages|maximum allowed input length|longer than the model'?s context length|available context size|greater than the context length|prompt token count of [\d,]+ exceeds the limit|context window exceeds limit|exceeded model token limit|configured context size|prompt too long|prompt exceeds max length|context_window_exceeded|exceeded (max |maximum )?context length|range of input length should be|token limit exceeded|input tokens? (count )?(exceeds?|exceeded) (the )?(max(imum)? )?limit|prompt length (of )?\d+ (must (be )?less than|exceeds?|is (greater|more|larger) than) (the )?max(imum)? input length|\binput token limit is \d+ \(InferHub\.|(内容|输入|文本|提示词?|prompt|问题|对话|消息)(内容|文本)?(长度)?\s*(太长|过长|超长)|字数(太多|过多)|(内容|输入|文本|提示词?|prompt|问题|对话|消息)(?u-i:[^，。,.;；!！]){0,12}超(过|出)(?u-i:[^，。,.;；!！]){0,12}(长度|token|令牌|字数)|(输入|提示词?|prompt)\s*的?\s*(长度|token|令牌|字数)(?u-i:[^，。,.;；!！]){0,8}超(过|出)"##
);
pattern!(
    PACE_WORDS,
    r##"(?i)rate(?u:.)?limit|per (minute|hour|day)|\bTP[MD]\b|please wait|try again later|throttl|速率|频繁|频率|限流|并发|每(秒|分钟|小时|天|日)|稍后(再试|重试)"##
);
pattern!(
    MODEL_UNSERVED,
    r##"(?i)model(?u:.){0,80}(not (supported|accessible|available|found|enabled|allowed)|unsupported|does ?n[o']t exist|may not exist or you may not have access|unknown|invalid)|agy bridge: model [a-z0-9._:/-]+ is unavailable to this agy account|not_found_error(?u:.){0,40}"model: |(no such|unknown|invalid|unsupported) model|model_not_found|invalid_model|has no provider supported|deployment[ _]?not[ _]?found|deployment(?u:.){0,60}does ?n[o']t exist|模型(?u:.){0,12}(不存在|不支持|无权|未开通|不认识|无法识别)|(不认识|无法识别)(?u:.){0,12}模型"##
);
pattern!(
    OPEN_CODE_NOT_INCLUDED,
    r##"(?i)\bmodel (?u-i:[^[:space:]])+ (isn't|isn’t|is not) included in OpenCode\b"##
);
pattern!(
    EDGE_BLOCKED,
    r##"(?i)request has been blocked|errors\.aliyun\.com|you have been blocked|used cloudflare to restrict access|error code: 10(0[5-9]|1[0-2]|20)\b"##
);
pattern!(
    WB_RESTRICTED_WORDS,
    r##"(?i)account has been restricted due to unusual activity|账号存在异常行为|帳號存在異常行為"##
);
pattern!(
    REVOKED_WORDS,
    r##"(?i)\btoken_revoked\b|\btoken_invalidated\b|\brefresh_token_(reused|invalidated|expired)\b|\binvalid_grant\b|invalidated oauth token|(token|sign-in) (has been|was) revoked"##
);
pattern!(
    CUSTOM_TOOL_REFUSAL,
    r##"(?i)unsupported custom tool|custom tools? (?:is |are )?not (?:supported|allowed)|(?:unsupported|unknown|invalid) tool type(?u-i:[^\n{}]){0,20}?['"`]custom['"`]|tool type ['"`]custom['"`] (?:is )?(?:not supported|unsupported)|unknown variant(?u-i:[^\n{}]){0,20}?['"`]custom['"`]"##
);
pattern!(
    CONN_FAILED,
    r##"dial tcp |dial udp |lookup (?u-i:[^ ])+|TLS handshake timeout|network is unreachable|no route to host|Unable to connect|ConnectionRefused|FailedToOpenSocket|ENOTFOUND|EAI_AGAIN|ECONNREFUSED|ENETUNREACH|EHOSTUNREACH"##
);
pattern!(
    ZCODE_ENDED_WORDS,
    r##"(?:^|: )ZCode has no active limited quota for ((?u-i:[^[:space:]])+)$"##
);
pattern!(
    ZCODE_SPENT_WORDS,
    r##"(?:^|: )ZCode's limited quota for ((?u-i:[^[:space:]])+) is exhausted or temporarily unavailable$"##
);
pattern!(
    ANTIGRAVITY_POOL_QUOTA,
    r##"(?i)\b(?:individual|third-party) quota reached\b|\bexhausted your capacity on this model\b"##
);
pattern!(
    AGY_BRIDGE_QUOTA,
    r##"(?i)\bagy(?: bridge|-tui): antigravity quota reached: (?:individual|third-party) quota reached\b|\bexhausted your capacity on this model\b"##
);

pattern!(COMMAND_GO, r"(?i)\bGo plan doesn(?u:.)t include API access");
pattern!(
    VERIFY_ADVICE,
    r"(?i)this Google account needs to be verified"
);
pattern!(
    VERIFY_LINK,
    r#"(?i)this Google account needs to be verified: open (https://(?u-i:[^[:space:]"\\])+) in a browser"#
);
