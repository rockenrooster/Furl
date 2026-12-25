use furl_engine::archive::container::Container;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let c = Container::open(a[1].as_ref(), "", &furl_engine::StopToken::new()).unwrap_or_else(|_| panic!("open"));
    let book = c.book.as_ref().unwrap();
    println!("groups {} level {:?}", c.index.groups.len(), c.index.level);
    let x = c.index.items.iter().find(|i| i.path == a[2]).unwrap();
    println!("{} start {} size {} checksum {:x}", x.path, x.start, x.size, x.checksum);
    let g = c.index.groups.iter().rev().find(|g| g.start <= x.start).unwrap();
    println!("group start {} raw {} held {} opened {} blocks {} remakes {}", g.start, g.raw_size, g.held, g.opened, g.blocks.len(), g.remakes.len());
    let (from, to) = (x.start - g.start, x.start - g.start + x.size);
    println!("file at {from}..{to} in the group");
    let owner = |held: u64| {
        let g = c.index.groups.iter().rev().find(|g| g.held <= held).unwrap();
        let at = held - g.held;
        if at >= g.raw_size { return format!("group {} opened {}", g.start, at - g.raw_size); }
        let p = g.start + at;
        for k in 0..book.versions.len() {
            for i in c.items_of(k).unwrap_or_else(|_| panic!()) {
                if i.start <= p && p < i.start + i.size { return format!("{} + {} (version {})", i.path, p - i.start, book.versions[k].about.number); }
            }
        }
        format!("group {} at {at}, of nobody", g.start)
    };
    for r in g.repeats.iter().filter(|r| r.to < to && r.to + r.size > from) {
        let what = if r.is_hole() { "hole".into() } else if r.is_far() { format!("far copy of {} to {}", owner((g.held as i64 + r.from) as u64), owner((g.held as i64 + r.from) as u64 + r.size - 1)) } else { format!("copy from {}", r.from) };
        println!("  {}..{} ({} bytes) {what}", r.to as i64 - from as i64, (r.to + r.size) as i64 - from as i64, r.size);
    }
    for r in g.remakes.iter() { println!("  remake at {} size {}", r.to as i64 - from as i64, r.size); }
    for b in &g.blocks { println!("  block {:?} {:?} {} of {}, first piece {:?}", b.codec, b.lane, b.size, b.content(), b.pieces.first()); }
}
