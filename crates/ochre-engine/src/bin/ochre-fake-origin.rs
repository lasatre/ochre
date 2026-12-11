//! A stand-in for Cursor Origin's CLI (`OCHRE_ORIGIN_BIN`): `origin auth token` prints the
//! session token (`OCHRE_FAKE_ORIGIN_TOKEN`, default `origin-session-token`) and exits 1 when
//! `OCHRE_FAKE_ORIGIN_SIGNED_OUT` is set.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["auth", "token"] && std::env::var_os("OCHRE_FAKE_ORIGIN_SIGNED_OUT").is_none() {
        println!(
            "{}",
            std::env::var("OCHRE_FAKE_ORIGIN_TOKEN")
                .unwrap_or_else(|_| "origin-session-token".into())
        );
    } else {
        eprintln!("origin: not signed in");
        std::process::exit(1);
    }
}
