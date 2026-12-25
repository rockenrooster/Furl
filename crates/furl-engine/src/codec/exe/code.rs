//! Walks x86 / x64 code: splits it into heads and operand fields, and puts it back together.
use std::sync::OnceLock;

use super::Kind;
use super::coder::*;
use super::fields::*;
use super::heads::{MAP_SIZE, TokenMap, shape};
use super::scan::*;
use super::start::START;
use super::tables::*;
use crate::base::heap::{Roomy, zeroed};
use crate::base::{Buffer, Plain, load, store};

// One entropy coded stream per model, so that each can be decoded in its own loop: padding, one-byte displacements and
// immediates, those of four bytes, jumps, calls, addresses of data, tables.
pub const STREAMS: usize = 9;
const PADS: usize = 0;
const CALLS: usize = 6;
const DATA: usize = 7;
const TABLES: usize = 8;

/// All adaptive tables. Nothing but `Nibble`s, in the order of `START`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Tables {
    pads: PadTables,
    disp8: ByteTables<16, 8>,
    imm8: ByteTables<32, 32>,
    disp32: DisplacementTables,
    imm32: ImmediateTables,
    jumps: JumpTables,
    /// Calls and jumps out of a chunk.
    calls: AddressTables<CODE_GROUPS>,
    /// [rip + x]
    data: AddressTables<DATA_GROUPS>,
    pe: PeTables,
}
const _: () = assert!(size_of::<Tables>() == START.len() * size_of::<Nibble>());
/// The part of `Tables` for code comes first.
const CODE_TABLES: usize = core::mem::offset_of!(Tables, pe) / size_of::<Nibble>();
const _: () = assert!(core::mem::offset_of!(Tables, pe) + size_of::<PeTables>() == size_of::<Tables>());

/// One table from its compact form.
fn expand_start(code: u64) -> Nibble {
    /// 2^(-n / 1.5) in 1/65536. Whole numbers all the way: every machine must get the same tables.
    static POWER: [u32; 16] =
        [65536, 41285, 26008, 16384, 10321, 6502, 4096, 2580, 1625, 1024, 645, 406, 256, 161, 102, 64];
    let digits: [usize; 16] = core::array::from_fn(|s| (code >> (4 * s) & 15) as usize);
    let weight = digits.map(|n| POWER[n]);
    let sum: u32 = weight.iter().sum();
    let mut t = Nibble([0; 16]);
    let mut below = 0;
    for s in 0..15 {
        below += weight[s];
        // Every symbol keeps at least 1 / 32768.
        t.0[s] = (s as u64 + 1 + below as u64 * (PROB_ONE as u64 - 16) / sum as u64) as u16;
    }
    // As sure as after 16 symbols, or after 2: see `RATE` for what the gauge means.
    let unsure = digits.iter().all(|&n| n != 0);
    t.0[15] = if unsure { 0x8000 + 32768 * 4 / 5 } else { 0x8000 + 32768 * 32 / 33 } as u16;
    t
}
/// What the tables contain at the start of a block: typical statistics of compiled code.
fn start_tables() -> &'static Tables {
    static ALL: OnceLock<Box<Tables>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut t: Box<Tables> = unsafe { zeroed() };
        let all = unsafe { core::slice::from_raw_parts_mut(core::ptr::from_mut(&mut *t).cast(), START.len()) };
        for (t, &code) in all.iter_mut().zip(&START) {
            *t = expand_start(code);
        }
        t
    })
}

#[repr(C)]
struct Models {
    tables: Tables,
    pads: PadField,
    disp8: ByteField<true>,
    imm8: ByteField<false>,
    disp32: DisplacementField,
    imm32: ImmediateField,
    jumps: JumpField,
    calls: AddressField<CODE_GROUPS>,
    data: AddressField<DATA_GROUPS>,
    exceptions: ExceptionTable,
    // Code and tables are seldom in the same block, so each part is only made ready when it is needed.
    code_ready: bool,
    pe_ready: bool,
}
impl Models {
    fn reset(&mut self) {
        self.code_ready = false;
        self.pe_ready = false;
    }
    fn prepare_code(&mut self) {
        if core::mem::replace(&mut self.code_ready, true) {
            return;
        }
        let (from, to) = (core::ptr::from_ref(start_tables()), core::ptr::from_mut(&mut self.tables));
        unsafe { core::ptr::copy_nonoverlapping(from.cast::<Nibble>(), to.cast::<Nibble>(), CODE_TABLES) };
        self.pads.reset();
        self.disp8.reset();
        self.imm8.reset();
        self.disp32.reset();
        self.imm32.reset();
        self.jumps.reset();
        self.calls.reset();
        self.data.reset();
    }
    /// Codes a whole table.
    unsafe fn run_table<P: Port>(&mut self, port: &mut P, kind: Kind, data: *mut u8, size: usize) {
        if !core::mem::replace(&mut self.pe_ready, true) {
            self.tables.pe = start_tables().pe;
            self.exceptions.reset();
        }
        let pe = &mut self.tables.pe;
        match kind {
            Kind::Exceptions => self.exceptions.run(port, &mut pe.exceptions, data, size),
            Kind::Relocations => relocations(port, &mut pe.relocations, data, size),
            _ => address_list(port, &mut pe.lists, data, size, kind == Kind::FlaggedTargets),
        }
    }
}

// Lists of operand fields, by kind.
const DISP8_LIST: usize = 0;
const DISP32_LIST: usize = 1;
const RIP_LIST: usize = 2;
const IMM8_LIST: usize = 3;
const IMM32_LIST: usize = 4;
const JUMP_LIST: usize = 5;
const CALL_LIST: usize = 6;
const NOWHERE: usize = 7;
const LISTS: usize = 8;

/// The tokens of a chunk and their operand fields.
struct ChunkMap {
    start: [u16; CHUNK_TOKENS + 1],
    after: [u16; CHUNK_TOKENS + 1],
    refs: [[Ref; CHUNK_TOKENS + 1]; LISTS],
    refs_count: [u32; LISTS],
    count: usize,
    after_count: usize,
}
impl ChunkMap {
    fn list(&self, l: usize) -> &[Ref] {
        &self.refs[l][..self.refs_count[l] as usize]
    }
    fn chunk(&self, main: *const u8, text: *mut u8, address: u32) -> Chunk<'_> {
        Chunk { main, text, address, start: &self.start[..self.count + 1], after: &self.after[..self.after_count] }
    }
}

#[derive(Clone, Copy)]
pub struct ChunkSize {
    pub main: u16,
    pub text: u16,
}

/// Addresses of the functions of an image, as far as they can be told from the code: whatever follows the padding or
/// the aligned end of other code. Both sides see the same ones.
type Functions = Vec<u32>;

/// The models look at up to eight bytes in front of a token. This supplies them for the very start of the main stream.
struct HeadCopy {
    bytes: Vec<u8>,
}
impl HeadCopy {
    /// `offset`: position of the chunk in the main stream, to which `main` points.
    unsafe fn get(&mut self, main: *const u8, offset: usize, size: usize) -> *const u8 {
        if offset >= MAIN_BEFORE {
            return main;
        }
        self.bytes.clear();
        self.bytes.stretch(MAIN_BEFORE + size + SCAN_AHEAD + 40, 0);
        let to = self.bytes.as_mut_ptr().add(MAIN_BEFORE);
        core::ptr::copy_nonoverlapping(main.sub(offset), to.sub(offset), offset + size);
        to
    }
}

// ------------------------------------------------------------------------------------------------------------------
// Walking
// ------------------------------------------------------------------------------------------------------------------

/// Where the fields of a token go, by its shape.
#[derive(Clone, Copy)]
#[repr(C)]
struct Fields {
    disp_list: u8,
    disp_size: u8,
    imm_list: u8,
    imm_size: u8,
}
#[repr(C, align(64))]
struct AllFields([Fields; 128]);
static FIELDS: AllFields = {
    let list: [usize; FIELD_KINDS] =
        [NOWHERE, DISP8_LIST, DISP32_LIST, RIP_LIST, IMM8_LIST, IMM32_LIST, JUMP_LIST, JUMP_LIST, JUMP_LIST, CALL_LIST];
    let mut t = [Fields { disp_list: 0, disp_size: 0, imm_list: 0, imm_size: 0 }; 128];
    let mut i = 0;
    while i < 128 {
        let k = shape::TOKENS[i];
        t[i] = Fields {
            disp_list: list[k.disp_kind() as usize] as u8,
            disp_size: k.disp() as u8,
            imm_list: list[k.imm_kind() as usize] as u8,
            imm_size: k.imm() as u8,
        };
        i += 1;
    }
    AllFields(t)
};

/// Fills the lists of a `ChunkMap`, with everything that changes in registers or on the stack.
struct Notes {
    next: [*mut Ref; LISTS],
}
impl Notes {
    fn new(map: &mut ChunkMap) -> Self {
        Self { next: core::array::from_fn(|l| map.refs[l].as_mut_ptr()) }
    }
    fn close(&self, map: &mut ChunkMap, count: usize) {
        map.count = count;
        for l in 0..LISTS {
            map.refs_count[l] = unsafe { self.next[l].offset_from(map.refs[l].as_ptr()) } as u32;
        }
    }
    /// Token number `index` has a head of `size` bytes that ends at `head` in the main bytes; its fields begin at
    /// `text`. Returns the size of the fields.
    #[inline(always)]
    unsafe fn add(&mut self, index: usize, size: usize, head: usize, text: usize, shape: u32) -> usize {
        let f = *FIELDS.0.get_unchecked(shape as usize);
        let r = index as u64 | (head as u64) << 16 | (text as u64) << 32 | (size as u64) << 48;
        self.put(f.disp_list, r);
        self.put(f.imm_list, r.wrapping_add((f.disp_size as u64) << 32));
        f.disp_size as usize + f.imm_size as usize
    }
    #[inline(always)]
    unsafe fn put(&mut self, list: u8, r: u64) {
        const { assert!(size_of::<Ref>() == size_of::<u64>()) };
        let next = self.next.get_unchecked_mut(list as usize);
        store((*next).cast(), r);
        *next = next.add((list as usize != NOWHERE) as usize);
    }
}

/// Follows the control flow, to find the places that only a jump can reach and the starts of functions.
struct Flow {
    state: u32,
}
const RUNNING: u32 = 0;
const STOPPED: u32 = 1;
const PADDED: u32 = 2;
impl Flow {
    /// Whether anything has to be done for a token with this shape.
    #[inline(always)]
    fn matters(&self, shape: u32) -> bool {
        shape >> 5 | self.state != RUNNING
    }
    #[inline(always)]
    fn function_starts(&self, shape: u32) -> bool {
        self.state == PADDED && shape >> 5 < shape::PADS
    }
    /// Token number `index`.
    #[inline(always)]
    fn step(
        &mut self, after: &mut [u16; CHUNK_TOKENS + 1], after_count: &mut usize, functions: &mut Functions, shape: u32,
        index: usize, address: u32,
    ) {
        let end = shape >> 5;
        let filler = end >= shape::PADS;
        if self.state != RUNNING && !filler {
            after[*after_count] = index as u16;
            *after_count += 1;
            if self.state == PADDED || address % 16 == 0 {
                functions.add(address);
            }
        }
        self.state = if end == shape::PADS {
            PADDED
        } else if end == shape::STOPS {
            STOPPED
        } else if filler && self.state != RUNNING {
            PADDED
        } else {
            RUNNING
        };
    }
}

// ------------------------------------------------------------------------------------------------------------------
// Models
// ------------------------------------------------------------------------------------------------------------------

const CALL_GROUP: u32 = 0;
const JMP_GROUP: u32 = 1;
const JCC_GROUP: u32 = 2;

/// How a token uses [rip + x]: things of one kind tend to live close together.
#[inline(always)]
unsafe fn data_group(head_end: *const u8, head_size: u16) -> u32 {
    const POINTER_CALL: u8 = 0;
    const LEA: u8 = 1;
    const LOAD64: u8 = 2;
    const LOAD32: u8 = 3;
    const STORE: u8 = 4;
    const TWO_BYTE_OPCODE: u8 = 5;
    const OTHER: u8 = 6;
    const BYTE_SIZED: u8 = 7;
    static GROUP: [u8; 256] = {
        let mut t = [BYTE_SIZED; 256];
        let mut op = 1;
        while op < 256 {
            t[op] = OTHER;
            op += 2;
        }
        t[0xff] = POINTER_CALL;
        t[0x8d] = LEA;
        t[0x8b] = LOAD32;
        t[0x89] = STORE;
        t
    };
    let op = *head_end.sub(2);
    if head_size < 3 {
        return GROUP[op as usize] as u32;
    }
    let before = *head_end.sub(3);
    if before == 0x0f {
        return TWO_BYTE_OPCODE as u32;
    }
    let rex_w = before & 0xf8 == 0x48;
    (if op == 0x8b && rex_w { LOAD64 } else { GROUP[op as usize] }) as u32
}

/// Finds the function that contains an address, for addresses that go up from call to call.
struct Locator<'a> {
    functions: &'a [u32],
    next: usize,
}
impl Locator<'_> {
    #[inline(always)]
    fn find(&mut self, address: u32) -> u32 {
        while self.next < self.functions.len() && self.functions[self.next] <= address {
            self.next += 1;
        }
        (self.next - (self.next != 0) as usize) as u32
    }
}

/// What is done with fields that hold an address. `stream`: `CALLS` or `DATA`, which is where `port`, `field` and
/// `tables` belong as well.
trait Addresses<P> {
    unsafe fn handle<const GROUPS: usize>(
        &mut self, stream: usize, port: &mut P, field: &mut AddressField<GROUPS>, tables: &mut AddressTables<GROUPS>,
        r: &Ref, site: Site,
    );
}

/// Runs all models over a chunk.
unsafe fn run_models<P: Port>(
    ports: &mut [P; STREAMS], models: &mut Models, chunk: &Chunk, map: &ChunkMap, functions: &[u32],
    first_function: usize, addresses: &mut impl Addresses<P>,
) {
    let [_, disp8, imm8, disp32, imm32, jumps, calls, data, _] = ports;
    let tables = &mut models.tables;
    models.disp8.run(disp8, &mut tables.disp8, chunk, map.list(DISP8_LIST));
    models.imm8.run(imm8, &mut tables.imm8, chunk, map.list(IMM8_LIST));
    models.disp32.run(disp32, &mut tables.disp32, chunk, map.list(DISP32_LIST));
    models.imm32.run(imm32, &mut tables.imm32, chunk, map.list(IMM32_LIST));

    // Calls look at six and at four bytes of code up to and including their own opcode.
    let locator = || Locator { functions, next: first_function };
    let code_site = |r: &Ref, group: u32, end: *const u8, locate: &mut Locator| {
        let before = load::<u64>(end.sub(8));
        Site::new(before >> 16, before >> 32, group, locate.find(chunk.address.wrapping_add(r.text as u32)))
    };
    let mut locate = locator();
    models.jumps.run(jumps, &mut tables.jumps, chunk, map.list(JUMP_LIST), |r| {
        let end = chunk.main.add(r.head as usize);
        let group = if *end.sub(1) == 0xe9 { JMP_GROUP } else { JCC_GROUP };
        let site = code_site(r, group, end, &mut locate);
        addresses.handle(CALLS, calls, &mut models.calls, &mut tables.calls, r, site);
    });
    let mut locate = locator();
    for r in map.list(CALL_LIST) {
        let site = code_site(r, CALL_GROUP, chunk.main.add(r.head as usize), &mut locate);
        addresses.handle(CALLS, calls, &mut models.calls, &mut tables.calls, r, site);
    }
    let mut locate = locator();
    for r in map.list(RIP_LIST) {
        let end = chunk.main.add(r.head as usize);
        let function = locate.find(chunk.address.wrapping_add(r.text as u32));
        let group = data_group(end, r.size);
        let site = Site::new(load::<u64>(end.sub(8)) >> 16, Head::new(chunk, r).bytes, group, function);
        addresses.handle(DATA, data, &mut models.data, &mut tables.data, r, site);
    }
}

/// Plain addresses are relative to the origin of the image, which sits in the middle of their range.
const PLAIN_BIAS: u32 = 1 << 30;

// ------------------------------------------------------------------------------------------------------------------
// Encoder
// ------------------------------------------------------------------------------------------------------------------

/// Targets can only be named once all functions are known.
#[derive(Clone, Copy)]
#[repr(C)]
struct Pending {
    site: Site,
    target: u32,
}
unsafe impl Plain for Pending {}
struct PendingList {
    items: Buffer<Pending>,
    size: usize,
}
impl PendingList {
    #[inline(always)]
    fn push(&mut self, p: Pending) {
        if self.size == self.items.capacity() {
            self.items.grow((2 * self.size).max(4096));
        }
        unsafe { *self.items.mut_ptr().add(self.size) = p };
        self.size += 1;
    }
}
/// Notes where addresses lead. `address`: of the chunk.
struct Collect<'a> {
    calls: &'a mut PendingList,
    data: &'a mut PendingList,
    text: *const u8,
    address: u32,
    start: &'a [u16; CHUNK_TOKENS + 1],
}
impl Addresses<SymbolSink> for Collect<'_> {
    #[inline(always)]
    unsafe fn handle<const GROUPS: usize>(
        &mut self, stream: usize, _: &mut SymbolSink, _: &mut AddressField<GROUPS>, _: &mut AddressTables<GROUPS>,
        r: &Ref, site: Site,
    ) {
        let end = self.address.wrapping_add(self.start[r.token as usize + 1] as u32);
        let target = end.wrapping_add(load(self.text.add(r.text as usize)));
        (if stream == CALLS { &mut *self.calls } else { &mut *self.data }).push(Pending { site, target });
    }
}

pub struct CodeWriter {
    models: Box<Models>,
    tokens: Box<TokenMap>,
    map: Box<ChunkMap>,
    sinks: [SymbolSink; STREAMS],
    chunks: Vec<ChunkSize>,
    functions: Functions,
    calls: PendingList,
    data: PendingList,
    copy: HeadCopy,
    origin: u32, // address of the first code of the image
    fresh: bool,
}
impl CodeWriter {
    pub fn new() -> Self {
        let list = || PendingList { items: Buffer::new(), size: 0 };
        Self {
            models: unsafe { zeroed() },
            tokens: unsafe { zeroed() },
            map: unsafe { zeroed() },
            sinks: [const { SymbolSink::new() }; STREAMS],
            chunks: Vec::new(),
            functions: Vec::new(),
            calls: list(),
            data: list(),
            copy: HeadCopy { bytes: Vec::new() },
            origin: 0,
            fresh: true,
        }
    }
    pub fn chunks(&self) -> &[ChunkSize] {
        &self.chunks
    }
    pub fn streams(&self) -> &[SymbolSink; STREAMS] {
        &self.sinks
    }

    /// A new block.
    pub fn begin(&mut self) {
        self.models.reset();
        self.sinks.iter_mut().for_each(SymbolSink::clear);
        self.chunks.clear();
        self.functions.clear();
        self.calls.size = 0;
        self.data.size = 0;
        self.fresh = true;
    }

    /// Takes one chunk off the front of the text. Fills the map and writes the heads; returns their size.
    unsafe fn split<const WIDE: bool>(&mut self, text: *const u8, size: usize, address: u32, main: *mut u8) -> usize {
        let limit = size.min(CHUNK_BYTES);
        let mut notes = Notes::new(&mut self.map);
        let map = &mut *self.map;
        map.after_count = 0;
        let mut flow = Flow { state: PADDED };
        let mut pads = self.sinks[PADS].open(CHUNK_TOKENS * PadField::SYMBOLS);
        let (mut at, mut count, mut out, mut mapped, mut map_end, mut last) = (0, 0, 0, 0, 0, 0);
        while at < limit && count < CHUNK_TOKENS {
            if at >= map_end {
                mapped = at;
                map_end = mapped + MAP_SIZE;
                self.tokens.build::<WIDE>(text.add(mapped), MAP_SIZE.min(limit - mapped), mapped != 0);
            }
            let mut head = self.tokens.head(at - mapped) as usize;
            let mut shape = self.tokens.shape(at - mapped);
            if head == 0 {
                crate::base::cold();
                let t = scan::<WIDE>(text.add(at), at - last == 1 && *text.add(last) == 0x66);
                head = t.head() as usize;
                shape = shape::of(t);
            }
            *map.start.get_unchecked_mut(count) = at as u16;
            let mut length = head + shape::TOKENS.get_unchecked(shape as usize).size() as usize;
            if length > limit - at {
                crate::base::cold();
                if limit < size {
                    break; // this token opens the next chunk
                }
                // The code ends inside a token: keep what there is of it.
                core::ptr::copy_nonoverlapping(text.add(at), main.add(out), limit - at);
                out += limit - at;
                at = limit;
                count += 1;
                break;
            }
            store(main.add(out), load::<[u8; MAX_HEAD]>(text.add(at)));
            if flow.matters(shape) {
                crate::base::cold();
                // The start of a function is the best place for a cut: few jumps lead across it.
                if count > CHUNK_TOKENS * 3 / 4 && flow.function_starts(shape) {
                    break;
                }
                let here = address.wrapping_add(at as u32);
                flow.step(&mut map.after, &mut map.after_count, &mut self.functions, shape, count, here);
                if shape >> 5 == shape::PADS {
                    while at + length < limit && *text.add(at + length) == 0xcc && length < PadField::MAX_RUN as usize {
                        length += 1;
                    }
                    let before = if count != 0 { *text.add(last) } else { 0 };
                    let models = &mut *self.models;
                    models.pads.code(&mut pads, &mut models.tables.pads, here, before, length as u32);
                }
            }
            out += head;
            notes.add(count, head, out, at + head, shape);
            last = at;
            at += length;
            count += 1;
        }
        map.start[count] = at as u16;
        notes.close(map, count);
        self.sinks[PADS].close(pads);
        out
    }

    /// Writes the heads of `size` bytes of code to `main + offset`, where there must be room for as many bytes and
    /// `MAX_HEAD` more. Returns how many it wrote.
    pub unsafe fn write(
        &mut self, mut text: *const u8, mut size: usize, mut address: u32, wide: bool, main: *mut u8, offset: usize,
    ) -> usize {
        self.models.prepare_code();
        if core::mem::replace(&mut self.fresh, false) {
            self.origin = address;
        }
        let mut out = offset;
        while size != 0 {
            let first_function = self.functions.len();
            let main_size = if wide {
                self.split::<true>(text, size, address, main.add(out))
            } else {
                self.split::<false>(text, size, address, main.add(out))
            };
            let map = &*self.map;
            let text_size = map.start[map.count];
            self.chunks.add(ChunkSize { main: main_size as u16, text: text_size });

            let heads = self.copy.get(main.add(out), out, main_size);
            let chunk = map.chunk(heads, text.cast_mut(), address);
            let mut collect =
                Collect { calls: &mut self.calls, data: &mut self.data, text, address, start: &map.start };
            run_models(&mut self.sinks, &mut self.models, &chunk, map, &self.functions, first_function, &mut collect);
            out += main_size;
            text = text.add(text_size as usize);
            address = address.wrapping_add(text_size as u32);
            size -= text_size as usize;
        }
        out - offset
    }
    pub unsafe fn write_table(&mut self, kind: Kind, data: *const u8, size: usize) {
        self.models.run_table(&mut self.sinks[TABLES], kind, data.cast_mut(), size); // only read
    }

    /// The next code has nothing to do with the last.
    pub fn end_image(&mut self) {
        let functions = &self.functions[..];
        let origin = self.origin;
        let name = |address: u32| -> Target {
            let i = functions.partition_point(|&f| f < address);
            if i < functions.len() && functions[i] == address {
                return FUNCTION_TARGET | i as u32;
            }
            let plain = address.wrapping_sub(origin).wrapping_add(PLAIN_BIAS);
            if plain & FUNCTION_TARGET != 0 { RAW_TARGET } else { plain }
        };
        let models = &mut *self.models;
        resolve(&mut self.calls, &mut models.calls, &mut models.tables.calls, &mut self.sinks[CALLS], name);
        resolve(&mut self.data, &mut models.data, &mut models.tables.data, &mut self.sinks[DATA], name);
        self.functions.clear();
        self.fresh = true;
    }
}
/// Codes the addresses that a list has, and empties it.
fn resolve<const GROUPS: usize>(
    sites: &mut PendingList, field: &mut AddressField<GROUPS>, tables: &mut AddressTables<GROUPS>,
    sink: &mut SymbolSink, name: impl Fn(u32) -> Target,
) {
    let all: &[Pending] =
        if sites.size == 0 { &[] } else { unsafe { core::slice::from_raw_parts(sites.items.ptr(), sites.size) } };
    for some in all.chunks(1024) {
        let mut io = sink.open(1024 * (AddressField::<GROUPS>::SYMBOLS + 4));
        for p in some {
            if field.code(&mut io, tables, &p.site, name(p.target)) == RAW_TARGET {
                for shift in [24, 16, 8, 0] {
                    io.raw(p.target >> shift & 0xff, 8);
                }
            }
        }
        sink.close(io);
    }
    sites.size = 0;
}

// ------------------------------------------------------------------------------------------------------------------
// Decoder
// ------------------------------------------------------------------------------------------------------------------

/// A field that holds a function number until all functions of the image are known.
#[derive(Clone, Copy)]
struct Fixup {
    place: *mut u8,
    /// Address of the next instruction.
    end: u32,
}
/// Decodes addresses and writes them to the code.
struct Restore<'a> {
    fixups: &'a mut Vec<Fixup>,
    text: *mut u8,
    address: u32,
    origin: u32,
    start: &'a [u16; CHUNK_TOKENS + 1],
}
impl Addresses<SymbolSource> for Restore<'_> {
    #[inline(always)]
    unsafe fn handle<const GROUPS: usize>(
        &mut self, _: usize, port: &mut SymbolSource, field: &mut AddressField<GROUPS>,
        tables: &mut AddressTables<GROUPS>, r: &Ref, site: Site,
    ) {
        let mut io = port.open(0);
        let place = self.text.add(r.text as usize);
        let end = self.address.wrapping_add(self.start[r.token as usize + 1] as u32);
        let target = field.code(&mut io, tables, &site, 0);
        if target == RAW_TARGET {
            let raw = (0..4).fold(0, |raw, _| raw << 8 | io.raw(0, 8));
            store(place, raw.wrapping_sub(end));
        } else if target & FUNCTION_TARGET != 0 {
            store(place, target & !FUNCTION_TARGET);
            self.fixups.add(Fixup { place, end });
        } else {
            store(place, target.wrapping_sub(PLAIN_BIAS).wrapping_add(self.origin).wrapping_sub(end));
        }
        port.close(io);
    }
}

pub struct CodeReader {
    models: Box<Models>,
    tokens: Box<TokenMap>,
    map: Box<ChunkMap>,
    sources: [SymbolSource; STREAMS],
    functions: Functions,
    fixups: Vec<Fixup>,
    copy: HeadCopy,
    origin: u32,
    fresh: bool,
}
// Its pointers are only used while a block is decoded.
unsafe impl Send for CodeReader {}

impl CodeReader {
    pub fn new() -> Self {
        Self {
            models: unsafe { zeroed() },
            tokens: unsafe { zeroed() },
            map: unsafe { zeroed() },
            sources: [SymbolSource::new(); STREAMS],
            functions: Vec::new(),
            fixups: Vec::new(),
            copy: HeadCopy { bytes: Vec::new() },
            origin: 0,
            fresh: true,
        }
    }
    pub fn streams(&mut self) -> &mut [SymbolSource; STREAMS] {
        &mut self.sources
    }
    /// A new block. The streams must have been started.
    pub fn begin(&mut self) {
        self.models.reset();
        self.functions.clear();
        self.fixups.clear();
        self.fresh = true;
    }

    /// Puts the heads of a chunk in their places and fills the map. Mirrors `CodeWriter::split()`.
    unsafe fn join<const WIDE: bool>(&mut self, main: *const u8, text: *mut u8, size: ChunkSize, address: u32) -> bool {
        let mut notes = Notes::new(&mut self.map);
        let map = &mut *self.map;
        map.after_count = 0;
        let mut flow = Flow { state: PADDED };
        let mut pads = self.sources[PADS].open(0);
        let (main_size, limit) = (size.main as usize, size.text as usize);
        let (mut at, mut count, mut r#in, mut mapped, mut map_end, mut last, mut last_at) = (0, 0, 0, 0, 0, 0, 0);
        while at < limit {
            if r#in >= map_end {
                if r#in >= main_size {
                    return false;
                }
                mapped = r#in;
                map_end = (mapped + MAP_SIZE).min(main_size);
                self.tokens.build::<WIDE>(main.add(mapped), map_end - mapped, mapped != 0);
            }
            if count == CHUNK_TOKENS {
                crate::base::cold();
                return false;
            }
            let mut head = self.tokens.head(r#in - mapped) as usize;
            let mut shape = self.tokens.shape(r#in - mapped);
            if head == 0 {
                crate::base::cold();
                let t = scan::<WIDE>(main.add(r#in), r#in - last == 1 && *main.add(last) == 0x66);
                head = t.head() as usize;
                shape = shape::of(t);
            }
            *map.start.get_unchecked_mut(count) = at as u16;
            let mut length = head + shape::TOKENS.get_unchecked(shape as usize).size() as usize;
            if length > limit - at {
                crate::base::cold();
                if main_size - r#in != limit - at {
                    return false;
                }
                core::ptr::copy_nonoverlapping(main.add(r#in), text.add(at), limit - at);
                r#in = main_size;
                at = limit;
                count += 1;
                break;
            }
            store(text.add(at), load::<[u8; MAX_HEAD]>(main.add(r#in)));
            if flow.matters(shape) {
                crate::base::cold();
                let here = address.wrapping_add(at as u32);
                flow.step(&mut map.after, &mut map.after_count, &mut self.functions, shape, count, here);
                if shape >> 5 == shape::PADS {
                    let before = if count != 0 { *text.add(last_at) } else { 0 };
                    let models = &mut *self.models;
                    length = models.pads.code(&mut pads, &mut models.tables.pads, here, before, 0) as usize;
                    if length == 0 || length > limit - at {
                        return false;
                    }
                    core::ptr::write_bytes(text.add(at), 0xcc, length);
                }
            }
            last = r#in;
            last_at = at;
            r#in += head;
            notes.add(count, head, r#in, at + head, shape);
            at += length;
            count += 1;
        }
        map.start[count] = at as u16;
        notes.close(map, count);
        self.sources[PADS].close(pads);
        r#in == main_size
    }

    /// Rebuilds one chunk whose heads are at `main`, `offset` bytes into the main stream. Returns false when the data
    /// is damaged.
    #[must_use]
    pub unsafe fn read(
        &mut self, main: *const u8, offset: usize, text: *mut u8, size: ChunkSize, address: u32, wide: bool,
    ) -> bool {
        self.models.prepare_code();
        if core::mem::replace(&mut self.fresh, false) {
            self.origin = address;
        }
        let first_function = self.functions.len();
        let heads = self.copy.get(main, offset, size.main as usize);
        let good = if wide {
            self.join::<true>(heads, text, size, address)
        } else {
            self.join::<false>(heads, text, size, address)
        };
        if !good {
            return false;
        }
        let map = &*self.map;
        let chunk = map.chunk(heads, text, address);
        let mut restore = Restore { fixups: &mut self.fixups, text, address, origin: self.origin, start: &map.start };
        run_models(&mut self.sources, &mut self.models, &chunk, map, &self.functions, first_function, &mut restore);
        true
    }
    #[must_use]
    pub unsafe fn end_image(&mut self) -> bool {
        for f in &self.fixups {
            let number = load::<u32>(f.place) as usize;
            let Some(&function) = self.functions.get(number) else { return false };
            store(f.place, function.wrapping_sub(f.end));
        }
        self.fixups.clear();
        self.functions.clear();
        self.fresh = true;
        true
    }
    pub unsafe fn read_table(&mut self, kind: Kind, data: *mut u8, size: usize) {
        self.models.run_table(&mut self.sources[TABLES], kind, data, size);
    }
}
