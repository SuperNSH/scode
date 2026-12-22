//! Surfaces Cargo's `OPT_LEVEL` for the crate's own compilation:
//! Cargo sets that variable for build scripts but not as an
//! `env!()` value in ordinary code, so this script re-exports it
//! as `SCODE_BENCH_OPT_LEVEL` for `BuildInfo::current` to report
//! honestly (`"unknown"` only when the variable is unavailable).

fn main() {
    println!("cargo:rerun-if-env-changed=OPT_LEVEL");
    let opt_level = std::env::var("OPT_LEVEL").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=SCODE_BENCH_OPT_LEVEL={opt_level}");
}
