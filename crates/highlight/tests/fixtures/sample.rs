//! 在庫の管理を行う、ハイライトの確認用の見本。

use std::collections::HashMap;
use std::fmt;

/// 品物の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Tool,
    Food { perishable: bool },
    Other(u8),
}

pub const MAX_ITEMS: usize = 0x1f_u32 as usize + 1_000;
static GREETING: &str = "こんにちは、\"世界\"\n\t\u{1F600}";

#[derive(Debug)]
pub struct Item<'a, T: Clone + fmt::Debug> {
    name: &'a str,
    count: u32,
    payload: Option<T>,
}

impl<'a, T> Item<'a, T>
where
    T: Clone + fmt::Debug,
{
    pub fn new(name: &'a str, payload: Option<T>) -> Self {
        Self { name, count: 0, payload }
    }

    pub fn bump(&mut self, by: u32) -> u32 {
        self.count += by;
        self.count
    }
}

impl<T: Clone + fmt::Debug> fmt::Display for Item<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} x{}", self.name, self.count)
    }
}

macro_rules! square {
    ($x:expr) => {
        $x * $x
    };
    ($x:expr, $($rest:tt)*) => {{
        let first = $x * $x;
        first + square!($($rest)*)
    }};
}

fn classify(kind: Kind) -> &'static str {
    match kind {
        Kind::Tool => "tool",
        Kind::Food { perishable: true } => "fresh",
        Kind::Food { .. } => "food",
        Kind::Other(n) if n > 10 => "big",
        Kind::Other(_) => "other",
    }
}

fn totals(items: &[(String, u32)]) -> HashMap<String, u32> {
    let mut map = HashMap::new();
    for (name, count) in items {
        *map.entry(name.clone()).or_insert(0) += count;
    }
    map
}

pub fn run() {
    let raw = r#"raw "string" with # inside"#;
    let bytes = b"bytes\x00";
    let ch = 'x';
    let items = vec![("a".to_string(), 1), ("b".to_string(), 2 + square!(3))];
    let total: u32 = items.iter().map(|(_, c)| *c).sum();
    println!("total = {}, raw = {raw}, {:?} {:#x}", total, bytes, ch as u32);
    let nested = vec![vec![1, 2, 3], vec![4, 5, 6]];
    assert_eq!(nested.iter().flatten().count(), 6, "count of {}", nested.len());
    let result: Result<u32, String> = Ok(1);
    if let Ok(v) = result {
        println!("{}", format!("{}-{}", v, square!(v, 2, 3)));
    }
    let blocks = vec![{ let t = 1; t * 2 }, if total > 1 { 2 } else { 3 }];
    println!("{} {}", match blocks[0] { 2 => "two", _ => "other" }, { let u = blocks.len(); u });
    let closure = |a: i32, b: i32| -> i32 { a * b };
    let _ = closure(2, 3);
    'outer: loop {
        break 'outer;
    }
    let _ = GREETING;
}

#[cfg(feature = "extra")]
mod extra {
    use super::*;

    #[inline]
    fn bump_adds() {
        let mut item = Item::new("a", Some(1u8));
        assert_eq!(item.bump(2), 2);
    }

    /* ブロックコメント
       複数行 */
    #[inline(never)]
    #[deprecated(note = "boom")]
    fn panics() {
        panic!("boom {}", 1);
    }
}
