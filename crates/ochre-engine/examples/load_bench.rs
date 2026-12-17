//! Times the pieces of an engine open on a home: `load_bench <home-dir>` (the folder holding ochre.sqlite).

#![expect(clippy::unwrap_used, reason = "a measuring tool")]
use std::time::Instant;

fn main() {
    let home = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: load_bench <home>"));
    let path = home.join("ochre.sqlite");
    let t = Instant::now();
    let store = ochre_engine::store::Store::open(&path).unwrap();
    println!(
        "open            {:>8.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let t = Instant::now();
    store.clear_outbox().unwrap();
    store.compact().unwrap();
    println!(
        "outbox+compact  {:>8.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let conn = rusqlite::Connection::open(&path).unwrap();
    let t = Instant::now();
    let mut rows = Vec::new();
    let mut stmt = conn.prepare("SELECT kind, body FROM entities").unwrap();
    let it = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap();
    for r in it {
        rows.push(r.unwrap());
    }
    println!(
        "sqlite read     {:>8.1} ms  ({} rows)",
        t.elapsed().as_secs_f64() * 1e3,
        rows.len()
    );
    let t = Instant::now();
    let mut n = 0usize;
    for (k, b) in &rows {
        if k == "item" {
            let v: ochre_core::Item = serde_json::from_str(b).unwrap();
            n += v.id.as_str().len();
        }
    }
    println!(
        "item decode     {:>8.1} ms  ({n})",
        t.elapsed().as_secs_f64() * 1e3
    );
    drop(rows);
    let t = Instant::now();
    let state = store.load().unwrap();
    println!(
        "Store::load     {:>8.1} ms  (items {})",
        t.elapsed().as_secs_f64() * 1e3,
        state.items.len()
    );
    let mut state = state;
    let t = Instant::now();
    state.reindex();
    println!(
        "reindex         {:>8.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let t = Instant::now();
    let r = ochre_core::recovery(&state, 0);
    println!(
        "recovery        {:>8.1} ms  ({})",
        t.elapsed().as_secs_f64() * 1e3,
        r.len()
    );
    let t = Instant::now();
    drop(state);
    println!(
        "drop state      {:>8.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
}
