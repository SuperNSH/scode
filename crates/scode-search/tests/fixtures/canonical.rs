fn add(a: i32, b: i32) -> i32 {
    let r = a + b;
    r
}
fn main() {
    let x = add(1, 2);
    println!("{}", x);
}
struct Point { x: i32, y: i32 }
impl Point {
    fn origin() -> Self {
        let s = Self { x: 0, y: 0 };
        s
    }
}
const MAX: i32 = 100;
static NAME: &str = "point";
trait Shape { fn area(&self) -> i32; }
enum Color { Red, Green, Blue }
fn uses() {
    if true { return; }
    while false { break; }
    let v = match Some(1) { Some(v) => v, None => 0 };
}
async fn fetch() -> i32 {
    let v = 42;
    v
}
unsafe fn danger() {
    let x = 1;
}
pub fn exported() {
    let x = 2;
}