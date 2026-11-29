//! `aos-cli` binary (M0 stub).

fn main() {
    let target = aos_cli::Target::InProcess;
    eprintln!("aos: not implemented yet (M2); target {target:?}");
    std::process::exit(2);
}
