
#[link(name="kernel32")]
unsafe extern "system" {
 fn GetCurrentProcess()->isize;
 fn GetProcessTimes(h:isize,a:*mut u64,b:*mut u64,k:*mut u64,u:*mut u64)->i32;
 fn K32GetProcessMemoryInfo(h:isize,mem:*mut u64,size:u32)->i32;
}
fn footprint()->(u64,u64,u64,u64){
 let (mut a,mut b,mut k,mut u)=(0,0,0,0);
 let mut mem=[0u64;12];
 unsafe{
  let h=GetCurrentProcess();
  assert_ne!(GetProcessTimes(h,&mut a,&mut b,&mut k,&mut u),0);
  assert_ne!(K32GetProcessMemoryInfo(h,mem.as_mut_ptr(),96),0);
 }
 (k+u,mem[10],mem[2],mem[9])
}

#[test]
fn public_snapshot(){
 use hyper_lsp_core::editor::{Editor,Action,Entry};
 use hyper_rust_lsp::core::TrustedLibraryTarget;
 use std::{time::Instant,sync::atomic::{AtomicUsize,Ordering::Relaxed}};
 struct Files(Inventory,AtomicUsize);
 impl WorkspaceFiles for Files {
    fn visit(&self,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()> {self.0.visit(c,f)}
    fn read(&self,u:&str)->Result<Arc<str>> {let _io=hyper_rust_lsp::Meter::start(16); self.1.fetch_add(1,Relaxed);self.0.read(u)}
 }
 let init=Instant::now();
 let cpu0=footprint();
 let mut map=BTreeMap::new();
 for path in std::fs::read_to_string("snapshot.txt").unwrap().lines(){
   map.insert(format!("{ROOT}{path}"),Arc::<str>::from(std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap()));
 }
 assert_eq!(map.len(),245);
 let load_ms=init.elapsed().as_secs_f64()*1000.;
 let uri=format!("{ROOT}src/turn_changes.rs");
 let target=format!("{ROOT}src/session_layout.rs");
 let src=map[&uri].clone();
 let files=Arc::new(Files(Inventory(map),AtomicUsize::new(0)));
 for (name,line,to) in [("project",1005,29)] {
 if name!=std::env::var("SITE").unwrap(){continue}
 let row=src.lines().nth(line-1).unwrap();
 let col=row.find(&format!("owner.{name}")).unwrap()+6;
 let at=row.as_ptr() as usize-src.as_ptr() as usize+col;
 let pos=Position{line:line as u32-1,character:row[..col].encode_utf16().count() as u32};
 let mut dot=src.to_string();dot.replace_range(at..at+name.len(),"");
 let path=std::env::current_dir().unwrap().join(format!("target/cache-{name}"));
 for mode in ["mem","prior16","prior62"]{
 let budget=Arc::new(Budget::new(100_000_000));
 let rt=if true{Runtime::new("w",ROOT,budget.clone())}else{Runtime::open_cached("w",ROOT,budget.clone(),&path,64_000_000)}.unwrap();
 let rust=SharedRust::install_with_targets(&rt,ROOT,"desktop_lib",2_000_000,&[TrustedLibraryTarget{
 source:"rustc".into(),package:"desktop".into(),library:"desktop_lib".into(),triple:"x86_64-pc-windows-msvc".into(),target_os:"windows".into(),windows:true,test:true,features:None}]).unwrap();
 let s=rt.session("a").unwrap();
 let c=Cancellation::default();
 rt.apply(&files.0.0.iter().map(|(u,v)|Change::Saved{uri:u.clone(),text:v.clone()}).collect::<Vec<_>>()).unwrap();
 for u in files.0.0.keys().filter(|u|u.ends_with(".rs") && **u!=uri).take(match mode{"prior16"=>16,"prior62"=>62,_=>0}) {
 let view=s.view(rust.analysis(),u).unwrap();
 let _=s.facts(&view,&c).unwrap();
 }
 hyper_rust_lsp::Meter::report();
 for (phase,version,code,repeat) in [("dot",2,dot.as_str(),2),("def",3,src.as_ref(),1)]{
 let doc=Document{uri:uri.clone(),version};
 let changed=format!("{code}\n// changed\n");
 rt.apply(&[Change::Edit{session:"a".into(),document:doc.clone(),text:if phase=="edit"{changed.as_str()}else{code}.into()}]).unwrap();
 let (p,h)=rust.bind(s.clone(),16_000_000).unwrap();
 let editor=Editor::new(&h,"a",&||1,Some(&p));
 for n in 0..if mode=="reopen"{1}else{repeat}{
 let stats=||rt.cache_stats().unwrap_or_default();
 let b=stats();let parses=rust.parses();files.1.store(0,Relaxed);
 let stop=Arc::new(AtomicUsize::new(0));
 let flag=stop.clone();
 let sample=std::thread::spawn(move||{let mut peak=0;while flag.load(Relaxed)==0{peak=peak.max(footprint().1);std::thread::sleep(std::time::Duration::from_millis(10));}peak});
 let start=footprint();let t=Instant::now();
 let (status,hit,reason)=if phase=="def"{
 let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"a","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc,"position":pos})).unwrap();
 let ans=collect(&p,&h,&q,&c);
 let ok=ans.direct(&q).is_some_and(|d|d.name==name && d.uri==target && d.range.start.line+1==to);
 (ans.status,ok,ans.reason)
 }else{
 let ans=editor.run(editor.query("dot",Some(doc.clone()),Action::Completion{position:pos,trigger:Some('.')},100),&c);
 let ok=ans.items.iter().any(|x|matches!(x,Entry::Completion{label,replace,..} if label==name && replace.insert==name && replace.range.start==pos && replace.range.end==pos));
 (ans.status,ok,ans.reason)
 };
 let ms=t.elapsed().as_secs_f64()*1000.;
 let elapsed=init.elapsed().as_secs_f64()*1000.;
 let (cpu,pws,ws,private)=footprint();
 stop.store(1,Relaxed);let peak=sample.join().unwrap().max(pws);
 let pid=std::env::var("RUNKEY").unwrap();
 println!("perf {pid} {mode} {name} {phase} {n} load={load_ms:.2} elapsed={elapsed:.2} wall={ms:.2} cpu={:.2} cpu_total={:.2} privateWS={pws} sampled_peak={peak} ws={ws} commit={private} used={} {}",(cpu-start.0)as f64/10000.,(cpu-cpu0.0)as f64/10000.,budget.in_use(),hyper_rust_lsp::Meter::report());
 assert!(hit);
 let a=stats();
 println!("sample {name} {mode} {phase} {n} {ms:.2} {} {} {} {} {} {status:?} {hit} {reason:?}",rust.parses()-parses,a.hits-b.hits,a.writes-b.writes,files.1.load(Relaxed),budget.peak());
 }
 }
 }
 }
}
