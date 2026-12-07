fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--selftest") {
        if let Err(e) = xnuhost::gpu3d_venus::selftest() {
            eprintln!("FAIL: {e}");
            std::process::exit(1);
        }
        return;
    }
    eprintln!("usage: oneios-venus --selftest");
    std::process::exit(2);
}