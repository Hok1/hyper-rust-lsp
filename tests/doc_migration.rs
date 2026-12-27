use hyper_lsp_core::{editor::*,shared::Runtime,*};
use hyper_rust_lsp::core::SharedRust;
use std::{sync::Arc,path::PathBuf};
#[test]
fn actual_doc_migration(){
    const ROOT:&str="file:///doc/";
    let pass=std::env::var("DOC_PASS").unwrap();
    let path=PathBuf::from(std::env::var_os("DOC_CACHE").unwrap());
    let budget=Arc::new(Budget::new(8<<20));
    let rt=Runtime::open_cached("w",ROOT,budget.clone(),&path,4_000_000).unwrap();
    let rust=SharedRust::install(&rt,ROOT,"doc",1<<20).unwrap();
    let old=pass=="seed";
    assert_eq!(rust.analysis().version,if old{21}else{22});
    let edited=pass=="edit";
    let docs=[
        ("file:///doc/src/lib.rs",if edited {"//! docs\r\nfn first(){true;}"}else{"//! docs\r\nfn first(){true }"}),
        ("file:///doc/src/api.rs","/// doc\nfn second(){false}"),
        ("file:///doc/src/guarded.rs","//! docs\n#[cfg(unknown)] fn guarded(){false} #[opaque] fn generated(){true}"),
    ];
    rt.apply(&docs.iter().map(|(uri,text)|Change::Saved{uri:(*uri).into(),text:(*text).into()}).collect::<Vec<_>>()).unwrap();
    let (p,h)=rust.connect("a",65536).unwrap();
    let e=Editor::new(&h,"a",&||1,Some(&p));
    let mut results=vec![];
    for (uri,code) in docs {
        let page=e.run(e.query("diag",Some(Document{uri:uri.into(),version:1}),Action::Diagnostics(Scope::File),10),&Cancellation::default());
        assert_eq!(page.status,Status::Partial);
        for item in page.items{
            let Entry::Diagnostic{rule,location,fix_ids,..}=item else{panic!()};
            assert_eq!(rule,"rust.return-shape");
            assert!(fix_ids.is_empty());
            let range=location.range;
            results.push(&code[byte_offset(code,range.start).unwrap()..byte_offset(code,range.end).unwrap()]);
        }
    }
    let stats=rt.cache_stats().unwrap();
    eprintln!("migration {pass} v{} parses={} hits={} writes={} diagnostics={results:?} peak={}",rust.analysis().version,rust.parses(),stats.hits,stats.writes,budget.peak());
    let n=match pass.as_str(){"warm"=>0,"edit"=>1,_=>3};
    assert_eq!(rust.parses(),n);
    assert_eq!(stats.hits,3-n as u64);
    assert_eq!(stats.writes,n as u64);
    let expected:&[&str]=if old{&[]}else if edited{&["false"]}else{&["true","false"]};
    assert_eq!(results,expected);
}
