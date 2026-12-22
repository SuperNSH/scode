mod common;

use common::*;
use scode_vim::VimMode;

#[test]
fn smoke() {
    let mut h = ed("foo bar baz");
    feed(&mut h, "dw");
    assert_eq!(text(&h), "bar baz");
    feed(&mut h, "cwX<esc>");
    assert_eq!(text(&h), "X baz");
    assert_eq!(cur(&h), (0, 0));
    assert_eq!(mode(&h), VimMode::Normal);
    let mut h = ed("one\ntwo\nthree\n");
    feed(&mut h, "ddp");
    assert_eq!(text(&h), "two\none\nthree\n");
    assert_eq!(cur(&h), (1, 0));
    let mut h = ed("a");
    feed(&mut h, "A<cr>b<esc>");
    assert_eq!(text(&h), "a\nb\n");
    let mut h = ed("");
    feed(&mut h, "i<cr><cr>x<esc>");
    assert_eq!(text(&h), "\n\nx\n");
}
