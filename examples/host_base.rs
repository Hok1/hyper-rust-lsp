mod shared;
fn main() {
    let rt = shared::host();
    let session = rt.session("sample").unwrap();
    shared::run(&session.handle(), None);
}
