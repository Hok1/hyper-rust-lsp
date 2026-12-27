use hyper_lsp_core::{editor::*,shared::Runtime,*};
use hyper_rust_lsp::core::SharedRust;
use std::{sync::Arc,path::PathBuf};
#[test]
fn closure_migration(){
    const ROOT:&str="file:///demo/";
    const LIB:&str="file:///demo/src/lib.rs";
    const API:&str="file:///demo/src/api.rs";
    let pass=std::env::var("DOC_PASS").unwrap();
    let path=PathBuf::from(std::env::var_os("DOC_CACHE").unwrap());
    let budget=Arc::new(Budget::new(8<<20));
    let rt=Runtime::open_cached("w",ROOT,budget.clone(),&path,4_000_000).unwrap();
    let rust=SharedRust::install(&rt,ROOT,"demo",1<<20).unwrap();
    let old=pass=="seed";
    assert_eq!(rust.analysis().version,if old{std::env::var("PRIOR_VERSION").unwrap().parse().unwrap()}else{23});
    let edited=pass=="edit";
    let text="mod api; struct Outer{value:u8} fn f(x:&Outer){let g=|x:&crate::api::Inner| x.value;}";
    let docs=[
        ("file:///demo/Cargo.toml","[package]\nname='demo'"),
        (LIB,text),
        (API,if edited {"\npub struct Inner{pub value:u16}"}else{" pub struct Inner{pub value:u16}"}),
    ];
    rt.apply(&docs.iter().map(|(uri,text)|Change::Saved{uri:(*uri).into(),text:(*text).into()}).collect::<Vec<_>>()).unwrap();
    let (p,h)=rust.connect("a",65536).unwrap();
    let e=Editor::new(&h,"a",&||1,Some(&p));
    let pos=position(text,text.rfind("value").unwrap()).unwrap();
    let page=e.run(e.query("hover",Some(Document{uri:LIB.into(),version:1}),Action::Hover(pos),10),&Cancellation::default());
    let [Entry::Hover{source,..}]=page.items.as_slice() else{panic!("missing target {:?}",page.reason)};
    let stats=rt.cache_stats().unwrap();
    eprintln!("migration {pass} v{} parses={} hits={} writes={} target={} line={} peak={}",rust.analysis().version,rust.parses(),stats.hits,stats.writes,source.document.uri,source.range.start.line,budget.peak());
    assert_eq!(source.document.uri,if old{LIB}else{API});
    assert_eq!(source.range.start.line,u32::from(edited));
    let n=match pass.as_str(){"warm"=>0,"edit"=>1,_=>2};
    assert_eq!(rust.parses(),n);
    assert_eq!(stats.writes,n as u64);
}
