//! H35 benchmark binary: `cargo run --bin htap-bench -- --tp-ops 1000 --ap-rows 10000`.

use dendro_ir::bench::{run, BenchConfig};

fn main() {
    let mut config = BenchConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next().unwrap_or_default();
        match flag.as_str() {
            "--tp-ops" => config.tp_ops = value.parse().unwrap_or(config.tp_ops),
            "--ap-rows" => config.ap_rows = value.parse().unwrap_or(config.ap_rows),
            "--ap-batches" => config.ap_batches = value.parse().unwrap_or(config.ap_batches),
            _ => {
                eprintln!("unknown flag {flag}");
                std::process::exit(2);
            }
        }
    }
    println!("{}", run(config).to_json());
}
