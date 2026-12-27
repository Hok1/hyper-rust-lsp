
#[test]
fn public_snapshot(){
 use hyper_lsp_core::editor::{Editor,Action,Entry};
 use hyper_rust_lsp::core::TrustedLibraryTarget;
 use std::{time::Instant,sync::atomic::{AtomicUsize,Ordering::Relaxed}};
 struct Files(Inventory,AtomicUsize);
 impl WorkspaceFiles for Files {
    fn visit(&self,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()> {self.0.visit(c,f)}
    fn read(&self,u:&str)->Result<Arc<str>> {let _read=hyper_rust_lsp::Meter::start(16);self.1.fetch_add(1,Relaxed);self.0.read(u)}
 }
 let mut map=BTreeMap::new();
 for path in std::fs::read_to_string("snapshot.txt").unwrap().lines(){
   map.insert(format!("{ROOT}{path}"),Arc::<str>::from(std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap()));
 }
 assert_eq!(map.len(),245);
 let uri=format!("{ROOT}src/turn_changes.rs");
 let target=format!("{ROOT}src/session_layout.rs");
 let src=map[&uri].clone();
 let files=Arc::new(Files(Inventory(map),AtomicUsize::new(0)));

 let cache=std::env::current_dir().unwrap().join("target/warm-scope");
 for mode in ["memory","seed","reopen"]{
 let budget=Arc::new(Budget::new(100_000_000));
 let rt=if mode=="memory"{Runtime::new("w",ROOT,budget.clone())}else{Runtime::open_cached("w",ROOT,budget.clone(),&cache,64_000_000)}.unwrap();
 let rust=SharedRust::install_with_targets(&rt,ROOT,"desktop_lib",2_000_000,&[TrustedLibraryTarget{
 source:"rustc".into(),package:"desktop".into(),library:"desktop_lib".into(),triple:"x86_64-pc-windows-msvc".into(),target_os:"windows".into(),windows:true,test:true,features:None}]).unwrap();
 let s=rt.session("a").unwrap();
 let c=Cancellation::default();
 let mut version=1;
 let bind=||rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
 let mut prior:Option<(hyper_rust_lsp::core::RustProvider,Handle,Request)>=None;
 for (name,line,to) in [("save",990,41),("session_id",949,30),("project",1005,29)] {
 let row=src.lines().nth(line-1).unwrap();
 let col=if name=="save"{row.find("save(").unwrap()}else{row.find(&format!("owner.{name}")).unwrap()+6};
 let at=row.as_ptr() as usize-src.as_ptr() as usize+col;
 let pos=Position{line:line as u32-1,character:row[..col].encode_utf16().count() as u32};
 let mut dot=src.to_string();dot.replace_range(at..at+name.len(),"");
 for phase in if name=="save"{vec!["def","hover","signature","equal"]}else{vec!["dot","def"]}{
 if phase=="equal"||name!="save" {
    let mut new=if phase=="dot"{dot.clone()}else{src.to_string()};
    if phase=="equal"{new=new.replacen("let a = lines(before);","let a  =lines(before);",1);assert_ne!(&new,&*src);assert_eq!(new.len(),src.len());}
    version+=1;
    rt.apply(&[Change::Edit{session:"a".into(),document:Document{uri:uri.clone(),version},text:new.into()}]).unwrap();
    if let Some((ref old,ref old_h,ref q))=prior.take(){assert_eq!(collect(old,old_h,q,&c).status,Status::Stale);}
 }
 let (p,h)=bind();
 let doc=Document{uri:uri.clone(),version};
 let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"def","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc,"position":pos})).unwrap();
 let editor=Editor::new(&h,"a",&||1,Some(&p));
 for n in 0..if mode=="seed"{1}else if phase=="equal" || mode=="reopen"{2}else{21}{
 let stats=||rt.cache_stats().unwrap_or_default();
 let b=stats();let parses=rust.parses();files.1.store(0,Relaxed);hyper_rust_lsp::Meter::report();
 let t=Instant::now();
 let status=if phase=="def"||phase=="equal" {
 let ans=collect(&p,&h,&q,&c);
 let expected=if name=="save"{format!("{ROOT}src/session_recovery.rs")}else{target.clone()};
 assert!(ans.direct(&q).is_some_and(|d|d.name==name && d.uri==expected && d.range.start.line+1==to));
 ans.status
 }else{
 let a=match phase{
 "dot"=>Action::Completion{position:pos,trigger:Some('.')},
 "signature"=>Action::SignatureHelp(Position{line:989,character:row.find("owner,").unwrap() as u32}),
 _=>Action::Hover(pos)};
 let ans=editor.run(editor.query("e",Some(doc.clone()),a,100),&c);
 match phase{
 "dot"=>{assert_eq!(ans.status,Status::Partial);assert!(ans.items.iter().any(|x|matches!(x,Entry::Completion{label,replace,..} if label==name && replace.insert==name && replace.range.start==pos && replace.range.end==pos)));},
 "signature"=>assert!(matches!(ans.items.as_slice(),[Entry::SignatureHelp{active_parameter:Some(1),..}])),
 _=>assert!(matches!(ans.items.as_slice(),[Entry::Hover{source,..}] if source.range.start.line==40))}
 ans.status
 };
 let ms=t.elapsed().as_secs_f64()*1000.;
 let a=stats();
 let profile=hyper_rust_lsp::Meter::report();let bindings=profile.split_whitespace().nth(4).unwrap().split('/').nth(1).unwrap().parse::<usize>().unwrap();
 println!("warm {mode} {name} {phase} {n} {ms:.3} {} {} {} {} {} {status:?} {}",rust.parses()-parses,a.hits-b.hits,a.writes-b.writes,files.1.load(Relaxed),budget.peak(),profile);
 assert!(bindings<=1,"non-caller rebinding: {bindings} files");
 if n>0 || (mode=="reopen" && name=="save" && phase!="equal"){assert_eq!(rust.parses(),parses);}
 }
 if name=="save" && phase=="def" {
 let mut refs=q.clone();refs.operation=Operation::References;refs.include_declaration=Some(false);
 let r=collect(&p,&h,&refs,&c);
 assert_eq!(r.status,Status::Partial);assert_eq!(r.items.len(),5);
 assert_eq!(r.items.iter().map(|i|i.range.start.line+1).collect::<Vec<_>>(),[181,1306,167,170,990]);
 }
 if phase=="signature" || phase=="dot" || name=="project"{prior=Some((p,h,q));}
 }
 if mode=="seed"{break;}
 }
 if let Some((p,h,q))=prior {
 let cancel=Cancellation::default();cancel.cancel();
 assert_eq!(collect(&p,&h,&q,&cancel).status,Status::Cancelled);
 rt.revoke();let denied=collect(&p,&h,&q,&c);assert!(denied.items.is_empty() && !denied.complete);
 println!("fences {mode} ok");
 }
 }
}
