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
    .map_err(|_| Error::Config)?;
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
    let mut ids = HashSet::new();
    let mut indices = vec![];
    for (index, value) in raw.iter().enumerate() {
        if let Some(group) = decode(value)
            && ids.insert(group.id.clone())
        {
            indices.push(index);
            config.groups.push(group);
        } else {
            out.isolate("group", index, value, "invalid record or duplicate id");
        }
    }
    let active: HashSet<_> = providers
        .providers
        .iter()
        .filter(|p| p.enabled)
        .map(|p| p.id.clone())
        .collect();
    let view = snapshot(providers, settings, config.clone())?;
    let mut names = HashSet::new();
    for (group, i) in config.groups.iter_mut().zip(indices) {
        // Hidden entries are tombstones for generated groups. They have no
        // membership and cannot pass the ordinary group editor's checks.
        if group.hidden {
            group.matched.clear();
            continue;
        }
        if view.check_structure(group.clone()).is_err() || !names.insert(group.name.to_lowercase())
        {
            out.isolate(
                "group",
                i,
                &raw[i],
                "invalid rules, cycle, name or configuration",
            );
            // Keep a disabled target for parents and prevent an auto group from
            // unexpectedly taking over this identity.
            *group = Group {
                id: group.id.clone(),
                name: group.name.clone(),
                disabled: true,
                ..Default::default()
            };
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
        // Matched entries are generated again from the catalog. Do not use
        // the edit validator's normalized copy: it drops offline overrides.
        group.members.retain(|m| !group.matched.contains(m));
        group.matched.clear();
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
        GroupFile::import_bytes(config).map_err(|_| Error::Config)?,
    );
    Ok(())
}
