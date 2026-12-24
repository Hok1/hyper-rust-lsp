use sdk::Render as Paint;
struct A;
fn show<T: Paint>(x: T) { x.draw(); }
impl Paint for A { fn draw(&self) {} }
struct B;
impl Paint for B { fn draw(&self) {} }
#[cfg(unix)] fn platform() {}
#[cfg(windows)] fn platform() {}
fn main() { platform(); show(A); }
