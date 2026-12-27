from pathlib import Path
def sub(p,k,v):
    p=Path('src/'+p+'.rs')
    s=p.read_text(encoding='utf8')
    assert s.count(k)==1,(p,k,s.count(k))
    p.write_text(s.replace(k,v),encoding='utf8')
def scope(p,k,i):
    f=Path('src/'+p+'.rs').read_text(encoding='utf8')
    j=f.index(k)
    text=f[j:f.index('{',j)+1]
    sub(p,text,text+f'\nlet _clock{i}=crate::Meter::start({i});')
for path,key in [('lib','text'),('core/hosted/facts','text'),('fields','&repaired'),('core/hosted/facts','&fixed')]:
    k=f'syn::parse_file({key})'
    sub(path,k,'{let _c=crate::Meter::start(0);'+k+'}')
scope('lib','fn analyze(',1)

scope('core/hosted/facts','fn extract(',3)
scope('core/hosted','fn visit(',4)
scope('core/shared','fn leaf(',5)
scope('core/shared','fn decode<',6)

scope('lib','fn parse_workspace(',8)
for p,k,i in [('lib','idx.incomplete |= idx.parts.is_empty();',9),('core/hosted/facts','let mut count = Measure',10),('core/hosted/facts','out.reserve_output(count.len)',11)]:
    sub(p,k,('drop(_clock10);' if i==11 else '')+f'let _clock{i}=crate::Meter::start({i});'+k)
k='h.read_with_facts(&r.session_id, &connection.spec, uri, c)?'
sub('core',k,'{let _c=crate::Meter::start(12);'+k+'}')
scope('core','fn with_snapshot<',13)
sub("core","let response = query(&b.engine);","let response = {let _m=crate::Meter::start(14); query(&b.engine)};")
sub("core","b.engine.clear_shared();","let _m=crate::Meter::start(15); b.engine.clear_shared();")
sub("core/shared","let bind = |s: &str|","let _m=crate::Meter::start(7); let bind = |s: &str|")
sub("core","let mut files = Files::new();","let _in=crate::Meter::start(2);let mut files = Files::new();")
sub("core","if !document_seen {","drop(_in); if !document_seen {")

with open('src/lib.rs','a',encoding='utf8') as f:
    f.write("""
static PROFILE:[std::sync::atomic::AtomicU64;34]=[const{std::sync::atomic::AtomicU64::new(0)};34];
pub struct Meter(usize,std::time::Instant);
impl Meter{
pub fn start(i:usize)->Self{Self(i,std::time::Instant::now())}
pub fn report()->String{(0..17).map(|i|format!("{}:{:.2}/{}",i,PROFILE[i].swap(0,std::sync::atomic::Ordering::Relaxed) as f64/1e6,PROFILE[i+17].swap(0,std::sync::atomic::Ordering::Relaxed))).collect::<Vec<_>>().join(" ")}
}
impl Drop for Meter{fn drop(&mut self){PROFILE[self.0].fetch_add(self.1.elapsed().as_nanos() as u64,std::sync::atomic::Ordering::Relaxed);PROFILE[self.0+17].fetch_add(1,std::sync::atomic::Ordering::Relaxed);}}
""")
with open('tests/manifest.rs','a',encoding='utf8') as f:
    f.write(Path('measure.rs').read_text(encoding='utf8'))

sub('lib','struct LeafSource {','pub static SLIM:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);\nstruct LeafSource {\n    decl_only: bool,')
sub('core','analyzed: None,','decl_only:false,analyzed:None,')
sub('core','text: snap.text.clone(),','text: snap.text.clone(),decl_only:crate::SLIM.load(std::sync::atomic::Ordering::Relaxed) && r.operation==Operation::Definition && requested.as_ref().is_some_and(|(f,_)|f!=file),')
sub('core/shared','part.tauri = context.tauri;', 'part.tauri=context.tauri;if input.decl_only{part.refs=Default::default();}')
