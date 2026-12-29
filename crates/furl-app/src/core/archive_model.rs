//! An open archive as the app sees it: a tree over the engine's flat, path-sorted entry list, with folder totals, a global
//! name order, sorting and searching. Built once in another thread, then only read.
use std::collections::HashMap;
use std::sync::Arc;

use furl_engine::{Archive, ArchiveInfo, Entry, StopToken, key_of};

use super::names::{Query, compare_names, name_key};
use crate::base::kinds::{KINDS, Kind, KindTotals, kind_of, type_name};
use crate::gfx::roll::Stripe;

pub type NodeId = u32;
pub const ROOT: NodeId = 0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Node {
    /// Its path is the beginning of the one of this entry.
    from: u32,
    path_end: u32,
    /// Where the last part of the path starts.
    pub name_at: u32,
    /// None: a folder that is only implied by what is inside it.
    pub entry: Option<u32>,
    pub parent: NodeId,
    // children, as a range in `child_ids`
    first: u32,
    count: u32,
    /// Files below a folder.
    pub files: u32,
    /// For folders: everything below.
    pub size: u64,
    pub packed: u64,
    /// For folders: their own time, or the newest below.
    pub modified: u64,
    pub kind: Kind,
    pub folder: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Column {
    #[default]
    Name,
    Size,
    Packed,
    Saved,
    Modified,
    Type,
}
impl Column {
    pub const ALL: [Column; 6] =
        [Column::Name, Column::Size, Column::Packed, Column::Saved, Column::Modified, Column::Type];
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

/// The archive, or only what its entries are called when the file has been let go of.
enum Source {
    Open(Box<dyn Archive>),
    Detached(Arc<[Box<str>]>),
}
pub struct ArchiveModel {
    source: Source,
    info: ArchiveInfo,
    nodes: Vec<Node>,
    child_ids: Vec<NodeId>,
    /// Position of each node in the order of all names.
    rank: Vec<u32>,
    kinds: KindTotals,
    stripes: Vec<Stripe>,
    /// The rows of the folder that somebody sees first, if they are many.
    first: Option<(NodeId, Sort, Vec<NodeId>)>,
}

/// Listings up to this size are sorted between two frames; anything bigger goes to another thread.
pub const SYNC_LIMIT: usize = 30_000;
/// Below this one thread is quicker.
const PARALLEL_FROM: usize = 20_000;
/// As many as may run at once: some people keep a program on a part of the processors.
fn threads() -> usize {
    furl_engine::base::topology::processor_count().clamp(1, 16) as usize
}
/// Sorts with several threads if that is worth it.
fn sort_fast<T: Copy + Send + Sync>(items: &mut [T], less: impl Fn(&T, &T) -> std::cmp::Ordering + Sync) {
    let threads = threads();
    if items.len() < PARALLEL_FROM || threads < 2 {
        return items.sort_unstable_by(&less);
    }
    let mut size = items.len().div_ceil(threads);
    std::thread::scope(|s| items.chunks_mut(size).for_each(|part| _ = s.spawn(|| part.sort_unstable_by(&less))));
    // neighbours are joined until there is only one part
    let mut other = items.to_vec();
    while size < items.len() {
        std::thread::scope(|s| {
            for (from, to) in items.chunks(2 * size).zip(other.chunks_mut(2 * size)) {
                s.spawn(|| {
                    let (mut a, mut b) = from.split_at(size.min(from.len()));
                    for to in to {
                        let first = match (a.first(), b.first()) {
                            (Some(x), Some(y)) => less(y, x).is_ge(),
                            (x, _) => x.is_some(),
                        };
                        *to = *if first { a.split_off_first() } else { b.split_off_first() }.unwrap();
                    }
                });
            }
        });
        items.copy_from_slice(&other);
        size *= 2;
    }
}

/// A list of what is made for each number, by several threads if that is worth it.
fn make_fast<T: Send>(count: usize, make: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = threads();
    if count < PARALLEL_FROM || threads < 2 {
        return (0..count).map(make).collect();
    }
    let (size, make) = (count.div_ceil(threads), &make);
    std::thread::scope(|s| {
        let part = |i: usize| (i * size).min(count)..((i + 1) * size).min(count);
        let parts: Vec<_> = (0..threads).map(|i| s.spawn(move || part(i).map(make).collect::<Vec<_>>())).collect();
        let mut all = Vec::with_capacity(count);
        parts.into_iter().for_each(|made| all.append(&mut made.join().unwrap()));
        all
    })
}

impl ArchiveModel {
    /// None when stopped. `folder` and `sort` are what somebody sees first.
    pub fn build(archive: Box<dyn Archive>, folder: &str, sort: Sort, stop: &StopToken) -> Option<Arc<Self>> {
        let mut model = Self {
            info: archive.info().clone(),
            source: Source::Open(archive),
            nodes: Vec::new(),
            child_ids: Vec::new(),
            rank: Vec::new(),
            kinds: KindTotals::default(),
            stripes: Vec::new(),
            first: None,
        };
        for step in [Self::build_tree, Self::build_totals, Self::build_ranks] {
            step(&mut model);
            if stop.stopped() {
                return None;
            }
        }
        let folder = model.find_folder(folder);
        if model.children(folder).len() > SYNC_LIMIT {
            model.first = Some((folder, sort, model.list(folder, sort, stop)));
        }
        Some(Arc::new(model))
    }
    /// The same contents without the archive behind them. Lets the view stay up while the file is replaced.
    pub fn detached(&self) -> Arc<Self> {
        let names = match &self.source {
            Source::Open(archive) => archive.entries().iter().map(|e| e.path.as_str().into()).collect(),
            Source::Detached(names) => names.clone(),
        };
        Arc::new(Self {
            source: Source::Detached(names),
            info: self.info.clone(),
            nodes: self.nodes.clone(),
            child_ids: self.child_ids.clone(),
            rank: self.rank.clone(),
            kinds: self.kinds,
            stripes: self.stripes.clone(),
            first: None,
        })
    }
    /// None when detached.
    pub fn archive(&self) -> Option<&dyn Archive> {
        if let Source::Open(archive) = &self.source { Some(&**archive) } else { None }
    }
    pub fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn path(&self, id: NodeId) -> &str {
        let n = self.node(id);
        if n.path_end == 0 {
            return ""; // there may be no entries at all
        }
        let whole = match &self.source {
            Source::Open(archive) => &archive.entries()[n.from as usize].path,
            Source::Detached(names) => &*names[n.from as usize],
        };
        &whole[..n.path_end as usize]
    }
    pub fn name(&self, id: NodeId) -> &str {
        &self.path(id)[self.node(id).name_at as usize..]
    }
    pub fn children(&self, folder: NodeId) -> &[NodeId] {
        let n = self.node(folder);
        &self.child_ids[n.first as usize..(n.first + n.count) as usize]
    }
    /// The deepest part of the path that exists.
    pub fn find_folder(&self, path: &str) -> NodeId {
        let mut at = ROOT;
        for part in path.split('/').filter(|part| !part.is_empty()) {
            let folders = || self.children(at).iter().copied().filter(|&id| self.node(id).folder);
            let alike = || {
                let key = key_of(part);
                folders().find(|&id| key_of(self.name(id)) == key)
            };
            match folders().find(|&id| self.name(id) == part).or_else(alike) {
                Some(id) => at = id,
                None => break,
            }
        }
        at
    }
    pub fn kinds(&self) -> &KindTotals {
        &self.kinds
    }
    pub fn stripes(&self) -> &[Stripe] {
        &self.stripes
    }

    fn build_tree(&mut self) {
        let Source::Open(archive) = &self.source else { return };
        let entries: &[Entry] = archive.entries();
        let mut nodes = Vec::with_capacity(entries.len() + entries.len() / 8 + 1);
        nodes.push(Node { folder: true, ..Default::default() });
        // By parent and name. Whole paths would have to be read again for each of their levels.
        let mut folders: HashMap<(NodeId, &str), NodeId> = HashMap::new();
        // "Docs/a" and "docs/b" lie in one folder on Windows. The engine extracts and deletes them together, so they are shown that way.
        let mut alike: HashMap<(NodeId, String), NodeId> = HashMap::new();
        // Entries come sorted by path, so the folder of one entry is nearly always the folder of the one before it.
        let mut last: (&str, NodeId) = ("", ROOT);
        for (i, e) in entries.iter().enumerate().filter(|(_, e)| !e.path.is_empty()) {
            let (i, name_at) = (i as u32, e.path.rfind('/').map_or(0, |slash| slash + 1));
            let folder = &e.path[..name_at.saturating_sub(1)];
            if last.0 != folder {
                // Create the missing ones from the top down; an archive need not list its folders.
                let (mut at, mut from) = (ROOT, 0);
                for part in folder.split('/').take_while(|_| !folder.is_empty()) {
                    let end = from + part.len();
                    at = *folders.entry((at, part)).or_insert_with(|| {
                        *alike.entry((at, key_of(part))).or_insert_with(|| {
                            nodes.push(Node {
                                from: i,
                                path_end: end as u32,
                                name_at: from as u32,
                                parent: at,
                                folder: true,
                                ..Default::default()
                            });
                            nodes.len() as u32 - 1
                        })
                    });
                    from = end + 1;
                }
                last = (folder, at);
            }
            let node = Node {
                from: i,
                path_end: e.path.len() as u32,
                name_at: name_at as u32,
                entry: Some(i),
                parent: last.1,
                modified: e.modified,
                ..Default::default()
            };
            let name = &e.path[name_at..];
            if !e.is_folder() {
                nodes.push(Node { size: e.size, packed: e.packed, ..node });
                continue;
            }
            let id = *folders.entry((last.1, name)).or_insert_with(|| {
                *alike.entry((last.1, key_of(name))).or_insert_with(|| {
                    nodes.push(Node { folder: true, ..node });
                    nodes.len() as u32 - 1
                })
            });
            let known = &mut nodes[id as usize];
            known.entry = Some(i);
            known.modified = e.modified;
        }
        // Children as ranges in one array: count, then place.
        for i in 1..nodes.len() {
            let parent = nodes[i].parent as usize;
            nodes[parent].count += 1;
        }
        let mut at = 0;
        for n in &mut nodes {
            n.first = at;
            at += std::mem::take(&mut n.count);
        }
        self.child_ids = vec![0; at as usize];
        for i in 1..nodes.len() {
            let parent = nodes[i].parent as usize;
            let parent = &mut nodes[parent];
            self.child_ids[(parent.first + parent.count) as usize] = i as NodeId;
            parent.count += 1;
        }
        self.nodes = nodes;
        let kinds = make_fast(self.nodes.len(), |i| {
            let id = i as NodeId;
            if self.node(id).folder { Kind::default() } else { kind_of(self.name(id)) }
        });
        self.nodes.iter_mut().zip(kinds).for_each(|(node, kind)| node.kind = kind);
    }
    fn build_totals(&mut self) {
        let mut stripes = StripeBuilder::default();
        for n in self.nodes.iter().filter(|n| !n.folder) {
            self.kinds[n.kind as usize] += n.size;
            stripes.add(n.kind, n.size);
        }
        self.stripes = stripes.finish(MOST_STRIPES);
        // A parent always comes before what is in it, so one pass from the back adds everything up.
        for i in (1..self.nodes.len()).rev() {
            let n = self.nodes[i];
            let parent = &mut self.nodes[n.parent as usize];
            parent.size += n.size;
            parent.packed += n.packed;
            parent.files += if n.folder { n.files } else { 1 };
            if parent.entry.is_none() {
                parent.modified = parent.modified.max(n.modified);
            }
        }
    }
    fn build_ranks(&mut self) {
        let mut items: Vec<(u128, NodeId)> =
            make_fast(self.nodes.len(), |i| (name_key(self.name(i as NodeId)), i as NodeId));
        sort_fast(&mut items, |a, b| {
            a.0.cmp(&b.0).then_with(|| compare_names(self.name(a.1), self.name(b.1))).then(a.1.cmp(&b.1))
        });
        self.rank = vec![0; items.len()];
        for (i, item) in items.iter().enumerate() {
            self.rank[item.1 as usize] = i as u32;
        }
    }

    fn sort_nodes(&self, ids: &mut [NodeId], sort: Sort) {
        const TOP: u64 = 1 << 63;
        // Types compare as text: give each distinct type its place in the alphabet once.
        let extension = |id: NodeId| {
            let name = self.name(id);
            name.rfind('.').map_or("", |dot| &name[dot..])
        };
        let mut types: HashMap<&str, u64> = HashMap::new();
        if sort.column == Column::Type {
            let mut names: Vec<(String, &str)> = Vec::new();
            for &id in ids.iter().filter(|&&id| !self.node(id).folder) {
                if types.insert(extension(id), 0).is_none() {
                    names.push((type_name(self.name(id)), extension(id)));
                }
            }
            names.sort_by(|a, b| compare_names(&a.0, &b.0));
            let mut place = 0;
            for (i, (name, extension)) in names.iter().enumerate() {
                place += u64::from(i != 0 && *name != names[i - 1].0);
                types.insert(extension, place);
            }
        }
        let key = |id: NodeId| {
            let n = self.node(id);
            let key = match sort.column {
                Column::Name => self.rank[id as usize].into(),
                Column::Size => n.size,
                Column::Packed => n.packed,
                Column::Saved if n.packed < n.size => ((1.0 - n.packed as f64 / n.size as f64) * 1e9) as u64,
                Column::Saved => 0,
                Column::Modified => n.modified,
                Column::Type if n.folder => 0,
                Column::Type => types[extension(id)],
            } & (TOP - 1);
            // folders stay on top whichever way the column runs
            let top = if n.folder { 0 } else { TOP };
            top | if sort.descending { TOP - 1 - key } else { key }
        };
        let mut items: Vec<(u64, u32, NodeId)> = ids.iter().map(|&id| (key(id), self.rank[id as usize], id)).collect();
        sort_fast(&mut items, |a, b| a.cmp(b));
        ids.iter_mut().zip(items).for_each(|(id, item)| *id = item.2);
    }
    /// The rows of a large folder that have been sorted already.
    pub fn ready(&self, folder: NodeId, sort: Sort) -> Option<Vec<NodeId>> {
        self.first.as_ref().filter(|x| (x.0, x.1) == (folder, sort)).map(|x| x.2.clone())
    }
    /// One folder, sorted, folders first. Empty when stopped.
    pub fn list(&self, folder: NodeId, sort: Sort, stop: &StopToken) -> Vec<NodeId> {
        let mut ids = if stop.stopped() { Vec::new() } else { self.children(folder).to_vec() };
        self.sort_nodes(&mut ids, sort);
        ids
    }
    /// Everything in the archive that matches, sorted the same way.
    pub fn search(&self, query: &Query, sort: Sort, stop: &StopToken) -> Vec<NodeId> {
        const CHUNK: usize = 1 << 13;
        let threads = threads();
        let size = self.nodes.len().div_ceil(threads).max(CHUNK);
        // several threads work through a part each; the pieces join up in order
        let scan = |part: usize| {
            let mut found = Vec::new();
            for id in (part * size).max(1)..((part + 1) * size).min(self.nodes.len()) {
                if id % CHUNK == 0 && stop.stopped() {
                    break;
                }
                let id = id as NodeId;
                if query.matches(self.path(id), self.node(id).name_at as usize) {
                    found.push(id);
                }
            }
            found
        };
        let scan = &scan;
        let mut ids: Vec<NodeId> = std::thread::scope(|s| {
            let parts = 1..self.nodes.len().div_ceil(size);
            let others: Vec<_> = parts.map(|part| s.spawn(move || scan(part))).collect();
            let mine = scan(0);
            others.into_iter().fold(mine, |mut all, part| {
                all.extend(part.join().unwrap());
                all
            })
        });
        if stop.stopped() {
            return Vec::new();
        }
        self.sort_nodes(&mut ids, sort);
        ids
    }

    /// Entry indexes for the engine: a folder stands for everything below it.
    pub fn entries_of(&self, nodes: &[NodeId]) -> Vec<u32> {
        let mut out = Vec::new();
        let mut open: Vec<NodeId> = nodes.iter().rev().copied().collect();
        while let Some(id) = open.pop() {
            match self.node(id).entry {
                Some(entry) => out.push(entry),
                None => open.extend(self.children(id).iter().rev()),
            }
        }
        out
    }
}

// ---- stripes

pub const MOST_STRIPES: usize = 16;

/// The pattern of a roll: contents in the order given, boiled down to a handful of stretches, in true proportion.
#[derive(Clone, Default)]
pub struct StripeBuilder(Vec<(Kind, f64)>);
impl StripeBuilder {
    pub fn add(&mut self, kind: Kind, bytes: u64) {
        // Even an empty file is something; a folder full of them should not leave the roll blank.
        let weight = bytes as f64 + 1.0;
        match self.0.last_mut() {
            Some(last) if last.0 == kind => last.1 += weight,
            _ => self.0.push((kind, weight)),
        }
        if self.0.len() >= 4096 {
            self.squeeze();
        }
    }
    /// Joins neighbours in pairs, keeping the kind that weighs more. Loses detail far below what a roll can show.
    fn squeeze(&mut self) {
        let mut half: Vec<(Kind, f64)> = Vec::new();
        for pair in self.0.chunks(2) {
            let mut run = pair[0];
            if let Some(second) = pair.get(1) {
                run = (if second.1 > run.1 { second.0 } else { run.0 }, run.1 + second.1);
            }
            match half.last_mut() {
                Some(last) if last.0 == run.0 => last.1 += run.1,
                _ => half.push(run),
            }
        }
        self.0 = half;
    }
    pub fn finish(&self, most: usize) -> Vec<Stripe> {
        let (mut sum, mut truth) = (0.0, [0.0; KINDS]);
        for (kind, bytes) in &self.0 {
            sum += bytes;
            truth[*kind as usize] += bytes;
        }
        if sum <= 0.0 {
            return Vec::new();
        }
        let all = self.0.iter().map(|(kind, bytes)| Stripe { kind: *kind, share: (bytes / sum) as f32 }).collect();
        let mut out = reduce(all, most, 0.025);
        // Joining runs shifted a little from one kind to another; stretch each kind back to its true share.
        let mut now = [0.0; KINDS];
        out.iter().for_each(|s| now[s.kind as usize] += f64::from(s.share));
        let mut total = 0.0;
        for s in &mut out {
            let k = s.kind as usize;
            s.share = (f64::from(s.share) * (truth[k] / sum) / now[k]) as f32;
            total += f64::from(s.share);
        }
        out.iter_mut().for_each(|s| s.share = (f64::from(s.share) / total) as f32);
        out
    }
}
/// Gives the smallest ones to a neighbour until few enough are left and none of them is tiny.
fn reduce(mut runs: Vec<Stripe>, most: usize, least: f32) -> Vec<Stripe> {
    while runs.len() > 1 {
        let mut i = 0;
        for k in 1..runs.len() {
            if runs[k].share < runs[i].share {
                i = k;
            }
        }
        if runs.len() <= most && runs[i].share >= least {
            break;
        }
        let into = match i {
            0 => 1,
            _ if i + 1 == runs.len() || runs[i - 1].share >= runs[i + 1].share => i - 1,
            _ => i + 1,
        };
        runs[into].share += runs[i].share;
        runs.remove(i);
        runs.dedup_by(|next, before| {
            let same = next.kind == before.kind;
            before.share += if same { next.share } else { 0.0 };
            same
        });
    }
    runs
}
pub fn simplify(stripes: &[Stripe], most: usize) -> Vec<Stripe> {
    reduce(stripes.to_vec(), most, 0.05)
}
