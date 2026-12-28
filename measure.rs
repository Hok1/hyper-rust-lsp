
#[test]
fn public_snapshot(){
 #[link(name="kernel32")] unsafe extern "system"{fn K32GetProcessMemoryInfo(h:isize,p:*mut u64,n:u32)->i32;}
 fn ws()->(u64,u64){let mut v=[0u64;12];unsafe{assert_ne!(K32GetProcessMemoryInfo(-1,v.as_mut_ptr(),96),0);} (v[1],v[10])}
 use hyper_lsp_core::editor::{Editor,Action,Entry};
 use hyper_rust_lsp::core::TrustedLibraryTarget;
 use std::{time::Instant,sync::atomic::{AtomicUsize,Ordering::Relaxed}};
 struct Files(Inventory,AtomicUsize,AtomicUsize,AtomicUsize,AtomicUsize);
 impl WorkspaceFiles for Files {
fn confirmed_digest(&self,u:&str)->Result<Option<[u8;32]>>{Ok(Some(digest(self.0.0[u].as_bytes())?))}
 fn trusted_epoch(&self)->Option<u64>{let e=self.4.load(Relaxed);(e>0).then_some(e as u64)}
    fn visit(&self,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()> {self.0.visit(c,&mut |u|{self.2.fetch_add(1,Relaxed);f(u)})}
    fn read(&self,u:&str)->Result<Arc<str>> {self.1.fetch_add(1,Relaxed);let t=self.0.read(u)?;self.3.fetch_add(t.len(),Relaxed);Ok(t)}
 }
 let mut map=BTreeMap::new();
 for path in std::fs::read_to_string("snapshot.txt").unwrap().lines(){
   map.insert(format!("{ROOT}{path}"),Arc::<str>::from(std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap()));
 }
 assert_eq!(map.len(),245);
 let uri=format!("{ROOT}src/turn_changes.rs");
 let target=format!("{ROOT}src/session_layout.rs");
 let src=map[&uri].clone();
 let files=Arc::new(Files(Inventory(map),0.into(),0.into(),0.into(),1.into()));

 for cycle in 0..1{
 let cache=std::env::current_dir().unwrap().join(format!("target/{}-{cycle}",std::process::id()));
 for mode in ["seed","reopen"]{
if mode=="reopen"{
assert!(std::process::Command::new("python").arg("verify_keys.py").arg(&cache).arg("243").status().unwrap().success());
let calibration=Instant::now();let mut total=0;
for (uri,text) in &files.0.0{
let path=uri.strip_prefix(ROOT).unwrap();
let now=std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap();
assert_eq!(now.as_str(),text.as_ref());total+=now.len();}
println!("calibration fixed_snapshot files={} bytes={total} elapsed={:?}",files.0.0.len(),calibration.elapsed());
}
 let budget=Arc::new(Budget::new(100_000_000));
 let rt=if mode=="memory"{Runtime::new("w",ROOT,budget.clone())}else{Runtime::open_managed("w",ROOT,budget.clone(),&cache,3<<30)}.unwrap();
 let rust=SharedRust::install_with_targets(&rt,ROOT,"desktop_lib",2_000_000,&[TrustedLibraryTarget{
 source:"rustc".into(),package:"desktop".into(),library:"desktop_lib".into(),triple:"x86_64-pc-windows-msvc".into(),target_os:"windows".into(),windows:true,test:true,features:None}]).unwrap();
 let s=rt.session("a").unwrap();
 let c=Cancellation::default();
 if mode=="seed"{
 let keys:Vec<&str>=files.0.0.keys().filter(|u|u.ends_with(".rs")).map(String::as_str).collect();
 assert_eq!(keys.len(),243);
 let begin=Instant::now();
 let mut kept=0;
 for group in keys.chunks(16){
 let t=Instant::now();
 let before=rt.cache_stats().unwrap();
 let mut bytes=0;
 let batch=group.iter().map(|&u|{
 let path=u.strip_prefix(ROOT).unwrap();
 let body:Arc<str>=std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap().into();
 bytes+=body.len();Change::Saved{uri:u.into(),text:body}
 }).collect::<Vec<_>>();
 let charge=budget.reserve(bytes).unwrap();
 rt.apply(&batch).unwrap();drop(batch);
 let revision=s.revision();
 let views=group.iter().map(|&u|s.view(rust.analysis(),u).unwrap()).collect::<Vec<_>>();
 let facts=s.facts_batch_parallel(&views,&c,4).unwrap();
 assert_eq!(facts.len(),group.len());
 drop((facts,views));
 assert_eq!(rt.release_saved(&s,revision,group,&c).unwrap(),bytes);drop(charge);
 let stats=rt.cache_stats().unwrap();
 let hit=stats.hits-before.hits;
 let write=stats.writes-before.writes;
 assert_eq!(hit+write,group.len() as u64);
 kept+=group.len();
 println!("batch {kept} {:.3} {:.3} {hit} {write} {} {} {} {:?}",t.elapsed().as_secs_f64()*1000.,begin.elapsed().as_secs_f64()*1000.,rust.parses(),budget.in_use(),budget.peak(),ws());
 }
 "";
 }
 let mut version=1;
 let bind=||rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
 let mut prior:Option<(hyper_rust_lsp::core::RustProvider,Handle,Request)>=None;
 for (name,line,to) in [("save",990,41),("project",1005,29),("session_id",949,30)] {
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
files.1.store(0,Relaxed);files.2.store(0,Relaxed);files.3.store(0,Relaxed);
let t=Instant::now();let ready=p.prepare_candidates(&h,"a",&c).unwrap();
println!("prepared {mode} {name} {phase} {ready} {:?} reads={} entries={} bytes={} ws={:?}",t.elapsed(),files.1.load(Relaxed),files.2.load(Relaxed),files.3.load(Relaxed),ws());
 let doc=Document{uri:uri.clone(),version};
 let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"def","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc,"position":pos})).unwrap();
 let editor=Editor::new(&h,"a",&||1,Some(&p));
 for n in 0..if name=="save"&&phase=="def"{5}else{2}{
 let stats=||rt.cache_stats().unwrap_or_default();
 let b=stats();let parses=rust.parses();files.1.store(0,Relaxed);files.2.store(0,Relaxed);files.3.store(0,Relaxed);"";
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
 let run=format!("{cycle}-{mode}");println!("scope {run} {name} {phase} {n} entries={} bytes={}",files.2.load(Relaxed),files.3.load(Relaxed));println!("mem {run} {name} {phase} {n} {:?}",ws());
 println!("warm {run} {name} {phase} {n} {ms:.3} {} {} {} {} {} {status:?} {}",rust.parses()-parses,a.hits-b.hits,a.writes-b.writes,files.1.load(Relaxed),budget.peak(),"");
 if name=="save" && phase=="def"{assert_eq!(rust.parses(),parses);assert!(ready && files.2.load(Relaxed)==0 && files.3.load(Relaxed)<4166603);}
 if n>0 || (mode=="reopen" && name=="save" && phase!="equal"){assert_eq!(rust.parses(),parses);}
 }
 if phase=="signature" || phase=="dot" || name=="project"{prior=Some((p,h,q));}
 }
 
 }
 if mode=="reopen"{
let second=rt.session("b").unwrap();
let (p,h)=rust.bind_with_files(second.clone(),files.clone(),16_000_000).unwrap();
let row=src.lines().nth(989).unwrap();
let mut q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"b","sessionId":"b","revision":h.revision(),"operation":"definition","document":{"uri":uri,"version":1},"position":{"line":989,"character":row.find("save(").unwrap()}})).unwrap();
assert_eq!(collect(&p,&h,&q,&c).direct(&q).unwrap().range.start.line,40);
files.4.store(0,Relaxed);
assert_eq!(collect(&p,&h,&q,&c).status,Status::Stale);
files.4.store(2,Relaxed);
assert_eq!(collect(&p,&h,&q,&c).status,Status::Stale);drop((p,h));
let (p,h)=rust.bind_with_files(second,files.clone(),16_000_000).unwrap();q.revision=h.revision();
assert_eq!(collect(&p,&h,&q,&c).direct(&q).unwrap().range.start.line,40);
 let cancel=Cancellation::default();cancel.cancel();
 assert_eq!(collect(&p,&h,&q,&cancel).status,Status::Cancelled);
 rt.revoke();let denied=collect(&p,&h,&q,&c);assert!(denied.items.is_empty() && !denied.complete);
 println!("fences {mode} ok");
 }
 }
}

}
#[test]
fn dense_graph(){
 use std::{time::Instant,sync::atomic::{AtomicUsize,Ordering::Relaxed}};
 #[link(name="kernel32")] unsafe extern "system"{fn K32GetProcessMemoryInfo(h:isize,p:*mut u64,n:u32)->i32;}
 fn ws()->(u64,u64){let mut v=[0u64;12];unsafe{assert_ne!(K32GetProcessMemoryInfo(-1,v.as_mut_ptr(),96),0);} (v[1],v[10])}
 struct Disk(BTreeMap<String,std::path::PathBuf>,AtomicUsize);
 impl WorkspaceFiles for Disk{
fn trusted_epoch(&self)->Option<u64>{Some(1)}
fn confirmed_digest(&self,u:&str)->Result<Option<[u8;32]>>{Ok(Some(digest(&std::fs::read(&self.0[u]).unwrap())?))}
 fn visit(&self,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()> {for k in self.0.keys(){if c.cancelled(){return Err(Error::Cancelled)} f(k)?;}Ok(())}
 fn read(&self,u:&str)->Result<Arc<str>> {self.1.fetch_add(1,Relaxed);Ok(std::fs::read_to_string(self.0.get(u).ok_or(Error::Missing)?).unwrap().into())}
 }
 let tmp=std::env::current_dir().unwrap().join(format!("target/large-{}",std::process::id()));
 std::fs::create_dir_all(tmp.join("src")).unwrap();
 let mut files=BTreeMap::new();
 let mut total=0;
 let mut write=|name:&str,text:&str|{let p=tmp.join(name);std::fs::write(&p,text).unwrap();total+=text.len();files.insert(format!("{ROOT}{name}"),p);};
 write("Cargo.toml","[package]\nname='dense'\nversion='1.0.0'\nedition='2024'\n");
 let mut root="pub fn mark(){}\n".to_owned();
 for i in 0..210{
 root.push_str(&format!("pub mod part{i};\n"));
 let mut body="pub static DATA:&[(&str,u32)]=&[\n".to_owned();
 for j in 0..1500{body.push_str(&format!("(\"field_{i:03}_{j:04}_identifier_for_cross_module_navigation_records\",{j}),\n"));}
 body.push_str("];\n/*\u{1f980}\u{6c49}*/pub fn needle(){crate::mark();}\n");
 write(&format!("src/part{i}.rs"),&body);
 }
 root.push_str("pub fn check(){part209::needle();}\n");
 write("src/lib.rs",&root);
 println!("dense inputs={} bytes={} pairs=315000",files.len(),total);assert!(total>20_000_000);
 let files=Arc::new(Disk(files,AtomicUsize::new(0)));
 let uri=format!("{ROOT}src/lib.rs");let target=format!("{ROOT}src/part209.rs");
 let cache=tmp.join("cache");
 for mode in ["cold","reopen","edit"]{
if mode=="reopen"{assert!(std::process::Command::new("python").arg("verify_keys.py").arg(&cache).arg("211").status().unwrap().success());}
 if mode=="edit" {let path=&files.0[&target];let orig=std::fs::read_to_string(path).unwrap();let edited=orig.replace("*/pub","*/\npub").replace(",\n];","\n];");assert_eq!(orig.len(),edited.len());std::fs::write(path,edited).unwrap();}
 let budget=Arc::new(Budget::new(100_000_000));
 let rt=Runtime::open_managed("w",ROOT,budget.clone(),&cache,3<<30).unwrap();
 let rust=SharedRust::install(&rt,ROOT,"dense",2_000_000).unwrap();
 let s=rt.session("a").unwrap();

 let c=Cancellation::default();
 let mut q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"definition","sessionId":"a","revision":s.revision(),"operation":"definition","document":{"uri":uri,"version":1},"position":{"line":211,"character":25}})).unwrap();
 let expected=if mode=="edit"{1503}else{1502};
 if mode!="reopen"{
let all:Vec<_>=files.0.keys().filter(|k|k.ends_with(".rs")&&(mode=="cold"||**k==target)).map(String::as_str).collect();let start=Instant::now();
for group in all.chunks(16){
let batch=group.iter().map(|&u|Change::Saved{uri:u.into(),text:files.read(u).unwrap()}).collect::<Vec<_>>();rt.apply(&batch).unwrap();drop(batch);
let revision=s.revision();let views=group.iter().map(|&u|s.view(rust.analysis(),u).unwrap()).collect::<Vec<_>>();
drop(s.facts_batch_parallel(&views,&c,4).unwrap());drop(views);rt.release_saved(&s,revision,group,&c).unwrap();
}
println!("dense built {:?} parses={} peak={} ws={:?}",start.elapsed(),rust.parses(),budget.peak(),ws());assert_eq!(rust.parses(),if mode=="edit"{1}else{211});}
let (p,h)=rust.bind_with_files(s.clone(),files.clone(),20_000_000).unwrap();q.revision=h.revision();
files.1.store(0,Relaxed);let t=Instant::now();let ready=p.prepare_candidates(&h,"a",&c);println!("dense prepared {mode} {ready:?} {:?} reads={}",t.elapsed(),files.1.load(Relaxed));
for round in 0..3 {
 let stats=rt.cache_stats().unwrap();let b=rust.parses();files.1.store(0,Relaxed);let t=Instant::now();let r=collect(&p,&h,&q,&c);let ms=t.elapsed().as_secs_f64()*1000.;let a=rt.cache_stats().unwrap();
 println!("dense {mode} {round} ms={ms:.2} status={:?} parses={} reads={} hits={} writes={} live={} peak={} ws={:?}",r.status,rust.parses()-b,files.1.load(Relaxed),a.hits-stats.hits,a.writes-stats.writes,budget.in_use(),budget.peak(),ws());
 if std::env::var_os("RED").is_some(){assert_eq!(r.status,Status::BudgetExceeded);assert!(!r.complete);return;}assert!(ready.as_ref().is_ok_and(|b|*b) && files.1.load(Relaxed)<211);let hit=r.direct(&q).unwrap();assert_eq!(hit.uri,target);assert_eq!(hit.range.start,Position{line:expected,character:if mode=="edit"{7}else{14}});
 assert!(rust.parses()-b<=usize::from(mode=="edit"&&round==0));
 }
 let cancel=Cancellation::default();cancel.cancel();assert_eq!(collect(&p,&h,&q,&cancel).status,Status::Cancelled);
 for op in ["references","workspaceSymbol"]{
 let mut v=serde_json::json!({"contract":"H1","workspaceId":"w","sessionId":"a","revision":h.revision(),"requestId":"page","operation":op,"limit":200});
 if op=="references"{v["document"]=serde_json::json!({"uri":uri,"version":1});v["position"]=serde_json::json!({"line":0,"character":8});v["includeDeclaration"]=false.into();}else{v["query"]="needle".into();}
 q=serde_json::from_value(v).unwrap();
 let mut seen=std::collections::BTreeSet::new();
 loop{let r=collect(&p,&h,&q,&c);assert!(r.complete,"{:?}",r.status);for item in r.items{assert!(seen.insert(item.uri));}if let Some(next)=r.next_cursor{q.cursor=Some(next)}else{break;}}
 println!("dense {mode} {op} rows={} peak={} ws={:?}",seen.len(),budget.peak(),ws());assert_eq!(seen.len(),210);
 }
 if mode=="edit"{rt.revoke();let denied=collect(&p,&h,&q,&c);assert!(denied.items.is_empty()&&!denied.complete);}
 drop((p,h,s,rust,rt));assert_eq!(budget.in_use(),0);
 }
}
