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
        "search-rg-fuzz" => rgfuzz::fuzz(&args),
        _ => {
            eprintln!("usage: w33-probe <syntax-edges|syntax-lazy|ignoreset-fuzz|search-edges|search-bundle|search-order|watch-restart|search-rg-fuzz>");
            2
        }
    };
    std::process::exit(code);
}