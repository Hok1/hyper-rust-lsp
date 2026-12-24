use hyper_rust_lsp::create_provider;
use serde_json::{Value, json};
use std::time::Instant;
fn main() {
    let mut q: Value = serde_json::from_str(include_str!("../fixtures/request.json")).unwrap();
    macro_rules! file {
        ($p:literal) => {
            ($p, include_str!(concat!("../fixtures/pair/", $p)))
        };
    }
    let inputs = vec![
        file!("Cargo.toml"),
        file!("api/Cargo.toml"),
        file!("api/src/lib.rs"),
        file!("api/src/model.rs"),
        file!("app/Cargo.toml"),
        file!("app/src/main.rs"),
    ];
    let start = Instant::now();
    let mut p = create_provider("file:///pair", "W", inputs.clone()).unwrap();
    let cold = start.elapsed().as_nanos();
    let mut samples = vec![];
    for i in 0..1000 {
        q["requestId"] = json!(i.to_string());
        let t = Instant::now();
        let r = p.query(&q);
        samples.push(t.elapsed().as_nanos());
        assert_eq!(r["items"][0]["name"], "Render");
    }
    samples.sort_unstable();
    let t = Instant::now();
    for v in 2..=1001 {
        p.apply("s", "file:///pair/app/src/main.rs", v, inputs[5].1)
            .unwrap();
    }
    let updates = t.elapsed().as_nanos();
    p.release("s");
    println!(
        "{}",
        json!({"cold_ns":cold,"definition_p95_ns":samples[949],"update_mean_ns":updates/1000,"symbols":p.symbol_count()})
    );
}
