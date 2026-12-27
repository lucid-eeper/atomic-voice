//! Opens every file of a folder the way the app does and looks for crashes and long waits:
//! `AV_HOSTILE=<folder> cargo test --lib hostile -- --ignored --nocapture`

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

#[test]
#[ignore]
fn broken_files_are_refused_politely() {
    let dir = std::path::PathBuf::from(std::env::var("AV_HOSTILE").expect("AV_HOSTILE"));
    let cache = std::env::temp_dir().join(format!("av-hostile-{}", std::process::id()));
    let (mut bad, mut ok, mut no) = (0, 0, 0);
    for f in std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.path()) {
        let t = Instant::now();
        let res = catch_unwind(AssertUnwindSafe(|| {
            if crate::edit::is_audio_path(&f) {
                let analysed = crate::record::analyse_file(&f).is_ok();
                let src = crate::edit::open_in(&f, &cache, &|_| true);
                if let Ok(s) = &src {
                    let mut out = Vec::new();
                    let _ = s.read(s.frames.saturating_sub(100), 4096, &mut out);
                    let _ = s.read(0, 4096, &mut out);
                    assert!(out.iter().all(|x| x.is_finite()), "NaN in the sound");
                    let _ = s.peaks.range(0, s.frames);
                }
                analysed || src.is_ok()
            } else {
                match crate::reader::load_file(&f) {
                    Ok((title, text)) => {
                        let d = crate::reader::ReaderDoc::from_text(title, text);
                        let _ = (d.vocabulary_words(), crate::wordnotes::entries(&d, &Default::default()));
                        true
                    }
                    Err(e) => {
                        assert!(!e.is_empty());
                        false
                    }
                }
            }
        }));
        let took = t.elapsed().as_secs_f32();
        match res {
            Ok(true) => ok += 1,
            Ok(false) => no += 1,
            Err(_) => {
                bad += 1;
                println!("CRASH {}", f.display());
            }
        }
        if took > 2.0 {
            println!("SLOW {took:.1} s {}", f.display());
        }
    }
    let _ = std::fs::remove_dir_all(&cache);
    println!("{ok} opened, {no} refused, {bad} crashed");
    assert_eq!(bad, 0);
}
