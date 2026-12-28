from pathlib import Path
import shutil
shutil.copytree('upstream/src','target/probe-sdk/src')
shutil.copytree('upstream/docs','target/probe-sdk/docs')
shutil.copyfile('upstream/Cargo.toml','target/probe-sdk/Cargo.toml')
pin='6b9d646ab812585ccf73ab273484b62bfbf13b39'
def edit(file,key,value):
 p=Path(file)
 s=p.read_text()
 assert s.count(key)==1,key
 p.write_text(s.replace(key,value))
edit('Cargo.toml',f'git = "https://github.com/Hok1/hyper-lsp-core", rev = "{pin}"','path = "target/probe-sdk"')
edit('Cargo.lock',f'source = "git+https://github.com/Hok1/hyper-lsp-core?rev={pin}#{pin}"\n','')
base='target/probe-sdk/src/'
with open(base+'lib.rs','a') as f:
 f.write("""
static OBS:[std::sync::atomic::AtomicU64;24]=[const{std::sync::atomic::AtomicU64::new(0)};24];
struct Timing(usize,std::time::Instant);
impl Timing{fn new(i:usize)->Self{Self(i,std::time::Instant::now())}}
impl Drop for Timing{fn drop(&mut self){OBS[self.0].fetch_add(self.1.elapsed().as_nanos() as u64,std::sync::atomic::Ordering::Relaxed);OBS[self.0+12].fetch_add(1,std::sync::atomic::Ordering::Relaxed);}}
pub fn probe_stats()->String{(0..12).map(|i|format!("{}:{:.3}/{}",i,OBS[i].swap(0,std::sync::atomic::Ordering::Relaxed) as f64/1e6,OBS[i+12].swap(0,std::sync::atomic::Ordering::Relaxed))).collect::<Vec<_>>().join(" ")}
""")
def timer(file,key,i):
 p=Path(base+file+'.rs')
 s=p.read_text()
 assert s.count(key)==1,key
 k=s.index('{',s.index(key))+1
 p.write_text(s[:k]+f'let _span{i}=crate::Timing::new({i});'+s[k:])
for i,key in enumerate(['fn payload_len(', 'fn lookup(', 'fn checksum(']):
 timer('index/store',key,i)
for i,key in enumerate(['fn reserve(&mut self, budget:', 'fn validate(&self, state:', 'fn check(&self, id:', 'fn analyzed(']):
 timer('shared',key,i+3)
timer('shared_elastic','fn load_facts(',7)
for i,key in enumerate(['source_digest(text.as_bytes())?', 'text.hash(&mut fingerprint);','self.files.read(uri)?;']):
 edit(base+'shared.rs',key,'{let _timer=crate::Timing::new('+str(i+8)+');'+key.rstrip(';')+'}'+(';' if key.endswith(';') else ''))
