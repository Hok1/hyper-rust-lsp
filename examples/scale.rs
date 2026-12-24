//! Synthetic module fan-out. No file I/O or execution of the generated source.
use hyper_rust_lsp::create_provider;
use serde_json::json;
use std::time::Instant;
fn main() {
    let count: usize = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "1000".into())
        .parse()
        .unwrap();
    assert!((2..=10000).contains(&count));
    let mut root = String::from("fn caller(){m0::read();}\n");
    let mut inputs = Vec::new();
    for n in 0..count - 1 {
        root.push_str(&format!("mod m{n};\n"));
        inputs.push((
            format!("src/m{n}.rs"),
            "pub struct Record{pub value:u64}\npub fn read()->Record{Record{value:1}}\n",
        ));
    }
    let mut files = vec![
        ("Cargo.toml", "[package]\nname='scale'"),
        ("src/lib.rs", root.as_str()),
    ];
    files.extend(inputs.iter().map(|(path, text)| (path.as_str(), *text)));
    let t = Instant::now();
    let mut p = create_provider("file:///scale", "scale", files).unwrap();
    let cold = t.elapsed().as_micros();
    assert!(p.is_complete());
    let mut q = json!({"contract":"H1","requestId":"1","workspaceId":"scale","sessionId":"s","revision":1,"operation":"definition","document":{"uri":"file:///scale/src/lib.rs","version":1},"position":{"line":0,"character":17}});
    let mut times = Vec::new();
    for i in 0..100 {
        q["requestId"] = json!(i.to_string());
        let t = Instant::now();
        let r = p.query(&q);
        times.push(t.elapsed().as_micros());
        assert_eq!(r["items"][0]["uri"], "file:///scale/src/m0.rs");
    }
    times.sort_unstable();
    let t = Instant::now();
    p.confirm_save("file:///scale/src/m0.rs", 1, "pub fn changed(){}")
        .unwrap();
    let save = t.elapsed().as_micros();
    q["revision"] = json!(2);
    assert_eq!(p.query(&q)["items"], json!([]));
    println!(
        "{}",
        json!({"files":count,"cold_us":cold,"definition_p95_us":times[94],"save_us":save})
    );
}
