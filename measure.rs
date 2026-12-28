
#[test]
fn public_snapshot(){
 #[link(name="kernel32")] unsafe extern "system"{fn K32GetProcessMemoryInfo(h:isize,p:*mut u64,n:u32)->i32;}
 fn ws()->(u64,u64){let mut v=[0u64;12];unsafe{assert_ne!(K32GetProcessMemoryInfo(-1,v.as_mut_ptr(),96),0);} (v[1],v[10])}
 use hyper_lsp_core::editor::{Editor,Action,Entry};
 use hyper_rust_lsp::core::TrustedLibraryTarget;
 use std::{time::Instant,sync::atomic::{AtomicUsize,Ordering::Relaxed}};
 fn private_ws()->usize {
 #[link(name="kernel32")] unsafe extern "system" {fn K32QueryWorkingSet(h:isize,p:*mut usize,n:u32)->i32;}
 let mut buf=vec![0usize;65536];
 assert_ne!(unsafe{K32QueryWorkingSet(-1,buf.as_mut_ptr(),(buf.len()*8) as u32)},0);
 buf[1..=buf[0]].iter().filter(|&&v|v & (1<<8)==0).count()*4096
 }
 struct Files(Inventory,AtomicUsize,AtomicUsize,AtomicUsize,AtomicUsize,AtomicUsize);
 impl WorkspaceFiles for Files {
fn confirmed_digest(&self,u:&str)->Result<Option<[u8;32]>>{self.5.fetch_add(1,Relaxed);Ok(Some(digest(self.0.0[u].as_bytes())?))}
 fn trusted_epoch(&self)->Option<u64>{let e=self.4.load(Relaxed);(e>0).then_some(e as u64)}
    fn visit(&self,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()> {self.0.visit(c,&mut |u|{self.2.fetch_add(1,Relaxed);f(u)})}
    fn read(&self,u:&str)->Result<Arc<str>> {self.1.fetch_add(1,Relaxed);if !self.0.0.contains_key(u){return Err(Error::Denied);}
 let path=u.strip_prefix(ROOT).ok_or(Error::Denied)?;
 let t:Arc<str>=std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap().into();self.3.fetch_add(t.len(),Relaxed);Ok(t)}
 }
 let mut map=BTreeMap::new();
 for path in std::fs::read_to_string("snapshot.txt").unwrap().lines(){
   map.insert(format!("{ROOT}{path}"),Arc::<str>::from(std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap()));
 }
 assert_eq!(map.len(),245);
 let uri=format!("{ROOT}src/turn_changes.rs");
 let target=format!("{ROOT}src/session_layout.rs");
 let src=map[&uri].clone();
 let files=Arc::new(Files(Inventory(map),0.into(),0.into(),0.into(),1.into(),0.into()));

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

 if mode=="seed"{continue;}
 
 use hyper_lsp_core::shared::CandidateQuery;
 let (base,old)=bind();
 let base_rev=old.revision();
 let initial=Instant::now();let scope=old.host.prepare_candidates("a",rust.analysis(),&c).unwrap().unwrap();
 println!("initial_core {} digests={}",initial.elapsed().as_micros(),files.5.load(Relaxed));let keys=["rust:graph".to_owned()];
 let visit=|h:&Handle,rev:u64| {
 let mut n=0;
 let status=h.host.visit_candidates(&scope,CandidateQuery{session:"a",revision:rev,analysis:rust.analysis(),proven_keys:Some(&keys)},&c,&mut |_|{n+=1;Ok(())});
 (status,n)
 };
 assert!(visit(&old,base_rev).1>0);
 let (_,other)=bind();assert_eq!(visit(&other,base_rev),(Err(Error::Stale),0));
 drop((base,other));
 println!("saved scope ok; same revision new binding stale");
 let mut truth=BTreeMap::new();for prep in ["full","prepare","rebind"]{

 for (name,line) in [("project",1005),("session_id",949)] {
 let row=src.lines().nth(line-1).unwrap();
 let col=row.find(&format!("owner.{name}")).unwrap()+6;
 let at=row.as_ptr() as usize-src.as_ptr() as usize+col;
 let pos=Position{line:line as u32-1,character:row[..col].encode_utf16().count() as u32};
 let mut dot=src.to_string();dot.replace_range(at..at+name.len(),"");
 let mut times=Vec::new();
 for n in 0..21{
 version+=1;
 rt.apply(&[Change::Edit{session:"a".into(),document:Document{uri:uri.clone(),version},text:dot.clone().into()}]).unwrap();
 let (p,h)=bind();
 assert_eq!(visit(&old,base_rev),(Err(Error::Stale),0));
 assert_eq!(visit(&h,h.revision()),(Err(Error::Stale),0));
 let start=Instant::now();
 files.1.store(0,Relaxed);files.2.store(0,Relaxed);files.3.store(0,Relaxed);
 let parses=rust.parses();let b=rt.cache_stats().unwrap();
 files.5.store(0,Relaxed);
 let start=Instant::now();
 let ready=match prep{"full"=>false,"prepare"=>p.prepare_candidates(&h,"a",&c).unwrap(),_=>p.rebind_candidates(&h,"a",&scope,&c).unwrap()};
 let pre=start.elapsed();
 assert_eq!(ready,prep!="full");let core_us=files.5.load(Relaxed);assert_eq!(core_us>0,prep=="prepare");println!("prep {core_us} {} {} {} {}",pre.as_micros(),files.1.load(Relaxed),files.2.load(Relaxed),files.3.load(Relaxed));
 files.1.store(0,Relaxed);files.2.store(0,Relaxed);files.3.store(0,Relaxed);
 let doc=Document{uri:uri.clone(),version};
 let editor=Editor::new(&h,"a",&||1,Some(&p));
 let t=Instant::now();
 let ans=editor.run(editor.query("e",Some(doc),Action::Completion{position:pos,trigger:Some('.')},100),&c);
 let us=t.elapsed().as_micros();
 let a=rt.cache_stats().unwrap();
 assert_eq!(ans.status,Status::Partial);
 assert!(ans.items.iter().any(|x|matches!(x,Entry::Completion{label,replace,..} if label==name && replace.insert==name && replace.range.start==pos && replace.range.end==pos)));
let results=ans.items.iter().map(|x|match x{Entry::Completion{label,qualified_name,kind,type_name,sort_key,replace,imports,..}=>{assert!(imports.is_empty());format!("{label}:{qualified_name}:{kind}:{type_name:?}:{sort_key}:{:?}:{}",replace.range,replace.insert)},_=>panic!()}).collect::<Vec<_>>();
 assert_eq!(truth.entry(name).or_insert_with(||results.clone()),&results);
 println!("sample {prep} {name} {n} pws={} lease={}",private_ws(),budget.in_use());
 println!("dot {name} {n} {ready} pre={} run={us} parses={} hits={} reads={} entries={} bytes={} peak={} ws={:?} count={}",pre.as_micros(),rust.parses()-parses,a.hits-b.hits,files.1.load(Relaxed),files.2.load(Relaxed),files.3.load(Relaxed),budget.peak(),ws(),ans.items.len());
 if n>0{times.push(us);}
 version+=1;
 rt.apply(&[Change::Edit{session:"a".into(),document:Document{uri:uri.clone(),version},text:src.clone()}]).unwrap();
 let (_,restored)=bind();assert_eq!(visit(&restored,restored.revision()),(Err(Error::Stale),0));
 assert_eq!(restored.read("a",&uri).unwrap().text.as_ref(),src.as_ref());
 }
 times.sort();println!("P95 {prep} {name} {} us",times[18]);
 }
 }

 println!("inner_docs {}",src.trim_start().starts_with("//!"));let child=format!("{ROOT}src/turn_changes/proof_child.rs");
 let end=src.split('\n').count() as u32;
 let new=format!("{src}\nmod proof_child;\nfn probe() {{ crate::turn_changes::proof_child::unique_probe(); }}");
 version+=1;
 rt.apply(&[Change::Edit{session:"a".into(),document:Document{uri:uri.clone(),version},text:new.into()},Change::Edit{session:"a".into(),document:Document{uri:child.clone(),version:2},text:"pub fn unique_probe() {}".into()}]).unwrap();
 let (p,h)=bind();
 assert_eq!(visit(&h,h.revision()),(Err(Error::Stale),0));
 let mut q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"def","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":uri,"version":version},"position":{"line":end+1,"character":51}})).unwrap();
 let full=collect(&p,&h,&q,&c);
 println!("new module full {:?} {} {:?}",full.status,full.complete,full.items.iter().map(|x|(&x.name,&x.uri)).collect::<Vec<_>>());
 assert!(!full.items.is_empty());assert!(full.items.iter().all(|x|x.uri==child && x.name=="unique_probe")); if full.items.is_empty(){assert!(!full.complete && full.status==Status::Partial);}
 let ready=p.rebind_candidates(&h,"a",&scope,&c).unwrap();assert!(ready);
 let filtered=collect(&p,&h,&q,&c);
 assert_eq!(serde_json::to_value(&full).unwrap(),serde_json::to_value(&filtered).unwrap());
 println!("module parity ready={ready}");

 let changed=format!("{}\npub fn unique_probe() {{}}",files.0.0[&target]);
 let new=format!("{src}\nfn probe() {{ crate::session_layout::unique_probe(); }}");
 version+=1;
 rt.apply(&[Change::Edit{session:"a".into(),document:Document{uri:uri.clone(),version},text:new.into()},Change::Edit{session:"a".into(),document:Document{uri:target.clone(),version:2},text:changed.into()}]).unwrap();
 assert_eq!(collect(&p,&h,&q,&c).status,Status::Stale);
 let (p,h)=bind();
 q.revision=h.revision();q.document.as_mut().unwrap().version=version;
 q.position=Some(Position{line:end,character:39});
 let oracle=collect(&p,&h,&q,&c);
 let ready=p.rebind_candidates(&h,"a",&scope,&c).unwrap();assert!(ready);
 let ans=collect(&p,&h,&q,&c);
 println!("module parity existing {ready} {:?} {} {:?}",ans.status,ans.complete,ans.items.iter().map(|x|(&x.name,&x.uri)).collect::<Vec<_>>());
 assert_eq!(serde_json::to_value(&oracle).unwrap(),serde_json::to_value(&ans).unwrap());
 assert!(ans.items.iter().any(|x|x.uri==target && x.name=="unique_probe"));
 let cancel=Cancellation::default();cancel.cancel();
 assert_eq!(collect(&p,&h,&q,&cancel).status,Status::Cancelled);
 let b=rt.session("b").unwrap();
 let (_,hb)=rust.bind_with_files(b,files.clone(),16_000_000).unwrap();
 assert!(hb.read("b",&child).is_err());
 assert!(matches!(hb.host.rebind_candidates("b",&scope,&c),Err(Error::Denied)));
 assert!(matches!(h.host.rebind_candidates("a",&scope,&cancel),Err(Error::Cancelled)));
 let path="public/desktop/src-tauri/src/turn_changes.rs";
 let changed=src.replacen("let a = lines(before);","let a  =lines(before);",1);assert_ne!(&changed,&*src);assert_eq!(changed.len(),src.len());
 std::fs::write(path,changed).unwrap();files.4.store(2,Relaxed);
 assert_eq!(collect(&p,&h,&q,&c).status,Status::Stale);
 assert!(hb.read("b",&uri).is_err());
 let (_,after)=bind();assert!(after.host.rebind_candidates("a",&scope,&c).unwrap().is_none());
 rt.revoke();assert!(after.host.rebind_candidates("a",&scope,&c).is_err());assert!(collect(&p,&h,&q,&c).items.is_empty());
 println!("fences edit/restore new dependency isolation cancellation epoch same-length revoke ok");
 }
 }
}
