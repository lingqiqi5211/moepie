use super::*;
use crate::{
    catalog,
    routes::groups::{Config, Group, Inputs, Snapshot},
};
use jiff::Timestamp;
use std::{collections::HashSet, sync::Arc};

fn snapshot(
    mut providers: ProviderSet,
    settings: &GatewaySettings,
    config: Config,
) -> Result<Snapshot> {
    // Offline validation has only the stored models. Match the live reader's
    // handling of incomplete discovery records. Do not fetch a catalog.
    providers
        .providers
        .retain(|p| catalog::Discovery::read(p).is_ok());
    let prefs = &settings.preferences;
    let now = Timestamp::UNIX_EPOCH;
    let (catalog, metadata) = catalog::Snapshot::build_shared(
        &providers,
        prefs,
        Default::default(),
        &Default::default(),
        now,
    )
    .map_err(|_| Error::Config("providers.json"))?;
    Ok(Snapshot::build(
        Inputs {
            providers: Arc::new(providers),
            catalog: Arc::new(catalog),
            metadata,
            preferences: Arc::new(prefs.clone()),
            now,
            defaults: settings.group_defaults(),
        },
        config,
    ))
}

fn decode(raw: &RawValue) -> Option<Group> {
    let mut group: Group = serde_json::from_str(raw.get()).ok()?;
    if group.unknown_fields
        || group.auto
        || group
            .rules
            .iter()
            .any(|rule| rule.unknown_fields || rule.time.as_ref().is_some_and(|w| w.unknown_fields))
    {
        return None;
    }
    group.id = group.id.trim().to_lowercase();
    group.name = group.name.trim().to_owned();
    if group.name.is_empty() {
        group.name.clone_from(&group.id)
    }
    (!group.id.is_empty()).then_some(group)
}

fn placeholder(id: String, name: String) -> Group {
    Group {
        id,
        name,
        disabled: true,
        ..Default::default()
    }
}

fn read_groups(raw: &[Box<RawValue>], config: &mut Config, out: &mut Output) -> Vec<Option<usize>> {
    #[derive(serde::Deserialize)]
    struct Header {
        id: String,
    }
    let mut ids = HashSet::new();
    let mut decoded = Vec::new();
    for (i, value) in raw.iter().enumerate() {
        if let Some(group) = decode(value) {
            decoded.push((Some(i), group));
        } else {
            out.isolate("group", i, value, "invalid record");
            if let Ok(header) = serde_json::from_str::<Header>(value.get()) {
                let id = header.id.trim().to_lowercase();
                if !id.is_empty() {
                    decoded.push((None, placeholder(id.clone(), id)));
                }
            }
        }
    }
    // Hidden markers suppress generated groups only, regardless of file order.
    let custom: HashSet<_> = decoded
        .iter()
        .filter(|(_, g)| !g.hidden)
        .map(|(_, g)| g.id.clone())
        .collect();
    let mut indices = Vec::new();
    for (index, group) in decoded {
        if group.hidden && custom.contains(&group.id) {
            continue;
        }
        if ids.insert(group.id.clone()) {
            config.groups.push(group);
            indices.push(index);
        } else if let Some(i) = index {
            out.isolate("group", i, &raw[i], "duplicate id");
        }
    }
    indices
}

pub(super) fn convert(
    source: &Path,
    providers: ProviderSet,
    settings: &GatewaySettings,
    out: &mut Output,
) -> Result<()> {
    let file: provider::File = provider::read(source, "providers.json", &mut out.notes)?;
    let raw = file.groups.unwrap_or_default();
    let mut config = Config {
        group_order: file.group_order.unwrap_or_default(),
        auto_group_skip: file.auto_group_skip.unwrap_or_default(),
        no_auto_groups: file.no_auto_groups.unwrap_or_default(),
        ..Default::default()
    };
    let indices = read_groups(&raw, &mut config, out);
    let active: HashSet<_> = providers
        .providers
        .iter()
        .filter(|p| p.enabled)
        .map(|p| p.id.clone())
        .collect();
    let view = snapshot(providers, settings, config.clone())?;
    let mut names = HashSet::new();
    for (group, i) in config.groups.iter_mut().zip(indices) {
        let Some(i) = i else { continue };
        // Hidden entries are tombstones for generated groups. They have no
        // membership and cannot pass the ordinary group editor's checks.
        if group.hidden {
            group.matched.clear();
            continue;
        }
        if let Ok(saved) = view.check_structure(group.clone())
            && names.insert(group.name.to_lowercase())
        {
            *group = saved;
        } else {
            out.isolate(
                "group",
                i,
                &raw[i],
                "invalid rules, cycle, name or configuration",
            );
            // Keep a disabled target for parents and prevent an auto group from
            // unexpectedly taking over this identity.
            *group = placeholder(group.id.clone(), group.name.clone());
            continue;
        }
        if !group.patterns.is_empty()
            || !group.fast.is_empty()
            || !group.classifier.is_empty()
            || group.effort == "auto"
            || group.rules.iter().any(|r| !r.intent.is_empty())
            || group
                .members
                .iter()
                .any(|m| m.starts_with("group/") || m.starts_with("auto/"))
        {
            out.notes.push(format!(
                "Group #{i} retained. Check references against the live catalog after login."
            ));
        }
        for (j, m) in group.members.iter().enumerate() {
            if let Some((p, _)) = m.split_once('/')
                && !matches!(p, "group" | "auto")
                && !active.contains(p)
            {
                out.notes.push(format!(
                    "Group #{i} member #{j} retained: inactive or missing provider."
                ));
            }
        }
    }
    out.notes.push(format!(
        "Routing groups: {} records, including disabled groups.",
        config.groups.len()
    ));
    out.files.insert(
        "groups.json".into(),
        GroupFile::import_bytes(config).map_err(|_| Error::Config("providers.json"))?,
    );
    Ok(())
}
