use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn null_default<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
// Keep draft and shared-text decoding permissive, but let the versioned file
// reader reject misspellings before a rewrite can silently discard them.
fn has_extra<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(!BTreeMap::<String, serde::de::IgnoredAny>::deserialize(d)?.is_empty())
}
fn zero<T: Default + PartialEq>(x: &T) -> bool {
    *x == T::default()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Group {
    #[doc(hidden)]
    #[serde(flatten, skip_serializing, deserialize_with = "has_extra")]
    pub unknown_fields: bool,
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub former: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub members: Vec<String>,
    #[serde(
        rename = "match",
        deserialize_with = "null_default",
        skip_serializing_if = "zero"
    )]
    pub patterns: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub matched: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub placed: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub routing: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub affinity: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub sink: bool,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub no_sink: bool,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub first_token: i32,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub patience: i32,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub off: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub pick: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub rules: Vec<Rule>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub classifier: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub effort: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub context: i32,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub levels: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub fast: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub weights: BTreeMap<String, i32>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub family: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub unlists: bool,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub auto: bool,
    #[serde(skip)]
    pub spelled: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub hidden: bool,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    #[doc(hidden)]
    #[serde(flatten, skip_serializing, deserialize_with = "has_extra")]
    pub unknown_fields: bool,
    #[serde(rename = "use", deserialize_with = "null_default")]
    pub target: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub more: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub use_effort: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub tokens: i64,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub images: bool,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub effort: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub agents: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub intent: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub compact: bool,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub time: Option<TimeWindow>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub folders: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub except_folders: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub pause: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TimeWindow {
    #[doc(hidden)]
    #[serde(flatten, skip_serializing, deserialize_with = "has_extra")]
    pub unknown_fields: bool,
    /// Prepared once when publishing a snapshot, including failed zone lookups.
    #[serde(skip)]
    #[doc(hidden)]
    pub resolved: Option<(String, Option<jiff::tz::TimeZone>)>,
    #[serde(deserialize_with = "null_default")]
    pub from: String,
    #[serde(deserialize_with = "null_default")]
    pub to: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub days: Vec<String>,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "zero")]
    pub zone: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    #[serde(deserialize_with = "null_default")]
    pub groups: Vec<Group>,
    #[serde(deserialize_with = "null_default")]
    pub group_order: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub no_auto_groups: bool,
    #[serde(deserialize_with = "null_default")]
    pub auto_group_skip: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub generation: String,
}
