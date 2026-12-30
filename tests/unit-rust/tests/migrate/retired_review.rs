use super::*;

const FACTORY_VARIANT: &str = "factory#fb5c2377896ca689";

#[test]
fn signed_out_homes_still_reserve_primary_and_variant_slots() {
    for (reserved, healthy, converted) in [
        ("factory", "factory#healthy", true),
        (FACTORY_VARIANT, "factory", false),
    ] {
        for hidden in [false, true] {
            let (_tmp, env) = sandbox("portable");
            let root = env.locate().unwrap().unwrap();
            let job_control = Control::default();
            let job = job_control.job(&env);
            job.import_legacy(false).unwrap();
            let mut signed_out = json!({"agent":"plugin:factory", "id":"signed-out", "user":"old", "home":reserved, "on":true});
            if hidden {
                signed_out["hidden"] = json!("hidden");
            }
            let other_agent = json!({"agent":"plugin:other", "id":"other", "user":"other", "home":FACTORY_VARIANT});
            let new: Value = serde_json::from_str(FACTORY).unwrap();
            put(
                &root,
                "logins.json",
                json!([signed_out, other_agent, new]).to_string(),
            );
            put(
                &root,
                "plugin-auth.json",
                json!({(healthy):{"type":"api", "key":"fixture-existing", "accountId":"healthy"}})
                    .to_string(),
            );
            put(
                &root,
                "plugins.json",
                r#"{"plugins":[{"spec":"@magpie-community/opencode-factory-auth@0.1.77"}],"prefer":{"factory":"@magpie-community/opencode-factory-auth@0.1.77"}}"#,
            );

            let report = job.import_legacy(false).unwrap();
            let directory = project(&root);
            let snapshot = directory.accounts().unwrap();
            assert!(
                !snapshot.unavailable.contains("factory"),
                "{reserved}, hidden={hidden}"
            );
            let seats = &snapshot.accounts["factory"];
            assert_eq!(seats.len(), if converted { 2 } else { 1 });
            assert!(seats.iter().any(|seat| seat.login.user == "healthy"));
            assert_eq!(get(&root, "logins.json")[0], signed_out);
            let auth = get(&root, "plugin-auth.json");
            assert!(auth.get(reserved).is_none());
            if converted {
                assert!(report.contains("1 accounts converted"));
                assert_eq!(auth[FACTORY_VARIANT]["access"], "fake-access-one");
                assert!(
                    seats
                        .iter()
                        .any(|seat| seat.login.user == "one@example.invalid" && seat.enabled())
                );
            } else {
                assert!(report.contains("credential slot already occupied"));
                assert!(!root.join("v2/retired-accounts.json").exists());
            }
        }
    }
}

#[test]
fn retry_rejects_any_target_edit_before_staging_finishes() {
    for (file, seed, edit, checkpoint) in [
        (
            "plugins.json",
            None,
            Some("{ \"plugins\": [] }\n"),
            "directory.create",
        ),
        ("logins.json", None, Some("[]\n"), "directory.create"),
        ("plugin-auth.json", None, None, "directory.create"),
        (
            "v2/retired-accounts.json",
            None,
            Some("{ \"seats\": [] }\n"),
            "directory.create",
        ),
        (
            "plugins.json",
            Some("{\"plugins\":[]}"),
            Some("{\"plugins\":[]}\n"),
            "directory.create",
        ),
        ("logins.json", None, Some("[]\n"), "copy.synced"),
    ] {
        let (_tmp, env) = sandbox("portable");
        let root = env.locate().unwrap().unwrap();
        let control = Control::default();
        let job = control.job(&env);
        job.import_legacy(false).unwrap();
        set_up(&root);
        add_grok(&root);
        if let Some(seed) = seed {
            put(&root, file, seed);
        }
        let mut expected = image(&root);
        expected[FILES.iter().position(|name| *name == file).unwrap()] =
            edit.map(|s| s.as_bytes().to_vec());
        let live = root.clone();
        control.hook.replace(Some((
            checkpoint,
            Box::new(move || match edit {
                Some(bytes) => put(&live, file, bytes),
                None => fs::remove_file(live.join(file)).unwrap(),
            }),
        )));
        assert_eq!(
            job.import_legacy(false),
            Err(Error::Conflict),
            "{file} at {checkpoint}"
        );
        assert_eq!(image(&root), expected, "{file} at {checkpoint}");
        assert_eq!(grok_homes(&root), 0);
        assert_eq!(raw(&root, "grok/fixture/auth.json"), GROK_AUTH);
        assert!(!job.recover().unwrap(), "{file}");
    }
}

fn retry_work(root: &Path) -> std::path::PathBuf {
    fs::read_dir(root.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.join("retired-previous").is_dir())
        .unwrap()
}

#[test]
fn retry_verifies_the_copied_previous_generation_before_publication() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    set_up(&root);
    add_grok(&root);
    let original = image(&root);
    let live = root.clone();
    control.hook.replace(Some((
        "copy.synced",
        Box::new(move || {
            put(
                &retry_work(&live).join("retired-previous"),
                "logins.json",
                "fixture-torn-copy",
            );
        }),
    )));
    assert_eq!(job.import_legacy(false), Err(Error::Conflict));
    assert_eq!(image(&root), original);
    assert_eq!(grok_homes(&root), 0);
    assert!(!job.recover().unwrap());
}

#[test]
fn retry_rechecks_the_live_target_after_the_publish_checkpoint() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    set_up(&root);
    add_grok(&root);
    let original = image(&root);
    let live = root.clone();
    let changed = "{\"foreign-slot\":{\"type\":\"api\",\"key\":\"fixture-new\"}}\n";
    control.hook.replace(Some((
        "retired.auth.before",
        Box::new(move || put(&live, "plugin-auth.json", changed)),
    )));
    assert_eq!(job.import_legacy(false), Err(Error::Recovery));
    let mut expected = original;
    expected[2] = Some(changed.as_bytes().to_vec());
    assert_eq!(image(&root), expected);
    assert_eq!(grok_homes(&root), 0);
    assert_eq!(raw(&root, "grok/fixture/auth.json"), GROK_AUTH);
    assert_eq!(job.recover(), Err(Error::Recovery));
    assert_eq!(image(&root), expected);
}

#[test]
fn retry_rechecks_staged_grok_after_the_publish_checkpoint() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    set_up(&root);
    add_grok(&root);
    let original = image(&root);
    let live = root.clone();
    control.hook.replace(Some((
        "retired.grok.before",
        Box::new(move || {
            let dirs = retry_work(&live).join("retired-next/v2");
            let home = fs::read_dir(dirs)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.is_dir())
                .unwrap();
            put(&home, "auth.json", "fixture-torn-grok");
        }),
    )));
    assert_eq!(job.import_legacy(false), Err(Error::Conflict));
    assert_eq!(image(&root), original);
    assert_eq!(grok_homes(&root), 0);
    assert!(!job.recover().unwrap());
}

#[test]
fn recovery_leaves_a_concurrent_grok_home_even_if_its_bytes_match() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    set_up(&root);
    add_grok(&root);
    let original = image(&root);
    let live = root.clone();
    control.hook.replace(Some((
        "retired.grok.before",
        Box::new(move || {
            let dirs = retry_work(&live).join("retired-next/v2");
            let name = fs::read_dir(dirs)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.is_dir())
                .unwrap();
            let home = live.join("v2").join(name.file_name().unwrap());
            fs::create_dir(&home).unwrap();
            put(&home, "auth.json", GROK_AUTH);
        }),
    )));
    assert_eq!(job.import_legacy(false), Err(Error::Recovery));
    assert_eq!(image(&root), original);
    assert_eq!(grok_homes(&root), 1);
    assert_eq!(job.recover(), Err(Error::Recovery));
    assert_eq!(grok_homes(&root), 1);
}

#[test]
fn recovery_rechecks_the_copy_it_is_about_to_restore() {
    let (_baseline, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let baseline = Control::default();
    let job = baseline.job(&env);
    job.import_legacy(false).unwrap();
    baseline.events.borrow_mut().clear();
    set_up(&root);
    job.import_legacy(false).unwrap();
    let after_auth = baseline
        .events
        .borrow()
        .iter()
        .position(|event| *event == "retired.auth.after")
        .unwrap()
        + 1;

    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    set_up(&root);
    let original = image(&root);
    let live = root.clone();
    control.events.borrow_mut().clear();
    control.fail_at.set(after_auth);
    control.hook.replace(Some((
        "retired.restore.before",
        Box::new(move || {
            put(
                &retry_work(&live),
                "retired-restore",
                "fixture-torn-restore",
            );
        }),
    )));
    assert_eq!(job.import_legacy(false), Err(Error::Recovery));
    assert_eq!(
        get(&root, "plugin-auth.json")["factory"]["access"],
        "fake-access-one"
    );
    assert!(job.recover().unwrap());
    assert_eq!(image(&root), original);
}

#[test]
fn retry_preview_reports_insufficient_space_without_stopping_or_writing() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    control.stopped.set(false);
    control.full.set(true);
    assert_eq!(job.import_legacy(true).unwrap(), "Already upgraded.\n");
    set_up(&root);
    let before = image(&root);
    assert_eq!(job.import_legacy(true), Err(Error::Space));
    assert!(!control.stopped.get());
    assert_eq!(image(&root), before);
    assert!(!job.recover().unwrap());
}

#[test]
fn disabled_discovery_does_not_open_retired_credential_inputs() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let control = Control::default();
    let job = control.job(&env);
    job.import_legacy(false).unwrap();
    put(&root, "settings.json", r#"{"noAccountDiscovery":true}"#);
    for file in [
        "logins.json",
        "migrations.json",
        "qoder.json",
        "providers.json",
        "plugin-auth.json",
    ] {
        let path = root.join(file);
        if path.is_file() {
            fs::remove_file(&path).unwrap();
        }
        fs::create_dir(path).unwrap();
    }
    put(&root, "kiro-auth-token.json", "fixture-standalone");
    let before = support::image(&root);
    control.stopped.set(false);
    for preview in [true, false] {
        let report = job.import_legacy(preview).unwrap();
        assert!(report.contains("discovery is off"), "{report}");
        assert!(!report.contains("kiro-auth-token.json"));
        assert!(!control.stopped.get());
        assert_eq!(support::image(&root), before);
    }
}

#[test]
fn unknown_cli_or_explicit_stop_does_not_promote_a_managed_standby() {
    for flags in [
        json!({}),
        json!({"first":true}),
        json!({"on":false}),
        json!({"paused":true}),
        json!({"offUntil":"2099-01-01T00:00:00Z"}),
    ] {
        let (_tmp, env) = sandbox("portable");
        let root = env.locate().unwrap().unwrap();
        let mut own = json!({"agent":"devin", "user":"cli"});
        own.as_object_mut()
            .unwrap()
            .extend(flags.as_object().unwrap().clone());
        let managed = json!({"agent":"devin", "user":"managed", "home":"devin/seat"});
        put(&root, "logins.json", json!([own, managed]).to_string());
        fs::create_dir_all(root.join("devin/seat/devin")).unwrap();
        put(
            &root,
            "devin/seat/devin/credentials.toml",
            "windsurf_api_key = \"fixture-managed\"\n",
        );
        let report = Control::default().job(&env).import_legacy(false).unwrap();
        assert!(report.contains("Retired devin: 1 skipped"));
        let directory = project(&root);
        let snapshot = directory.accounts().unwrap();
        let seat = &snapshot.accounts["devin"][0];
        assert_eq!(seat.login.user, "managed");
        assert!(!seat.login.enabled(), "{flags}");
    }
}
