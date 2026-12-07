//! Saving what is drawn: a picture, or its samples as a table.

use super::*;

/// Where what is saved goes: Downloads (a test's, a folder of its own run).
pub(super) fn save_dir() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    return Some(
        std::env::temp_dir()
            .join(format!("skill-app-test-{}", std::process::id()))
            .join("saved"),
    );
    #[cfg(not(test))]
    dirs::download_dir().or_else(dirs::home_dir)
}

/// The file `name.ext` in the save folder, stamped with the time.
pub(super) fn save_path(ext: &str) -> Option<std::path::PathBuf> {
    let dir = save_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    Some(dir.join(format!("NeuroSkill raw signal {stamp}.{ext}")))
}

/// What is shown, saved as a picture: the traces over the spectra, the
/// bands' shares beside them. Returns where it went.
pub(super) fn save_picture() -> Option<std::path::PathBuf> {
    let (w, h, px) = picture(feed(), &options())?;
    let path = save_path("png")?;
    std::fs::write(&path, threers::encode_png(w, h, &px)).ok()?;
    Some(path)
}

/// What [`save_picture`] writes, of feed `f`: its width, height and RGBA.
pub(super) fn picture(f: &Feed, o: &Options) -> Option<(u32, u32, Vec<u8>)> {
    let f = draw_from(f, o, W, BW, ROW, u32::MAX)?;
    let (w, h) = (W + BW, f.height * 2);
    let mut px = vec![0u8; (w * h * 4) as usize];
    // (a dark card under it: the lines are drawn for one)
    let bg = widgets::color::CARD();
    for p in px.as_chunks_mut::<4>().0 {
        p.copy_from_slice(&[(bg[0] * 255.0) as u8, (bg[1] * 255.0) as u8, (bg[2] * 255.0) as u8, 255]);
    }
    let mut put = |src: &[u8], sw: u32, ox: u32, oy: u32| {
        for y in 0..f.height {
            for x in 0..sw {
                let i = ((y * sw + x) * 4) as usize;
                let a = f32::from(src[i + 3]) / 255.0;
                let o = (((oy + y) * w + ox + x) * 4) as usize;
                for k in 0..3 {
                    px[o + k] = (f32::from(src[i + k]) * a + f32::from(px[o + k]) * (1.0 - a)) as u8;
                }
            }
        }
    };
    put(&f.traces, W, 0, 0);
    put(&f.spectra, W, 0, f.height);
    put(&f.bands, BW, W, f.height);
    Some((w, h, px))
}

/// The samples shown (filtered as they are drawn), saved as CSV: seconds
/// from the window's start, a column a channel (side by side, the first
/// recording's then the second's, named `A …` and `B …`), each value at
/// the time it is drawn at; a cell empty where a row has no sample then.
/// Returns where it went.
pub(super) fn save_data() -> Option<std::path::PathBuf> {
    let text = data_table(feed(), f64::from(options().seconds))?;
    let path = save_path("csv")?;
    std::fs::write(&path, text).ok()?;
    Some(path)
}

/// What [`save_data`] writes, of feed `f`: its window `seconds` wide.
pub(super) fn data_table(f: &Feed, seconds: f64) -> Option<String> {
    let replay = f.replay.lock().ok().and_then(|r| r.clone());
    let r = f.ring.lock().ok()?;
    let beside = f.beside.lock().ok();
    // (the rows drawn, named as they are: side by side, A's then B's)
    let (rows, _) = rows_of(
        &r,
        beside.as_deref(),
        replay.as_ref().is_some_and(|r| r.beside.is_some()),
    );
    let names = match &replay {
        Some(rp) if rp.beside.is_some() => row_names(rp),
        _ => f.names.lock().ok()?.clone(),
    };
    let cols: Vec<(String, Row)> = (rows.into_iter().enumerate())
        .map(|(k, row)| (names.get(k).cloned().unwrap_or_else(|| format!("ch{}", k + 1)), row))
        .collect();
    (!cols.is_empty()).then(|| table(&cols, seconds))
}

/// `cols` as CSV over a window `seconds` wide: a row each sample of the
/// fastest, at the time each is drawn at (live: up to the window's end; a
/// recording's: from where its samples begin).
pub(super) fn table(cols: &[(String, Row)], seconds: f64) -> String {
    // (a recording's samples a second by its clock, as drawn)
    let step = |rate: f64, lead: Option<(f64, f64)>| lead.map_or(rate, |(_, pace)| pace);
    let fastest = cols
        .iter()
        .map(|(_, (_, rate, lead))| step(*rate, *lead))
        .fold(0.0, f64::max);
    let mut text = String::from("seconds");
    for (name, _) in cols {
        text.push(',');
        text.push_str(name);
    }
    text.push('\n');
    if fastest <= 0.0 {
        return text;
    }
    // Each column's samples in the window, and when the first of them is.
    let shown: Vec<(Vec<f32>, f64, f64)> = (cols.iter())
        .map(|(_, (ch, rate, lead))| {
            let rate = &step(*rate, *lead);
            let across = (rate * seconds).round() as usize;
            match lead {
                None => {
                    let v: Vec<f32> = ch.iter().skip(ch.len().saturating_sub(across)).copied().collect();
                    let from = (across - v.len()) as f64 / rate;
                    (v, *rate, from)
                }
                Some((lead, _)) => (ch.iter().take(across).copied().collect(), *rate, *lead),
            }
        })
        .collect();
    // Each sample in the row nearest its time (a slower one's not repeated
    // in the rows between, as if measured then).
    let n = (fastest * seconds).round() as usize;
    let placed: Vec<Vec<Option<f32>>> = (shown.iter())
        .map(|(v, rate, from)| {
            let mut col = vec![None; n];
            for (i, &x) in v.iter().enumerate() {
                let k = ((from + i as f64 / rate) * fastest).round();
                if k >= 0.0
                    && let Some(cell) = col.get_mut(k as usize)
                {
                    cell.get_or_insert(x);
                }
            }
            col
        })
        .collect();
    for k in 0..n {
        let t = k as f64 / fastest;
        let cells: Vec<Option<f32>> = placed.iter().map(|col| col[k]).collect();
        if cells.iter().all(Option::is_none) {
            continue;
        }
        text.push_str(&format!("{t:.4}"));
        for c in cells {
            text.push(',');
            if let Some(c) = c {
                text.push_str(&format!("{c:.3}"));
            }
        }
        text.push('\n');
    }
    text
}
