//! H40 PostgreSQL gateway demo: `cargo run --bin pg_gateway -- --addr 127.0.0.1:5433`.

use std::net::TcpListener;

use dendro_ir::pg::{serve_connection, PgField, PgHandler};

struct Echo;

impl PgHandler for Echo {
    fn execute(&mut self, sql: &str) -> Result<(Vec<PgField>, Vec<Vec<Option<String>>>), String> {
        Ok((
            vec![PgField::text("query")],
            vec![vec![Some(sql.to_string())]],
        ))
    }
}

fn main() {
    let mut addr = "127.0.0.1:5433".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if flag == "--addr" {
            addr = args.next().unwrap_or(addr);
        }
    }
    let listener = TcpListener::bind(&addr).expect("bind");
    println!("pg_gateway listening on {}", listener.local_addr().expect("addr"));
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        std::thread::spawn(move || {
            let _ = serve_connection(&mut stream, &mut Echo);
        });
    }
}
