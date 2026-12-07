use super::*;

/// B moved by hand: a press each way puts it back exactly; the window
/// kept where both are.
#[test]
fn the_second_recording_is_moved_by_hand() {
    let mut r = Replay::new("a".into(), "A".into(), 1000.0, 1100.0);
    r.beside = Some(Box::new(Replay::new("b".into(), "B".into(), 5000.0, 5100.0)));
    for _ in 0..3 {
        nudge(&mut r, 0.1, 10.0);
    }
    for _ in 0..3 {
        nudge(&mut r, -0.1, 10.0);
    }
    assert_eq!(r.offset, 0.0, "back from its start exactly");
    nudge(&mut r, 1.0, 10.0);
    assert_eq!(r.first(), 999.0, "B begun a second before A: shown from there");
    r.at = 1095.0;
    nudge(&mut r, -1.0, 10.0);
    assert_eq!(r.at, 1090.0, "the window kept within the recordings");
    crate::i18n::set_language("en");
    assert_eq!(signed_seconds(-0.1), "−0.1s");
    assert_eq!(signed_seconds(1.0), "+1.0s");
}

fn sine(hz: f64, rate: f64, n: usize, amp: f64) -> Vec<f32> {
    (0..n)
        .map(|k| (amp * (std::f64::consts::TAU * hz * k as f64 / rate).sin()) as f32)
        .collect()
}

#[test]
fn the_choices_are_kept_but_not_pause_and_the_notch_follows_the_mains() {
    let o = Options {
        seconds: 30,
        scale: 100,
        band: false,
        notch: 60,
        paused: true,
    };
    let back: Options = serde_json::from_str(&serde_json::to_string(&o).unwrap()).unwrap();
    assert_eq!(back, Options { paused: false, ..o });
    assert_eq!(mains(&serde_json::json!({ "notch": "Hz50" })), 50);
    assert_eq!(mains(&serde_json::json!({ "notch": null })), 0);
    let old: Options = serde_json::from_str(r#"{"seconds":10}"#).unwrap();
    assert_eq!(
        old,
        Options {
            seconds: 10,
            ..Options::default()
        },
        "missing fields default"
    );
}

#[test]
fn the_fft_finds_a_tone_and_its_band() {
    let rate = 256.0;
    let (p, step) = spectrum(&sine(10.0, rate, 512, 20.0), rate);
    let peak = (0..p.len()).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap();
    assert!((peak as f64 * step - 10.0).abs() <= step, "{}", peak as f64 * step);
    let s = shares(&p, step);
    assert!(s[2] > 0.9, "alpha: {s:?}");
}

#[test]
fn the_notch_takes_out_the_mains_and_keeps_alpha() {
    let rate = 256.0;
    let o = Options {
        band: true,
        notch: 50,
        ..Options::default()
    };
    let run = |hz: f64| {
        let mut c = Chain::new(&o, rate);
        let out: Vec<f64> = sine(hz, rate, 2048, 50.0)
            .iter()
            .map(|&x| c.run(f64::from(x)))
            .collect();
        out[1024..].iter().map(|v| v.abs()).fold(0.0, f64::max)
    };
    assert!(run(50.0) < 2.0, "50 Hz left: {}", run(50.0));
    assert!(run(10.0) > 45.0, "10 Hz lost: {}", run(10.0));
}

/// A big cap's worst case: 32 channels at 1000 Hz, 30 seconds across.
#[test]
fn a_frame_of_a_big_cap_is_quick() {
    let rate = 1000.0;
    let o = Options {
        seconds: 30,
        ..Options::default()
    };
    let f = Feed::new(o);
    {
        let mut r = f.ring.lock().unwrap();
        r.rate = rate;
        for k in 0..30_000 {
            let v: Vec<f32> = (0..32).map(|c| ((k * (c + 1)) as f32 * 0.01).sin() * 20.0).collect();
            r.push(&v, &o);
        }
    }
    let t0 = std::time::Instant::now();
    let fr = draw_from(&f, &o, 1200, 320, 120, u32::MAX).unwrap();
    let took = t0.elapsed();
    assert_eq!(fr.shares.len(), 32);
    eprintln!("a 32-channel frame: {took:?}");
    // (well under the 1.2 s it took drawn as paths, even on a busy
    // machine; a debug build is several times slower)
    assert!(took < std::time::Duration::from_millis(if cfg!(debug_assertions) { 2000 } else { 120 }));
}

/// What is shown saved: a picture of the traces over the spectra (the
/// bands beside), a CSV of the samples with the channels' names; to the
/// test's own folder, not Downloads.
#[test]
fn what_is_shown_is_saved_as_a_picture_and_as_data() {
    let o = Options::default();
    let f = Feed::new(o);
    {
        let mut r = f.ring.lock().unwrap();
        r.rate = 256.0;
        for k in 0..256 * 6 {
            r.push(&[(k as f32 * 0.25).sin() * 20.0, (k as f32 * 0.1).cos() * 10.0], &o);
        }
    }
    *f.names.lock().unwrap() = vec!["TP9".into(), "AF7".into()];
    let (w, h, px) = picture(&f, &o).expect("a picture");
    assert_eq!((w, h), (W + BW, 2 * 2 * ROW), "two rows of traces over two of spectra");
    assert_eq!(px.len(), (w * h * 4) as usize);
    let text = data_table(&f, f64::from(o.seconds)).expect("the data");
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("seconds,TP9,AF7"));
    let rows: Vec<&str> = lines.collect();
    assert_eq!(rows.len(), 256 * o.seconds as usize, "a row a sample of the window");
    assert!(
        rows.iter().all(|r| r.split(',').count() == 3),
        "every row as wide as its head"
    );
    let to = save_path("png").unwrap();
    assert!(
        !to.starts_with(dirs::download_dir().unwrap_or_default()),
        "not the user's Downloads"
    );
}

/// Side by side, saved: both recordings' columns, each value at its
/// time in the window, empty where a recording has none then.
#[test]
fn two_recordings_are_saved_on_one_time_line() {
    // A: 4 a second from the window's start; B: 2 a second, a second in
    let a: VecDeque<f32> = (0..8).map(|k| k as f32).collect();
    let b: VecDeque<f32> = [10.0, 11.0].into_iter().collect();
    let cols = [
        ("A TP9".to_string(), (&a, 4.0, Some((0.0, 4.0)))),
        ("B TP9".to_string(), (&b, 2.0, Some((1.0, 2.0)))),
    ];
    let text = table(&cols, 2.0);
    let rows: Vec<&str> = text.lines().collect();
    assert_eq!(rows[0], "seconds,A TP9,B TP9");
    assert_eq!(rows[1], "0.0000,0.000,");
    assert_eq!(rows[5], "1.0000,4.000,10.000", "B's first sample, a second in");
    assert_eq!(rows[6], "1.2500,5.000,", "B's not repeated between its samples");
    assert_eq!(rows[7], "1.5000,6.000,11.000");
    assert_eq!(text.matches(",11.000").count(), 1);
    assert_eq!(rows.len(), 9);
    // live: the newest, up to the window's end
    let live = table(&[("TP9".to_string(), (&a, 4.0, None))], 4.0);
    assert!(live.lines().nth(1).unwrap().starts_with("2.0000,0.000"), "{live}");
}

/// Side by side: the second recording's rows under the first's, its
/// labels drawn down its own rows only, as far into it as the first is
/// into its own.
#[test]
fn two_recordings_are_drawn_one_under_the_other() {
    let o = Options {
        seconds: 5,
        ..Options::default()
    };
    let wave: VecDeque<f32> = (0..256 * 5).map(|k| (k as f32 * 0.1).sin()).collect();
    let rows = [(&wave, 256.0, None), (&wave, 256.0, None), (&wave, 128.0, None)];
    let lines = [(2.0, Rows::First), (4.0, Rows::Beside)];
    let f = paint(&o, (1000, 100, 100), &rows, 2, &lines).unwrap();
    assert_eq!(f.height, 300);
    let alpha_at = |x: usize, y: usize| f.traces[(y * 1000 + x) * 4 + 3];
    // (the first's label at 3/5 across, in its rows; the second's at 1/5, in its)
    assert!(alpha_at(600, 5) > 200 && alpha_at(600, 150) > 200);
    assert_eq!(alpha_at(600, 250), 0, "not down the second's rows");
    assert!(alpha_at(200, 250) > 200);
    assert_eq!(alpha_at(200, 5), 0, "not down the first's rows");
    // (the line between the two, three pixels)
    assert!((199..=201).all(|y| alpha_at(5, y) > 200), "a strong divider");

    let mut a = Replay::new("a".into(), "A".into(), 1000.0, 1100.0);
    a.beside = Some(Box::new(Replay::new("b".into(), "B".into(), 5000.0, 5030.0)));
    assert_eq!(a.beside_at(1010.0), Some(("b".into(), 5010.0)));
    assert_eq!(
        a.beside_at(1090.0),
        Some(("b".into(), 5090.0)),
        "past its end: blank, as far in"
    );
    assert_eq!(Replay::new("a".into(), "A".into(), 0.0, 1.0).beside_at(0.0), None);
    // (the slider goes as far as the longer goes)
    assert_eq!(a.last(5.0), 1095.0);
    let mut b = Replay::new("a".into(), "A".into(), 0.0, 10.0);
    b.beside = Some(Box::new(Replay::new("b".into(), "B".into(), 100.0, 160.0)));
    assert_eq!(b.last(5.0), 55.0);
    assert_eq!(b.beside_at(55.0), Some(("b".into(), 155.0)));
    // Lined up on labels 10 s further into B: B's window 10 s on, and
    // the slider from 10 s before A's start (B began first)
    a.offset = 10.0;
    assert_eq!(a.beside_at(1010.0), Some(("b".into(), 5020.0)));
    assert_eq!((a.first(), a.last(5.0)), (990.0, 1095.0));
    b.offset = -20.0;
    assert_eq!((b.first(), b.last(5.0)), (0.0, 75.0), "B, 20 s later, ends at 80");
}

/// A recording's window is drawn from where its samples begin, as far
/// as they go: one that starts a second in and lasts two, from 1/5 to
/// 3/5 across.
#[test]
fn a_window_part_filled_is_drawn_where_its_samples_are() {
    let o = Options {
        seconds: 5,
        ..Options::default()
    };
    let wave: VecDeque<f32> = (0..256 * 2).map(|k| (k as f32 * 0.1).sin()).collect();
    let f = paint(&o, (1000, 100, 100), &[(&wave, 256.0, Some((1.0, 256.0)))], 1, &[]).unwrap();
    let inked = |x0: usize, x1: usize| (0..100).any(|y| (x0..x1).any(|x| f.traces[(y * 1000 + x) * 4 + 3] > 100));
    assert!(!inked(0, 195), "nothing before its first sample");
    assert!(inked(205, 595));
    assert!(!inked(605, 1000), "nothing after its last");
}

/// A mark two seconds ago is a line two fifths from the right of a
/// five-second window.
#[test]
fn a_mark_is_drawn_where_it_was() {
    let o = Options {
        seconds: 5,
        ..Options::default()
    };
    // (drawn from its own samples: the feed is shared with tests that
    // open a recording in it)
    let wave: VecDeque<f32> = (0..256 * 5).map(|k| (k as f32 * 0.1).sin()).collect();
    let f = paint(&o, (1000, 100, 100), &[(&wave, 256.0, None)], 1, &[(2.0, Rows::All)]).unwrap();
    let alpha_at = |x: usize, y: usize| f.traces[(y * 1000 + x) * 4 + 3];
    assert!(alpha_at(600, 5) > 200, "the line at 3/5: {}", alpha_at(600, 5));
    assert_eq!(alpha_at(300, 5), 0, "nothing elsewhere at the top");
}

#[test]
fn changing_the_filter_refilters_what_is_kept() {
    let mut r = Ring {
        rate: 256.0,
        ..Ring::default()
    };
    let raw = Options {
        band: false,
        ..Options::default()
    };
    for x in sine(10.0, 256.0, 512, 10.0) {
        r.push(&[x + 500.0], &raw);
    }
    assert!(r.shown[0].iter().all(|v| *v > 480.0), "no filter: the offset stays");
    r.refilter(&Options::default());
    let tail: Vec<f32> = r.shown[0].iter().skip(256).copied().collect();
    assert!(tail.iter().all(|v| v.abs() < 15.0), "band-passed: the offset is gone");
}

/// A recording's samples a second by its clock: a slow virtual device's
/// 247 for a stated 256; a gap (half the samples) or too few, not known.
#[test]
fn a_recordings_pace_is_measured_by_its_clock() {
    let t = 1_795_840_599.0;
    let slow = pace(256.0, Some((t, t + 1242.0 / 247.2)), 1243).unwrap();
    assert!((slow - 247.2).abs() < 0.01, "{slow}");
    assert_eq!(pace(256.0, Some((t, t + 5.0)), 640), None, "a gap: not a clock");
    assert_eq!(pace(256.0, Some((t, t)), 1), None);
    assert_eq!(pace(256.0, None, 1243), None);
}

/// A window of a recording whose clock ran slow reaches the right edge,
/// drawn by its pace; by its stated rate it would stop short.
#[test]
fn a_slow_recording_is_drawn_across_its_window() {
    let o = Options {
        seconds: 5,
        ..Options::default()
    };
    let wave: VecDeque<f32> = (0..1236).map(|k| (k as f32 * 0.3).sin()).collect();
    let inked =
        |f: &Frame, x0: usize, x1: usize| (0..100).any(|y| (x0..x1).any(|x| f.traces[(y * 1000 + x) * 4 + 3] > 100));
    let by_pace = paint(&o, (1000, 100, 100), &[(&wave, 256.0, Some((0.0, 247.2)))], 1, &[]).unwrap();
    assert!(inked(&by_pace, 985, 1000), "to the edge");
    let by_rate = paint(&o, (1000, 100, 100), &[(&wave, 256.0, Some((0.0, 256.0)))], 1, &[]).unwrap();
    assert!(!inked(&by_rate, 975, 1000), "short of it");
}

/// A recording's window as the engine sends it: `n` channels of `rate`
/// samples a second for `seconds` from `from`.
fn window(tag: &'static str, n: usize, rate: f64, from: f64, seconds: f64) -> crate::daemon::Fetched {
    let len = (rate * seconds) as usize;
    let data: Vec<Vec<f32>> = (0..n)
        .map(|c| (0..len).map(|k| (k as f32 * 0.2 + c as f32).sin() * 20.0).collect())
        .collect();
    crate::daemon::Fetched::Called {
        tag,
        response: serde_json::json!({
            "ok": true,
            "channels": (0..n).map(|c| format!("Ch{}", c + 1)).collect::<Vec<_>>(),
            "rate": rate,
            "fromUtc": from,
            "firstUtc": (len > 0).then_some(from),
            "lastUtc": (len > 0).then(|| from + (len - 1) as f64 / rate),
            "labels": [],
            "allLabels": [],
            "data": data,
        }),
    }
}

/// A feed of its own, two recordings side by side in it (A 1000–1100,
/// B 5000–5100), their windows yet to come.
fn side_by_side_feed(o: Options) -> Feed {
    let f = Feed::new(o);
    let mut r = Replay::new("a".into(), "A".into(), 1000.0, 1100.0);
    r.beside = Some(Box::new(Replay::new("b".into(), "B".into(), 5000.0, 5100.0)));
    *f.replay.lock().unwrap() = Some(r);
    f
}

/// Side by side, recordings of any number of channels each (4 and 8, 32
/// and 1, none and 4, at different rates): a row drawn for each channel of
/// each, named for it, the line between them where the first's end, each
/// row inked; saved, a column each.
#[test]
fn recordings_of_different_channel_counts_are_drawn_side_by_side() {
    let o = Options {
        seconds: 5,
        ..Options::default()
    };
    for (a, b, rate_b) in [
        (4, 8, 256.0),
        (8, 4, 256.0),
        (32, 1, 250.0),
        (1, 32, 500.0),
        (4, 4, 128.0),
        (0, 4, 256.0),
    ] {
        let f = side_by_side_feed(o);
        // (B's window may come first)
        f.receive(&[
            window(T_RAW_BESIDE, b, rate_b, 5010.0, 5.0),
            window(T_RAW, a, 256.0, 1010.0, 5.0),
        ]);
        let case = format!("{a} and {b}");
        let r = f.replay.lock().unwrap().clone().unwrap();
        let names = row_names(&r);
        assert_eq!(names.len(), a + b, "{case}: {names:?}");
        assert_eq!(
            names.first().map(String::as_str),
            Some(if a > 0 { "A Ch1" } else { "B Ch1" }),
            "{case}"
        );
        assert_eq!(
            names.last().map(String::as_str),
            Some(format!("B Ch{b}").as_str()),
            "{case}"
        );

        let row = 20;
        let fr = draw_from(&f, &o, 500, 100, row, u32::MAX).unwrap_or_else(|| panic!("{case}: drawn"));
        assert_eq!(fr.height, (a + b) as u32 * row, "{case}");
        assert_eq!(fr.shares.len(), a + b, "{case}");
        let alpha_at = |x: u32, y: u32| fr.traces[((y * 500 + x) * 4 + 3) as usize];
        for k in 0..(a + b) as u32 {
            let inked = (k * row..(k + 1) * row).any(|y| (100..400).any(|x| alpha_at(x, y) > 100));
            assert!(inked, "{case}: row {k} drawn");
        }
        if a > 0 {
            let split = a as u32 * row;
            assert!(
                (split - 1..=split + 1).all(|y| alpha_at(2, y) > 200),
                "{case}: the line between"
            );
        }

        let text = data_table(&f, 5.0).unwrap();
        let head: Vec<&str> = text.lines().next().unwrap().split(',').collect();
        assert_eq!(head.len(), 1 + a + b, "{case}: {head:?}");
        assert_eq!(head.iter().filter(|h| h.starts_with("B ")).count(), b, "{case}");
        assert!(
            text.lines().all(|l| l.split(',').count() == 1 + a + b),
            "{case}: every row as wide"
        );
        // (each recording's samples each once, at their own rate)
        let col = |name: &str| {
            let i = head.iter().position(|h| *h == name).unwrap();
            text.lines()
                .skip(1)
                .filter(|l| !l.split(',').nth(i).unwrap().is_empty())
                .count()
        };
        if a > 0 {
            assert_eq!(col("A Ch1"), 256 * 5, "{case}");
        }
        assert_eq!(col(&format!("B Ch{b}")), (rate_b * 5.0) as usize, "{case}");
    }
}

/// Many rows side by side (8 and 32): the picture shown kept within what
/// the screen can show, each row still drawn; saved, at full height.
#[test]
fn a_big_montage_side_by_side_is_shown() {
    let o = Options {
        seconds: 5,
        ..Options::default()
    };
    let f = side_by_side_feed(o);
    f.receive(&[
        window(T_RAW, 8, 256.0, 1010.0, 5.0),
        window(T_RAW_BESIDE, 32, 500.0, 5010.0, 5.0),
    ]);
    let shown = draw_from(&f, &o, W, BW, ROW, TALLEST).unwrap();
    assert!(shown.height <= TALLEST, "{}", shown.height);
    let row = shown.height / 40;
    assert_eq!(shown.height, 40 * row);
    let alpha_at = |x: u32, y: u32| shown.traces[((y * W + x) * 4 + 3) as usize];
    for k in 0..40 {
        assert!(
            (k * row..(k + 1) * row).any(|y| (100..1100).any(|x| alpha_at(x, y) > 100)),
            "row {k}"
        );
    }
    assert_eq!(
        draw_from(&f, &o, W, BW, ROW, u32::MAX).unwrap().height,
        40 * ROW,
        "saved: full height"
    );
}

/// A recording whose samples came at another rate than it says (a virtual
/// device that ran slow) says so, side by side which; at its rate, or a
/// hair off, nothing.
#[test]
fn a_recording_off_its_rate_says_so() {
    crate::i18n::set_language("en");
    let o = Options::default();
    let f = side_by_side_feed(o);
    // B's window: 1236 samples over 5 s (247.2 a second) for a stated 256
    let mut slow = window(T_RAW_BESIDE, 4, 256.0, 5010.0, 5.0);
    if let crate::daemon::Fetched::Called { response, .. } = &mut slow {
        let data: Vec<Vec<f32>> = (0..4).map(|_| vec![0.0; 1236]).collect();
        response["data"] = serde_json::json!(data);
        response["lastUtc"] = serde_json::json!(5010.0 + 1235.0 / 247.2);
    }
    f.receive(&[window(T_RAW, 4, 256.0, 1010.0, 5.0), slow]);
    let r = f.replay.lock().unwrap().clone().unwrap();
    assert_eq!(r.clock, Some((256.0, 256.0)));
    assert!((r.beside.as_ref().unwrap().clock.unwrap().0 - 247.2).abs() < 0.01);
    assert_eq!(
        off_rate(&r),
        "B · Recorded at 247.2 samples a second here, though it says 256"
    );
    let mut one = Replay::new("a".into(), "A".into(), 0.0, 10.0);
    assert_eq!(off_rate(&one), "", "not yet known");
    let mut see = |clock: (f64, f64)| {
        one.clock = Some(clock);
        one.off_rate = off_rate_now(one.off_rate, one.clock);
        off_rate(&one)
    };
    assert_eq!(see((258.6, 256.0)), "", "a packet off (a headset's window)");
    assert_eq!(
        see((244.5, 256.0)),
        "Recorded at 244.5 samples a second here, though it says 256"
    );
    // said, it stays said until near its rate (not on and off about 3%)
    assert_ne!(see((249.0, 256.0)), "", "2.7% off: still");
    assert_eq!(see((252.0, 256.0)), "", "1.6% off: no longer");
    assert_eq!(see((249.0, 256.0)), "", "2.7% off, not said before: not yet");
}

/// A recording's labels come with its first window; later windows, read
/// without them, keep them.
#[test]
fn all_a_recordings_labels_are_kept_from_its_first_window() {
    let f = side_by_side_feed(Options::default());
    let mut first = window(T_RAW, 4, 256.0, 1010.0, 5.0);
    if let crate::daemon::Fetched::Called { response, .. } = &mut first {
        response["allLabels"] = serde_json::json!([{ "at": 1012.0, "text": "blink" }]);
    }
    f.receive(&[first]);
    let labels = |f: &Feed| {
        f.replay
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| (r.all_labels.clone(), r.labels_read))
    };
    assert_eq!(labels(&f), Some((vec![(1012.0, "blink".to_string())], true)));
    let mut later = window(T_RAW, 4, 256.0, 1015.0, 5.0);
    if let crate::daemon::Fetched::Called { response, .. } = &mut later {
        response.as_object_mut().unwrap().remove("allLabels");
    }
    f.receive(&[later]);
    assert_eq!(labels(&f), Some((vec![(1012.0, "blink".to_string())], true)), "kept");
    let b = f
        .replay
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .beside
        .as_ref()
        .unwrap()
        .labels_read;
    assert!(!b, "B's not come yet: still asked for");
}

/// A recording's keys while something has the focus: a button pressed
/// (a label gone to) leaves the arrows, Home and End to the recording, but
/// takes Space; a box, slider or choice keeps all of its own.
#[test]
fn the_focus_keeps_only_the_keys_it_uses() {
    for key in ["ArrowLeft", "ArrowRight", "Home", "End"] {
        assert!(!focus_takes(key, Some(Role::Button)), "{key} on a button");
        assert!(!focus_takes(key, Some(Role::Switch)));
        assert!(!focus_takes(key, None));
        for role in [Role::TextBox, Role::Slider, Role::Radio, Role::Tab, Role::MenuItem] {
            assert!(focus_takes(key, Some(role)), "{key} on {role:?}");
        }
    }
    assert!(focus_takes(" ", Some(Role::Button)), "Space presses it");
    assert!(focus_takes(" ", Some(Role::TextBox)));
    assert!(!focus_takes(" ", Some(Role::Slider)));
    assert!(!focus_takes(" ", None), "Space plays");
}
