//! Model experiences of one AI Code account, before public aliasing.
use crate::{
    catalog::{Model, nearest_effort},
    logins::Error,
    providers::Protocol,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const LEVELS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

#[derive(Clone)]
pub struct Experience {
    pub model: Model,
    pub quota_id: String,
    pub level: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    available_experiences: Vec<Available>,
    #[serde(default)]
    agy_surface_config: Option<Surface>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Available {
    name: String,
    model: WireModel,
    surface_config: Option<Flags>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct WireModel {
    model_id: String,
    display_name: String,
    input_token_limit: u32,
    output_token_limit: u32,
    supported_features: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Flags {
    disabled: bool,
    client_model_enum_name: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Surface {
    agent_experiences: Option<Rank>,
    tiered_pro_experiences: Option<Rank>,
    tiered_flash_experiences: Option<Rank>,
    tiered_flash_lite_experiences: Option<Rank>,
    image_generation_experiences: Option<Rank>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rank {
    experience_names: Vec<String>,
}

pub fn split(id: &str) -> (&str, &str) {
    for (suffix, level) in [
        ("-extra-high", "xhigh"),
        ("-extra-low", "minimal"),
        ("-xhigh", "xhigh"),
        ("-minimal", "minimal"),
        ("-low", "low"),
        ("-medium", "medium"),
        ("-high", "high"),
    ] {
        if let Some(family) = id.strip_suffix(suffix).filter(|id| !id.is_empty()) {
            return (family, level);
        }
    }
    (id, "")
}

fn named(name: &str) -> (&str, &str) {
    let Some((base, suffix)) = name.strip_suffix(')').and_then(|v| v.rsplit_once(" (")) else {
        return (name, "");
    };
    let level = match suffix.to_ascii_lowercase().as_str() {
        "extra low" | "minimal" => "minimal",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "extra high" | "xhigh" => "xhigh",
        _ => return (name, ""),
    };
    (base.trim(), level)
}

fn visible(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !id.starts_with("chat_")
        && !id.starts_with("tab_")
        && !matches!(id, "gemini-2.5-flash-thinking" | "gemini-2.5-pro")
}

fn spells(name: &str, id: &str) -> bool {
    named(name)
        .0
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .eq_ignore_ascii_case(split(id).0)
}

pub fn decode(data: &[u8]) -> Result<Vec<Experience>, Error> {
    let cfg: Config = serde_json::from_slice(data).map_err(|_| Error::Network)?;
    let ranks = rank(cfg.agy_surface_config.unwrap_or_default());
    let mut rows: Vec<_> = cfg
        .available_experiences
        .into_iter()
        .filter(|row| {
            visible(&row.name) && !row.surface_config.as_ref().is_some_and(|s| s.disabled)
        })
        .collect();
    rows.sort_by(|a, b| {
        ranks
            .get(&a.name)
            .unwrap_or(&usize::MAX)
            .cmp(ranks.get(&b.name).unwrap_or(&usize::MAX))
            .then(a.name.cmp(&b.name))
    });
    if rows.is_empty() || rows.len() > 512 {
        return Err(Error::Network);
    }
    let mut seen = BTreeSet::new();
    normalize(
        rows.into_iter()
            .filter(|row| seen.insert(row.name.clone()))
            .map(experience)
            .collect(),
    )
}

/// Code Assist returns a keyed catalog, while AI Code publishes experiences.
/// Both sources use the same display-name and effort rules in picker order.
pub fn legacy(rows: Vec<(Model, String)>) -> Result<Vec<Experience>, Error> {
    normalize(
        rows.into_iter()
            .map(|(model, tag)| {
                let row = Experience {
                    quota_id: model.id.clone(),
                    model,
                    level: String::new(),
                };
                (row, tag)
            })
            .collect(),
    )
}

fn normalize(rows: Vec<(Experience, String)>) -> Result<Vec<Experience>, Error> {
    if rows.is_empty() || rows.len() > 512 {
        return Err(Error::Network);
    }
    let correct: BTreeSet<String> = rows
        .iter()
        .filter(|(row, _)| spells(&row.model.name, &row.model.id))
        .map(|(row, _)| row.model.name.clone())
        .collect();
    let mut out = Vec::with_capacity(rows.len());
    for (mut row, tag) in rows {
        let model = &mut row.model;
        let misleading = !spells(&model.name, &model.id)
            && (correct.contains(&model.name)
                || tag.strip_prefix("MODEL_GOOGLE_").is_some_and(|name| {
                    name.eq_ignore_ascii_case(&model.id.replace(['-', '.'], "_"))
                }));
        if misleading
            || model.name.is_empty()
            || model.name.len() > 160
            || model.name.chars().any(char::is_control)
        {
            model.name.clone_from(&model.id);
        }
        row.level = split(&model.id).1.into();
        out.push(row);
    }
    let mut families = BTreeMap::<String, Vec<usize>>::new();
    for (index, row) in out.iter().enumerate() {
        families
            .entry(split(&row.model.id).0.into())
            .or_default()
            .push(index);
    }
    for indices in families.values() {
        let labels: BTreeSet<_> = indices
            .iter()
            .map(|&i| named(&out[i].model.name).1)
            .collect();
        if labels.len() == indices.len() && !labels.contains("") {
            for &i in indices {
                out[i].level = named(&out[i].model.name).1.into();
            }
        }
    }
    Ok(out)
}

fn rank(surface: Surface) -> BTreeMap<String, usize> {
    let groups = [
        surface.agent_experiences,
        surface.tiered_pro_experiences,
        surface.tiered_flash_experiences,
        surface.tiered_flash_lite_experiences,
        surface.image_generation_experiences,
    ];
    let mut ranks = BTreeMap::new();
    for name in groups
        .into_iter()
        .flatten()
        .flat_map(|r| r.experience_names)
    {
        let next = ranks.len();
        ranks.entry(name).or_insert(next);
    }
    ranks
}

fn experience(row: Available) -> (Experience, String) {
    let WireModel {
        model_id,
        display_name,
        input_token_limit,
        output_token_limit,
        supported_features,
    } = row.model;
    let tag = row
        .surface_config
        .unwrap_or_default()
        .client_model_enum_name;
    let model = Model {
        image_input: Some(supported_features.iter().any(|f| f == "IMAGE_INPUT")),
        context: input_token_limit,
        output: output_token_limit,
        apis: vec![Protocol::Gemini],
        name: display_name,
        id: row.name,
        ..Model::default()
    };
    (
        Experience {
            level: String::new(),
            quota_id: model_id,
            model,
        },
        tag,
    )
}

pub fn family_rows<'a>(
    models: &'a [Experience],
    id: &str,
) -> impl Iterator<Item = &'a Experience> + Clone {
    let family = split(id).0.to_owned();
    models
        .iter()
        .filter(move |m| split(&m.model.id).0 == family)
}

fn has_variants(models: &[Experience], id: &str) -> bool {
    family_rows(models, id).nth(1).is_some()
}

impl Experience {
    /// Display labels help select an experience. Only a distinct variant of a
    /// multi-model family also fixes the thinking level sent to Google.
    pub fn fixed_level(&self, models: &[Experience]) -> Option<&str> {
        let id = self.model.id.as_str();
        (!self.level.is_empty() && split(id).0 != id && has_variants(models, id))
            .then_some(self.level.as_str())
    }
}

pub fn pick<'a>(models: &'a [Experience], id: &str, effort: &str) -> Option<&'a Experience> {
    let variants = family_rows(models, id);
    if !split(id).1.is_empty() {
        // A saved variant must still exist. An explicit effort can reselect
        // a sibling, while a request without one preserves the saved ID.
        let saved = variants.clone().find(|m| m.model.id == id)?;
        if effort.is_empty() {
            return Some(saved);
        }
    }
    let levels: Vec<String> = variants
        .clone()
        .filter(|m| !m.level.is_empty())
        .map(|m| m.level.clone())
        .collect();
    let prefer = if effort.is_empty() {
        ""
    } else {
        nearest_effort(effort, &levels)
    };
    for desired in [prefer, "high", "xhigh", "medium", "low", "minimal", ""] {
        if let Some(found) = variants.clone().find(|m| m.level == desired) {
            return Some(found);
        }
    }
    None
}

pub fn catalog(models: &[Experience]) -> Vec<Model> {
    let mut seen = BTreeSet::new();
    models
        .iter()
        .filter_map(|row| {
            let family = split(&row.model.id).0;
            if !seen.insert(family) {
                return None;
            }
            if !has_variants(models, &row.model.id) {
                return Some(row.model.clone());
            }
            let mut model = pick(models, family, "").unwrap_or(row).model.clone();
            model.name = if model.name == model.id {
                family.into()
            } else {
                named(&model.name).0.into()
            };
            model.id = family.into();
            let mut offered = BTreeSet::new();
            for variant in family_rows(models, family) {
                offered.insert(variant.level.as_str());
                for (limit, other) in [
                    (&mut model.context, variant.model.context),
                    (&mut model.output, variant.model.output),
                ] {
                    if other != 0 && (*limit == 0 || other < *limit) {
                        *limit = other;
                    }
                }
            }
            model.efforts = LEVELS
                .into_iter()
                .filter(|l| offered.contains(l))
                .map(str::to_owned)
                .collect();
            Some(model)
        })
        .collect()
}
