// SPDX-License-Identifier: GPL-3.0-only
//! Pages against a running daemon (`cargo test -p skill-app -- --ignored`):
//! a page's requests carried out by the daemon client, the answers given
//! back to the page. Here, not in skill-app-core, as they take the pages.

mod daemon {
    use std::time::Duration;

    use crate::daemon::*;

    /// Find's labels search against the daemon: the closest by meaning
    /// first (needs labels like "deep focus while coding").
    #[test]
    #[ignore = "needs a daemon with labels"]
    fn live_text_search_finds_by_meaning() {
        use crate::pages::search;
        let client = DaemonClient::from_env();
        let mut s = search::State {
            query: "concentrating on programming".into(),
            ..search::State::default()
        };
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        // (the labels' part of the one search)
        for r in s.update(search::Msg::Search) {
            if format!("{r:?}").contains("labels/search") {
                run(&client, r, &mut needs, &mut fetched).expect("search");
            }
        }
        s.receive(&fetched, None);
        let top = &s.text.as_ref().expect("results")[0];
        assert_eq!(top["text"], "deep focus while coding", "{:?}", s.text);
    }

    /// Virtual devices against the daemon: a preset starts the source and a
    /// session records from it; Stop ends both.
    #[test]
    #[ignore = "needs a daemon"]
    fn live_virtual_device_starts_records_and_stops() {
        use crate::pages::virtual_devices as vd;
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let mut s = vd::State::default();
        s.update(vd::Msg::Select(0)); // Muse S: 4 channels
        for r in s.update(vd::Msg::Start) {
            run(&client, r, &mut needs, &mut fetched).expect("start");
        }
        s.receive(&fetched);
        assert_eq!(s.running, Some(true));
        std::thread::sleep(Duration::from_secs(6));
        let st: skill_daemon_common::StatusResponse = client.get("/v1/status").expect("status");
        assert_eq!((st.state.as_str(), st.eeg_channel_count), ("connected", 4), "{st:?}");
        assert!(st.sample_count > 0);
        fetched.clear();
        for r in s.update(vd::Msg::Stop) {
            run(&client, r, &mut needs, &mut fetched).expect("stop");
        }
        s.receive(&fetched);
        assert_eq!(s.running, Some(false));
    }

    /// A label added through the form is in the daemon, starting when the
    /// form opened.
    #[test]
    #[ignore = "needs a daemon"]
    fn live_label_entry_saves() {
        use crate::pages::label_entry;
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let mut s = label_entry::State::default();
        let opened = chrono::Utc::now().timestamp() - 30;
        for r in s.open(opened) {
            run(&client, r, &mut needs, &mut fetched).expect("recent");
        }
        s.receive(&std::mem::take(&mut fetched), None);
        s.text = "skill-app label entry test".into();
        let (sent, _) = s.update(label_entry::Msg::Save);
        for r in sent {
            run(&client, r, &mut needs, &mut fetched).expect("save");
        }
        assert!(s.receive(&fetched, None), "saved");
        let labels: Vec<serde_json::Value> = client.get("/v1/labels").expect("labels");
        let made = labels
            .iter()
            .find(|l| l["text"] == "skill-app label entry test")
            .expect("the label");
        assert_eq!(
            made["eeg_start"].as_i64(),
            Some(opened),
            "it starts when the form opened"
        );
        let id = made["id"].as_i64().unwrap();
        client
            .call(Method::Delete, &format!("/v1/labels/{id}"), &())
            .expect("tidy up");
    }

    /// Settings → Devices against the daemon: a credential set through the
    /// tab is stored, the rest of the config kept, and put back after.
    #[test]
    #[ignore = "needs a daemon"]
    fn live_device_credential_round_trip() {
        use crate::pages::settings::devices;
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let before: serde_json::Value = client.get(devices::API_PATH).expect("api config");
        let mut s = devices::State::default();
        for r in devices::on_enter() {
            run(&client, r, &mut needs, &mut fetched).expect("reads");
        }
        s.receive(&std::mem::take(&mut fetched));
        s.update(devices::Msg::EditCredential("idun_api_token"));
        s.editing.as_mut().unwrap().1 = "skill-app-test-token".into();
        for r in s.update(devices::Msg::SaveCredential) {
            run(&client, r, &mut needs, &mut fetched).expect("save");
        }
        let after: serde_json::Value = client.get(devices::API_PATH).expect("api config");
        assert_eq!(after["idun_api_token"], "skill-app-test-token");
        assert_eq!(after["brainmaster_model"], before["brainmaster_model"], "the rest kept");
        client.post(devices::API_PATH, &before).expect("restore");
    }

    /// Settings → Sleep and UMAP against a real daemon: what the pages send
    /// (whole configs, bare) is what the daemon keeps. Run as
    /// `live_download_actions` says.
    #[test]
    #[ignore = "needs a running daemon"]
    fn live_settings_round_trip() {
        use crate::pages::settings::{TabData, sleep, umap};
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let read = |path: &str| client.get::<serde_json::Value>(path).expect(path);

        let mut d = TabData {
            value: Some(read(sleep::PATH)),
            ..TabData::default()
        };
        for r in sleep::update(&mut d, &sleep::Msg::Preset(2)) {
            run(&client, r, &mut needs, &mut fetched).expect("save sleep");
        }
        let now = read(sleep::PATH);
        assert_eq!(
            (now["bedtime"].as_str(), now["preset"].as_str()),
            (Some("01:00"), Some("night_owl"))
        );
        for r in sleep::update(&mut d, &sleep::Msg::Wake(sleep::STEP_MINUTES)) {
            run(&client, r, &mut needs, &mut fetched).expect("save sleep");
        }
        assert_eq!(read(sleep::PATH)["wake_time"], "09:15");

        let mut u = TabData {
            value: Some(read(umap::PATH)),
            ..TabData::default()
        };
        umap::update(&mut u, &umap::Msg::Set("n_epochs", serde_json::json!(1500)));
        for r in umap::update(&mut u, &umap::Msg::Apply) {
            run(&client, r, &mut needs, &mut fetched).expect("save umap");
        }
        assert_eq!(read(umap::PATH)["n_epochs"], 1500);
        for r in umap::update(&mut u, &umap::Msg::Reset) {
            run(&client, r, &mut needs, &mut fetched).expect("reset umap");
        }
        assert_eq!(read(umap::PATH)["n_epochs"], 500);

        // Screenshots: a switch saves at once, and the save keeps the rest.
        use crate::pages::settings::screenshots;
        let mut sc = screenshots::State::default();
        sc.receive(
            &[client
                .fetch(&Fetch::get(screenshots::PATH, screenshots::TAG))
                .expect("screenshot config")],
            None,
        );
        let before = read(screenshots::PATH);
        for r in sc.update(screenshots::Msg::Switch("session_only")) {
            run(&client, r, &mut needs, &mut fetched).expect("save screenshots");
        }
        let after = read(screenshots::PATH);
        assert_eq!(after["session_only"], !before["session_only"].as_bool().unwrap());
        assert_eq!(after["interval_secs"], before["interval_secs"]);
        for r in sc.update(screenshots::Msg::Switch("session_only")) {
            run(&client, r, &mut needs, &mut fetched).expect("put it back");
        }
        assert_eq!(read(screenshots::PATH), before);
        fetched.clear();

        // Goals: the daily goal as the daemon reads it, and a DND field.
        use crate::pages::settings::goals;
        let mut g = goals::State::default();
        let goal_before = read(goals::GOAL_PATH);
        for r in g.update(goals::Msg::Goal(45)) {
            run(&client, r, &mut needs, &mut fetched).expect("save goal");
        }
        assert_eq!(read(goals::GOAL_PATH)["value"], 45);
        g.receive(&[client
            .fetch(&Fetch::get(goals::DND_PATH, goals::DND))
            .expect("dnd config")]);
        let dnd_before = read(goals::DND_PATH);
        for r in g.update(goals::Msg::Dnd("focus_threshold", serde_json::json!(75))) {
            run(&client, r, &mut needs, &mut fetched).expect("save dnd");
        }
        let after = read(goals::DND_PATH);
        assert_eq!(after["focus_threshold"].as_f64(), Some(75.0));
        assert_eq!(after["duration_secs"], dnd_before["duration_secs"], "the rest kept");
        client.post(goals::DND_PATH, &dnd_before).expect("restore dnd");
        client
            .post(goals::GOAL_PATH, &serde_json::json!({ "value": goal_before["value"] }))
            .expect("restore goal");
        fetched.clear();

        // EXG: overlap (saved now; `{ overlapSecs }` was not), a model family
        // chosen by the daemon, a filter field; each put back after.
        use crate::pages::settings::exg;
        let mut x = exg::State::default();
        let overlap_before = read(exg::OVERLAP_PATH);
        for r in x.update(exg::Msg::Overlap(2.5)) {
            run(&client, r, &mut needs, &mut fetched).expect("save overlap");
        }
        assert_eq!(read(exg::OVERLAP_PATH)["value"].as_f64(), Some(2.5));
        let model_before = read(exg::MODEL_PATH);
        for r in x.update(exg::Msg::SelectFamily("luna-base".into())) {
            run(&client, r, &mut needs, &mut fetched).expect("select family");
        }
        x.receive(&std::mem::take(&mut fetched), None);
        assert_eq!(x.catalog.as_ref().unwrap()["active_family"], "luna-base");
        assert_eq!(read(exg::MODEL_PATH)["model_backend"], "luna");
        let filter_before = read(exg::FILTER_PATH);
        x.receive(
            &[client
                .fetch(&Fetch::get(exg::FILTER_PATH, "exg.filter"))
                .expect("filter")],
            None,
        );
        for r in x.update(exg::Msg::Filter("low_pass_hz", serde_json::json!(30.0))) {
            run(&client, r, &mut needs, &mut fetched).expect("save filter");
        }
        let f = read(exg::FILTER_PATH);
        assert_eq!(f["low_pass_hz"].as_f64(), Some(30.0));
        assert_eq!(f["notch"], filter_before["notch"], "the rest kept");
        client.post(exg::FILTER_PATH, &filter_before).expect("restore filter");
        client.post(exg::MODEL_PATH, &model_before).expect("restore model");
        client
            .post(exg::OVERLAP_PATH, &overlap_before)
            .expect("restore overlap");
        assert_eq!(read(exg::MODEL_PATH), model_before);
        fetched.clear();

        // LLM: an inference field saved whole, then put back. (Starting the
        // server is not tried: on a real daemon that loads a model.)
        use crate::pages::settings::llm;
        let mut lm = llm::State::default();
        let llm_before = read(llm::CONFIG_PATH);
        lm.receive(&[client
            .fetch(&Fetch::get(llm::CONFIG_PATH, "llm.config"))
            .expect("llm config")]);
        for r in lm.update(llm::Msg::Config("parallel", serde_json::json!(2))) {
            run(&client, r, &mut needs, &mut fetched).expect("save llm config");
        }
        let after = read(llm::CONFIG_PATH);
        assert_eq!(after["parallel"], 2);
        assert_eq!(after["tools"], llm_before["tools"], "nested settings kept");
        client.post(llm::CONFIG_PATH, &llm_before).expect("restore llm config");
        assert_eq!(read(llm::CONFIG_PATH), llm_before);
        fetched.clear();

        // Voice: the voice and preloading, through the daemon's own engine
        // routes (nothing is spoken), then put back.
        use crate::pages::settings::tts;
        let mut v = tts::State::default();
        let voices = read("/v1/tts/voices");
        let preload_before = read(tts::PRELOAD_PATH);
        if let Some(pick) = voices["voices"]
            .as_array()
            .and_then(|a| a.last())
            .and_then(|x| x.as_str())
        {
            for r in v.update(tts::Msg::Voice(pick.into())) {
                run(&client, r, &mut needs, &mut fetched).expect("set voice");
            }
            assert_eq!(read("/v1/tts/voices")["current"], pick);
            assert_eq!(read(tts::ENGINE_PATH)["voice"], pick, "kept in settings");
            if let Some(cur) = voices["current"].as_str() {
                client
                    .post("/v1/tts/voice", &serde_json::json!({ "value": cur }))
                    .expect("restore voice");
            }
        }
        let flip = !preload_before["value"].as_bool().unwrap_or(true);
        for r in v.update(tts::Msg::Preload(flip)) {
            run(&client, r, &mut needs, &mut fetched).expect("set preload");
        }
        assert_eq!(read(tts::PRELOAD_PATH)["value"], flip);
        client
            .post(tts::PRELOAD_PATH, &serde_json::json!({ "value": !flip }))
            .expect("restore preload");
        fetched.clear();

        // Embeddings: re-embedding goes to the labels (and answers how many),
        // the watchdog saves whole and is put back. (Switching the model is
        // not tried: it downloads one.)
        use crate::pages::settings::embeddings;
        let mut em = embeddings::State::default();
        for r in em.update(embeddings::Msg::Reembed) {
            run(&client, r, &mut needs, &mut fetched).expect("re-embed labels");
        }
        em.receive(&std::mem::take(&mut fetched), None);
        assert!(em.notice.as_ref().is_some_and(|(ok, _)| *ok), "{:?}", em.notice);
        let wd_before = read(embeddings::WATCHDOG_PATH);
        em.receive(
            &[client
                .fetch(&Fetch::get(embeddings::WATCHDOG_PATH, "emb.watchdog"))
                .expect("watchdog")],
            None,
        );
        for r in em.update(embeddings::Msg::Watchdog("timeout_secs", serde_json::json!(30))) {
            run(&client, r, &mut needs, &mut fetched).expect("save watchdog");
        }
        assert_eq!(read(embeddings::WATCHDOG_PATH)["timeout_secs"], 30);
        client
            .post(embeddings::WATCHDOG_PATH, &wd_before)
            .expect("restore watchdog");
        fetched.clear();

        // Tools: a tool setting saves the whole LLM config (put back), and
        // switching a skill off lands in the daemon's disabled list.
        use crate::pages::settings::tools;
        let llm_before = read(crate::pages::settings::llm::CONFIG_PATH);
        let mut tl = tools::State::default();
        for r in tools::on_enter() {
            run(&client, r, &mut needs, &mut fetched).expect("tools reads");
        }
        tl.receive(&std::mem::take(&mut fetched), None);
        for r in tl.update(tools::Msg::Set(vec!["retry", "base_delay_ms"], serde_json::json!(3000))) {
            run(&client, r, &mut needs, &mut fetched).expect("save tools");
        }
        let after = read(crate::pages::settings::llm::CONFIG_PATH);
        assert_eq!(after["tools"]["retry"]["base_delay_ms"], 3000);
        assert_eq!(after["model_path"], llm_before["model_path"], "the rest survives");
        client
            .post(crate::pages::settings::llm::CONFIG_PATH, &llm_before)
            .expect("restore llm config");
        let first = tl
            .skills
            .as_ref()
            .and_then(|l| l.first())
            .map(|s| s["name"].as_str().unwrap().to_string());
        if let Some(name) = first {
            for r in tl.update(tools::Msg::Skill(name.clone(), false)) {
                run(&client, r, &mut needs, &mut fetched).expect("disable skill");
            }
            assert!(
                read(tools::DISABLED_PATH)["value"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!(name))
            );
            for r in tl.update(tools::Msg::AllSkills(true)) {
                run(&client, r, &mut needs, &mut fetched).expect("enable all");
            }
            assert_eq!(read(tools::DISABLED_PATH)["value"], serde_json::json!([]));
        }
        fetched.clear();

        // Calibration: a new profile is made as named (the `{ profile }`
        // wrapper used to make a copy of the default), then deleted.
        use crate::pages::settings::calibration;
        let mut cal = calibration::State::default();
        cal.update(calibration::Msg::New);
        if let Some(p) = cal.editing.as_mut() {
            p["name"] = serde_json::json!("skill-app live test");
        }
        for r in cal.update(calibration::Msg::Save) {
            run(&client, r, &mut needs, &mut fetched).expect("create profile");
        }
        for r in cal.receive(&std::mem::take(&mut fetched)) {
            run(&client, r, &mut needs, &mut fetched).expect("make it active");
        }
        cal.receive(&std::mem::take(&mut fetched));
        let made = cal
            .profiles
            .iter()
            .flatten()
            .find(|p| p["name"] == "skill-app live test")
            .cloned()
            .expect("the profile, as named");
        let id = made["id"].as_str().unwrap().to_string();
        assert_eq!(cal.active, id, "the new profile is the active one");
        for r in cal.update(calibration::Msg::Delete(id.clone())) {
            run(&client, r, &mut needs, &mut fetched).expect("delete profile");
        }
        cal.receive(&std::mem::take(&mut fetched));
        assert!(!cal.profiles.iter().flatten().any(|p| p["id"] == id.as_str()));

        // API tokens: create (its secret comes back once), revoke, delete.
        use crate::pages::settings::tokens;
        let mut tk = tokens::State {
            name: "skill-app live test".into(),
            ..tokens::State::default()
        };
        for r in tk.update(tokens::Msg::Create) {
            run(&client, r, &mut needs, &mut fetched).expect("create token");
        }
        tk.receive(&std::mem::take(&mut fetched));
        let created = tk.created.clone().expect("the new token, with its secret");
        assert!(created["token"].as_str().is_some_and(|s| s.len() > 16));
        let id = created["id"].as_str().unwrap().to_string();
        assert!(tk.list.as_ref().unwrap().iter().any(|t| t["id"] == id));
        for r in tk.update(tokens::Msg::Revoke(id.clone())) {
            run(&client, r, &mut needs, &mut fetched).expect("revoke");
        }
        tk.receive(&std::mem::take(&mut fetched));
        let mine = |tk: &tokens::State| tk.list.as_ref().unwrap().iter().find(|t| t["id"] == id).cloned();
        assert_eq!(mine(&tk).unwrap()["revoked"], true);
        for r in tk.update(tokens::Msg::Delete(id.clone())) {
            run(&client, r, &mut needs, &mut fetched).expect("delete");
        }
        tk.receive(&std::mem::take(&mut fetched));
        assert!(mine(&tk).is_none());
    }
}

mod events {
    use std::time::Duration;

    use crate::events::*;

    /// An SSVEP run against the daemon: started from the page's state, its
    /// state events arrive and the page follows them; stopped after.
    #[test]
    #[ignore = "needs a daemon with a device streaming"]
    fn live_ssvep_run_follows_the_daemons_events() {
        use crate::pages::ssvep;
        use std::sync::mpsc;
        let client = crate::daemon::DaemonClient::from_env();
        let (tx, rx) = mpsc::channel();
        spawn(client.base_url().to_string(), move |e| tx.send(e).is_ok());
        std::thread::sleep(Duration::from_millis(500));
        let mut page = ssvep::State::default();
        page.update(ssvep::Msg::Layout("yes-no".into()));
        for r in page.update(ssvep::Msg::Start) {
            if let crate::daemon::Request::Call { method, path, body, .. } = r {
                let a = client.call(method, &path, &body).expect("start");
                assert_eq!(a["ok"], true, "{a}");
            }
        }
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < until && page.run.is_none() {
            if let Ok(e) = rx.recv_timeout(Duration::from_secs(1)) {
                page.event(&e);
            }
        }
        let _ = client.call(crate::daemon::Method::Post, "/v1/ssvep/stop", &serde_json::json!({}));
        let run = page.run.expect("a run from the daemon's events");
        assert_eq!(run["layout"]["id"], "yes-no");
        eprintln!(
            "phase {} with {} targets",
            run["phase"],
            run["frequencies"].as_array().map_or(0, |f| f.len())
        );
    }
}
