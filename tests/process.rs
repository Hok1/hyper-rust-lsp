use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
fn root() -> url::Url {
    url::Url::from_directory_path(std::fs::canonicalize("fixtures/pair").unwrap()).unwrap()
}
fn run() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hyper-rust-lsp"))
}
#[test]
fn cli() {
    let mut q: Value = serde_json::from_str(include_str!("../fixtures/request.json")).unwrap();
    q["document"]["uri"] = json!(root().join("app/src/main.rs").unwrap().as_str());
    let path = std::env::temp_dir().join(format!("hyper-{}.json", std::process::id()));
    std::fs::write(&path, q.to_string()).unwrap();
    let out = run()
        .args(["query", "--root", "fixtures/pair", "--json", "--request"])
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(out.status.success());
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        r["items"][0]["uri"],
        root().join("api/src/model.rs").unwrap().as_str()
    );
    assert_eq!(r["items"][0]["range"]["start"]["character"], 10);
}
#[test]
fn stdio() {
    let mut child = run()
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for msg in [
        json!({"id":1,"method":"initialize","params":{"rootUri":root().as_str()}}),
        json!({"method":"initialized"}),
        json!({"id":2,"method":"textDocument/definition","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str()},"position":{"line":2,"character":14}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str(),"version":1,"text":"fn main(){}"}}}),
        json!({"method":"textDocument/didSave","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str()},"text":"fn main(){}"}}),
        json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str()}}}),
        json!({"id":4,"method":"textDocument/hover","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str()},"position":{"line":2,"character":14}}}),
        json!({"id":5,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str()}}}),
        json!({"id":6,"method":"workspace/symbol","params":{"query":"Render"}}),
        json!({"id":7,"method":"textDocument/typeDefinition","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str()},"position":{"line":8,"character":29}}}),
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":root().join("app/src/main.rs").unwrap().as_str(),"version":2,"text":(0..10_001).map(|n|format!("fn name字段{n}(){{}}\n")).collect::<String>()}}}),
        json!({"id":"符号\"8","method":"workspace/symbol","params":{"query":"name"}}),
        json!({"id":3,"method":"shutdown"}),
        json!({"method":"exit"}),
    ] {
        let mut m = msg;
        m["jsonrpc"] = json!("2.0");
        let s = m.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{s}", s.len()).unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    let responses: Vec<Value> = s
        .split("Content-Length: ")
        .skip(1)
        .map(|f| {
            let (len, body) = f.split_once("\r\n\r\n").unwrap();
            assert_eq!(body.len(), len.parse::<usize>().unwrap());
            serde_json::from_str(body).unwrap()
        })
        .collect();
    assert_eq!(responses.len(), 8);
    assert_eq!(
        responses[0]["result"]["capabilities"]["definitionProvider"],
        true
    );
    assert_eq!(
        responses[1]["result"][0]["range"]["start"],
        json!({"line":0,"character":10})
    );
    assert_eq!(
        responses[2]["result"]["contents"]["value"],
        "trait pair_api::model::Render"
    );
    assert_eq!(
        responses[0]["result"]["capabilities"]["textDocumentSync"]["save"],
        true
    );
    assert_eq!(responses[3]["result"][0]["name"], "A");
    assert_eq!(responses[3]["result"][0]["kind"], 23);
    assert_eq!(responses[4]["result"][0]["name"], "Render");
    assert_eq!(responses[5]["result"][0]["range"]["start"]["line"], 1);
    assert!(
        responses[6].get("error").is_none(),
        "{}",
        responses[6]["error"]
    );
    assert_eq!(responses[6]["id"], "符号\"8");
    let symbols = responses[6]["result"].as_array().unwrap();
    assert_eq!(symbols.len(), 10_001);
    for (line, item) in symbols.iter().enumerate() {
        assert_eq!(item["name"], format!("name字段{line}"));
        assert_eq!(item["location"]["range"]["start"]["line"], line);
    }
    assert_eq!(responses[7]["result"], Value::Null);
}
#[test]
fn index_marks_offline_gaps() {
    let out = run()
        .args(["index", "--root", ".", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["status"], "partial");
    assert!(r["reason"].is_string());
    assert!(r["symbols"].as_u64().unwrap() > 10);
}
#[test]
fn cancels_queued_search() {
    let mut child = run()
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut frames = String::new();
    for mut msg in [
        json!({"id":1,"method":"initialize","params":{"rootUri":root().as_str()}}),
        json!({"method":"initialized"}),
        json!({"id":2,"method":"workspace/symbol","params":{"query":""}}),
        json!({"method":"$/cancelRequest","params":{"id":2}}),
        json!({"id":3,"method":"shutdown"}),
        json!({"method":"exit"}),
    ] {
        msg["jsonrpc"] = json!("2.0");
        let body = msg.to_string();
        frames.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    }
    stdin.write_all(frames.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    let answer: Value = serde_json::from_str(
        s.split("Content-Length: ")
            .nth(2)
            .unwrap()
            .split_once("\r\n\r\n")
            .unwrap()
            .1,
    )
    .unwrap();
    assert_eq!(answer["error"]["code"], -32800);
}
#[test]
fn watched_rename_refreshes_module() {
    use std::io::{BufRead, BufReader, Read};
    let dir = std::env::temp_dir().join(format!("hyper-watch-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let src = dir.join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname='test'").unwrap();
    std::fs::write(src.join("lib.rs"), "mod old;").unwrap();
    std::fs::write(src.join("old.rs"), "pub fn hello(){}").unwrap();
    let uri = url::Url::from_directory_path(dir.canonicalize().unwrap()).unwrap();
    let mut child = run()
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |mut m: Value| {
        m["jsonrpc"] = json!("2.0");
        let b = m.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{b}", b.len()).unwrap();
    };
    let mut receive = || {
        let mut s = String::new();
        output.read_line(&mut s).unwrap();
        let n = s
            .trim()
            .strip_prefix("Content-Length: ")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        output.read_line(&mut s).unwrap();
        let mut buf = vec![0; n];
        output.read_exact(&mut buf).unwrap();
        serde_json::from_slice::<Value>(&buf).unwrap()
    };
    send(json!({"id":1,"method":"initialize","params":{"rootUri":uri.as_str()}}));
    receive();
    send(json!({"method":"initialized"}));
    std::fs::rename(src.join("old.rs"), src.join("new.rs")).unwrap();
    std::fs::write(src.join("lib.rs"), "mod new;").unwrap();
    send(
        json!({"method":"workspace/didChangeWatchedFiles","params":{"changes":[{"type":3,"uri":uri.join("src/old.rs").unwrap().as_str()},{"type":1,"uri":uri.join("src/new.rs").unwrap().as_str()},{"type":2,"uri":uri.join("src/lib.rs").unwrap().as_str()}]}}),
    );
    send(json!({"id":2,"method":"workspace/symbol","params":{"query":"hello"}}));
    let answer = receive();
    send(json!({"id":3,"method":"shutdown"}));
    receive();
    send(json!({"method":"exit"}));
    assert!(child.wait().unwrap().success());
    for file in [
        src.join("lib.rs"),
        src.join("new.rs"),
        dir.join("Cargo.toml"),
    ] {
        std::fs::remove_file(file).unwrap()
    }
    std::fs::remove_dir(src).unwrap();
    std::fs::remove_dir(dir).unwrap();
    assert_eq!(
        answer["result"][0]["location"]["uri"],
        uri.join("src/new.rs").unwrap().as_str()
    );
}

#[test]
fn stdio_large_disk_save_preserves_draft_and_reads_utf8_tail() {
    use std::io::{BufRead, BufReader, Read};
    let dir = std::env::temp_dir().join(format!("hyper-save-{}", std::process::id()));
    let src = dir.join("src");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&src).unwrap();
    let path = src.join("lib.rs");
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname='test'").unwrap();
    std::fs::write(&path, "pub fn old(){}").unwrap();
    let root = url::Url::from_directory_path(dir.canonicalize().unwrap()).unwrap();
    let uri = root.join("src/lib.rs").unwrap();
    let mut child = run()
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |mut m: Value| {
        m["jsonrpc"] = json!("2.0");
        let b = m.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{b}", b.len()).unwrap();
    };
    let mut receive = || {
        let mut s = String::new();
        output.read_line(&mut s).unwrap();
        let n = s
            .trim()
            .strip_prefix("Content-Length: ")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        output.read_line(&mut s).unwrap();
        let mut buf = vec![0; n];
        output.read_exact(&mut buf).unwrap();
        serde_json::from_slice::<Value>(&buf).unwrap()
    };
    send(json!({"id":1,"method":"initialize","params":{"rootUri":root.as_str()}}));
    receive();
    let doc = json!({"uri":uri.as_str()});
    let symbols = json!({"method":"textDocument/documentSymbol","params":{"textDocument":doc}});
    let list = |id: u64| {
        let mut q = symbols.clone();
        q["id"] = json!(id);
        q
    };
    send(
        json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri.as_str(),"version":3,"text":"fn draft(){}"}}}),
    );
    send(list(2));
    assert_eq!(receive()["result"][0]["name"], "draft");
    {
        let mut disk = std::fs::File::create(&path).unwrap();
        let chunk = [b' '; 65536];
        disk.write_all(&chunk[..65533]).unwrap();
        disk.write_all("//字\n".as_bytes()).unwrap();
        for _ in 0..305 {
            disk.write_all(&chunk).unwrap();
        }
        disk.write_all("pub fn 尾部(){}".as_bytes()).unwrap();
    }
    assert!(path.metadata().unwrap().len() > 20_000_000);
    send(
        json!({"method":"textDocument/didSave","params":{"textDocument":doc,"text":"fn spoof(){}"}}),
    );
    send(
        json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri.as_str(),"version":2},"contentChanges":[{"text":"fn late(){}"}]}}),
    );
    send(list(3));
    let draft = receive();
    send(json!({"method":"textDocument/didClose","params":{"textDocument":doc}}));
    send(list(4));
    let disk = receive();
    std::fs::write(&path, [0xff]).unwrap();
    send(json!({"method":"textDocument/didSave","params":{"textDocument":doc}}));
    send(list(5));
    let invalid = receive();
    std::fs::write(&path, "fn restored(){}").unwrap();
    send(
        json!({"method":"workspace/didChangeWatchedFiles","params":{"changes":[{"type":2,"uri":uri.as_str()}]}}),
    );
    send(list(6));
    let restored = receive();
    send(json!({"id":7,"method":"shutdown"}));
    receive();
    send(json!({"method":"exit"}));
    assert!(child.wait().unwrap().success());
    std::fs::remove_file(path).unwrap();
    std::fs::remove_file(dir.join("Cargo.toml")).unwrap();
    std::fs::remove_dir(src).unwrap();
    std::fs::remove_dir(dir).unwrap();
    assert_eq!(draft["result"][0]["name"], "draft");
    assert_eq!(disk["result"][0]["name"], "尾部");
    assert!(invalid["result"].as_array().unwrap().is_empty());
    assert_eq!(restored["result"][0]["name"], "restored");
}
