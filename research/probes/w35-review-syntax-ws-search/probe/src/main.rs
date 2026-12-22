mod attacks;
mod ignoreset;
mod rgfuzz;
mod search;
mod syntax;
mod watch;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("");
    let code = match mode {
        "syntax-edges" => syntax::edges(),
        "syntax-lazy" => syntax::lazy(),
        "ignoreset-fuzz" => ignoreset::fuzz(&args),
        "search-edges" => search::edges(),
        "search-bundle" => search::bundle(),
        "search-order" => search::order(),
        "watch-restart" => watch::restart(),
        "syntax-snap" => attacks::syntax_snap(),
        "lazy-warn" => attacks::lazy_warn(),
        "search-cap-cancel" => attacks::search_cap_cancel(),
        "watch-concurrent" => attacks::watch_concurrent(),
        "hc-real" => attacks::hc_real(),
        "search-rg-fuzz" => rgfuzz::fuzz(&args),
        _ => {
            eprintln!("usage: w35-probe <syntax-edges|syntax-lazy|syntax-snap|lazy-warn|search-cap-cancel|watch-concurrent|hc-real|search-order|watch-restart>");
            2
        }
    };
    std::process::exit(code);
}