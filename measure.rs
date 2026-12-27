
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


 let make=||{
 let budget=Arc::new(Budget::new(100_000_000));
 let rt=Runtime::new("w",ROOT,budget.clone()).unwrap();
 let rust=SharedRust::install_with_targets(&rt,ROOT,"desktop_lib",2_000_000,&[TrustedLibraryTarget{
 source:"rustc".into(),package:"desktop".into(),library:"desktop_lib".into(),triple:"x86_64-pc-windows-msvc".into(),target_os:"windows".into(),windows:true,test:true,features:None}]).unwrap();

 (budget,rt,rust)};
 let c=Cancellation::default();
 for mode in ["replace","keep","gap","fresh"]{
 let (mut budget,mut rt,mut rust)=make();
 let mut id="a";
 let mut s=rt.session(id).unwrap();
 for (name,line,to) in [("session_id",949,30),("project",1005,29)] {
 let row=src.lines().nth(line-1).unwrap();
 let col=if name=="save"{row.find("save(").unwrap()}else{row.find(&format!("owner.{name}")).unwrap()+6};
 let at=row.as_ptr() as usize-src.as_ptr() as usize+col;
 let pos=Position{line:line as u32-1,character:row[..col].encode_utf16().count() as u32};
 let mut dot=src.to_string();dot.replace_range(at..at+name.len(),"");

 let req=|h:&Handle,id:&str,v:i64|->Request{serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"def","sessionId":id,"revision":h.revision(),"operation":"definition","document":{"uri":uri,"version":v},"position":pos})).unwrap()};
 for n in 0..=20{
 for phase in if n==0{vec!["prime"]}else{vec!["dot","def"]}{
 let version=if phase=="dot"{(line*100+n) as i64}else{1};
 if phase=="dot"{rt.apply(&[Change::Edit{session:id.into(),document:Document{uri:uri.clone(),version},text:dot.clone().into()}]).unwrap();}
 let before=budget.in_use();
 let parses=rust.parses();files.1.store(0,Relaxed);hyper_rust_lsp::Meter::report();
 let t=Instant::now();
 {
 let (p,h)=rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
 let q=req(&h,id,version);
 let editor=Editor::new(&h,id,&||1,Some(&p));
 let query=||editor.query("e",Some(Document{uri:uri.clone(),version}),Action::Completion{position:pos,trigger:Some('.')},100);
 let status=if phase=="dot"{
 let ans=editor.run(query(),&c);
 assert_eq!(ans.status,Status::Partial);assert!(ans.items.iter().any(|x|matches!(x,Entry::Completion{label,replace,..} if label==name && replace.insert==name && replace.range.start==pos && replace.range.end==pos)));
 ans.status
 }else{
 let ans=collect(&p,&h,&q,&c);
 assert!(ans.direct(&q).is_some_and(|d|d.name==name && d.uri==target && d.range.start.line+1==to),"{mode} {name} {phase} {n} {:?}",ans.status);
 ans.status};
 if phase=="def" {assert_eq!(rust.parses()-parses,if mode=="keep"||mode=="replace"{0}else{223});}
 let ms=t.elapsed().as_secs_f64()*1000.;
 println!("life {mode} {name} {phase} {n} {ms:.3} {} {} {before} {} {} {status:?} {}",rust.parses()-parses,files.1.load(Relaxed),budget.in_use(),budget.peak(),hyper_rust_lsp::Meter::report());
 if phase=="dot"{
 let old=query();
 if mode=="replace" {
 let prev=s.clone();
 let rev=s.revision();
 let stop=Cancellation::default();stop.cancel();
 assert!(matches!(s.replace_clean(rev,&stop),Err(Error::Cancelled)));
 assert!(matches!(s.replace_clean(rev-1,&c),Err(Error::Stale)));
 s=s.replace_clean(rev,&c).unwrap();
 assert!(matches!(prev.replace_clean(rev,&c),Err(Error::Denied)));
 }else{rt.apply(&[Change::Close{session:id.into(),uri:uri.clone()}]).unwrap();}
 assert_eq!(editor.run(old,&c).status,Status::Stale);
 }
 }
 if phase=="dot" && mode!="keep" && mode!="replace"{
 let next=if id=="a"{"b"}else{"a"};
 if mode=="overlap"{let new=rt.session(next).unwrap();drop(s);s=new;}else{
 drop(s);assert_eq!(budget.in_use(),0);
 if mode=="fresh"{(budget,rt,rust)=make();}
 s=rt.session(next).unwrap();
 }
 id=next;
 }
 }
 }
 if name=="project" && mode=="replace"{
 let peer=rt.session("peer").unwrap();
 rt.apply(&[Change::Edit{session:id.into(),document:Document{uri:uri.clone(),version:200000},text:dot.clone().into()},Change::Edit{session:"peer".into(),document:Document{uri:uri.clone(),version:200000},text:src.clone()}]).unwrap();
 let (p,h)=rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
 let (pp,hp)=rust.bind_with_files(peer.clone(),files.clone(),16_000_000).unwrap();
 let q=req(&hp,"peer",200000);
 assert!(collect(&pp,&hp,&q,&c).direct(&q).is_some_and(|d|d.name==name));
 let e=Editor::new(&h,id,&||1,Some(&p));
 let a=e.run(e.query("d",Some(Document{uri:uri.clone(),version:200000}),Action::Completion{position:pos,trigger:Some('.')},100),&c);
 assert!(a.items.iter().any(|x|matches!(x,Entry::Completion{label,..} if label==name)));
 s=s.replace_clean(s.revision(),&c).unwrap();
 assert!(collect(&pp,&hp,&q,&c).direct(&q).is_some_and(|d|d.name==name));
 let mut changed=files.0.0.clone();
 let old=&changed[&target];
 let mut new=old.to_string();
 let l=old.lines().nth(28).unwrap();let index=l.as_ptr() as usize-old.as_ptr() as usize+l.find("project:").unwrap()-4;assert_eq!(&old[index+3..index+4]," ");
 new.replace_range(index+3..index+4,"\n");assert_eq!(old.len(),new.len());
 changed.insert(target.clone(),new.into());
 rt.invalidate(rust.analysis(), &[&target]).unwrap();
 assert_eq!(collect(&pp,&hp,&q,&c).status,Status::Stale);
 let (p2,h2)=rust.bind_with_files(s.clone(),Arc::new(Files(Inventory(changed),AtomicUsize::new(0))),16_000_000).unwrap();
 let q2=req(&h2,id,1);
 let b=rust.parses();
 let def=collect(&p2,&h2,&q2,&c);
 assert!(def.direct(&q2).is_some_and(|d|d.uri==target && d.range.start.line+1==30));
 println!("guards peer stale equal {}",rust.parses()-b);
 }
 }
 let (p,h)=rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
 let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"def","sessionId":id,"revision":h.revision(),"operation":"definition","document":{"uri":uri,"version":1},"position":{"line":948,"character":1}})).unwrap();
 let cancel=Cancellation::default();cancel.cancel();
 assert_eq!(collect(&p,&h,&q,&cancel).status,Status::Cancelled);
 rt.revoke();let denied=collect(&p,&h,&q,&c);assert!(denied.items.is_empty() && !denied.complete);
 assert!(matches!(s.replace_clean(0,&c),Err(Error::Denied)));
 drop((p,h,s,rt,rust));assert_eq!(budget.in_use(),0);println!("guards {mode} ok");
 }
}
