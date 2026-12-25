//! Error vocabulary from 0.1.17. Evaluate only on the relevant error path.
use regex::Regex;
use std::sync::LazyLock;
macro_rules! pattern {
    ($name:ident, $s:literal) => {
        pub(super) static $name: LazyLock<Regex> =
            LazyLock::new(|| super::words::compile($s).expect(stringify!($name)));
    };
}
pattern!(RESETS_WORDS, r##"(?i)limit reached\|(\d{10})\b"##);
pattern!(
    RESETS_WHEN,
    r##"(?i)(?:\bresets? at|将在|将于)\s*(\d{4})-(\d{1,2})-(\d{1,2})[ T](\d{1,2}):(\d{2}):(\d{2})\s*(?:(?:UTC|GMT)([+-])(\d{1,2})(?::?(\d{2}))?|([+-])(\d{2})(\d{2}) (?-i:[A-Z]{2,5}))(?:\s*(?:重置|(?u-i:[,.;，。；])))"##
);
pattern!(MONTHLY_WORDS, r##"(?i)\bmonthly\b|月度|每月|本月"##);
pattern!(
    TRY_AGAIN_IN,
    r##"(?i)\btry again in (?:(\d+)\s*d(?:ays?)?\b\s*)?(?:(\d+)\s*h(?:ours?|rs?)?\b\s*)?(?:(\d+)\s*m(?:in(?:utes?|s)?)?\b)?"##
);
pattern!(
    TOO_FEW_TOKENS,
    r##"(?i)max_(?:completion_|output_)?tokens(?u:.){0,60}?(greater than|more than|larger than|at least|(?:>|\\u003e)=?)\s*(\d+)"##
);
pattern!(
    ZHIPU_RESETS,
    r##"(?:\bYour limit will reset at|您的限额将在)\s*(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2})(?::(\d{2}))?(\s*(?u-i:[^[:space:]]){0,3})"##
);
pattern!(
    RESETS_IN_WORDS,
    r##"(?i)\bresets? in (?:(\d+)\s*d(?:ays?)?\b\s*)?(?:(\d+)\s*h(?:ours?|rs?)?\b\s*)?(?:(\d+)\s*m(?:in(?:utes?|s)?)?\b)?"##
);
pattern!(
    QUOTA_RESET_AFTER,
    r##"(?i)\b(?:quota will reset after|(?:individual|third-party) quota reached\b(?u-i:[^\n]){0,160}?\bresets in) ((?:\d+h)?(?:\d+m)?(?:\d+(?:\.\d+)?s)?)"##
);
pattern!(
    SOON_WORDS,
    r##"(?i)\b(?:resets? (?:in|after)|try again in|retry (?:in|after))\s*(\d+(?:\.\d+)?)\s*(?:s|secs?|seconds?)\b|(\d+)\s*(秒|分钟)钟?\s*(?:之?后)"##
);
