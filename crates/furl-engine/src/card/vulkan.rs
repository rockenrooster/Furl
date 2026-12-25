//! Undoes block sorts with Vulkan.
//!
//! What the card does with a block (`unsort.comp`):
//!
//! 1. count   how often every character occurs in each tile of 4 KB, and add that up: this tells the first row of every character for each tile
//! 2. enter   the next row and the character of every row, as in `bwt::inverse`
//! 3. jump    from that a table of the row and the characters four steps on. Every row reads three times at random, but none waits for another one
//! 4. walk    along the chains, one for each starting point in the archive. A step waits a third of a microsecond for the memory, so a quarter of the
//!    steps takes a quarter of the time. Meanwhile other blocks go through the same
//!
//! On a Radeon RX 9070 XT that takes 0.2, 0.2, 0.7 and 5.5 ms for 16 MB, and 0.8 ms for each of the copies there and back. With eight blocks side by side
//! it does more than 2 GB in a second. More starting points would make the walk shorter, but take up space in every archive.
use core::ffi::{CStr, c_char};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use ash::vk;
use windows_sys::Win32::System::Environment::{GetEnvironmentVariableW, SetEnvironmentVariableW};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::core::w;

use super::Helper;
use crate::base::pool::lock;
use crate::base::{Buffer, trace};
use crate::codec::bwt::{self, MAX_BLOCK, MAX_LANES, piece_size};

const PLACES: usize = 8;
/// With fewer it is hardly any help.
const LEAST_PLACES: u64 = 4;
const TILE: u32 = 4096;
/// Longer than that nobody waits. Windows itself gives up on a card after two seconds.
const PATIENCE: Duration = Duration::from_secs(3);
/// A card that takes longer for a block would not only be no help, but keep the screen waiting.
const TOO_SLOW: f64 = 0.1; // seconds

// Sizes of the buffers, in the order of their numbers in the shader; then those that the processor sees.
const TILES: u64 = MAX_BLOCK as u64 / TILE as u64;
const SIZES: [u64; 6] = [
    MAX_BLOCK as u64,
    (TILES + 1) * 1024,
    MAX_BLOCK as u64 * 4,
    MAX_BLOCK as u64 * 8,
    MAX_LANES as u64 * 8,
    MAX_BLOCK as u64 + 64, // a word more, and nobody minds who reads a little past the end
];
const SORTED: usize = 0;
const CHAINS: usize = 4;
const TEXT: usize = 5;
const ON_THE_CARD: u64 = SIZES[0] + SIZES[1] + SIZES[2] + SIZES[3] + SIZES[5];

struct Memory {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    /// Where the processor sees it, if it does.
    at: *mut u8,
}
struct Place {
    buffers: [Memory; 6],
    up: Memory,
    down: Memory,
    set: vk::DescriptorSet,
    commands: vk::CommandBuffer,
    pool: vk::CommandPool,
    done: vk::Fence,
    /// Of the block that is there: symbols and chains.
    now: Mutex<(usize, usize)>,
}

pub struct Card {
    instance: ash::Instance,
    device: ash::Device,
    kinds: vk::PhysicalDeviceMemoryProperties,
    family: u32,
    queues: Vec<Mutex<vk::Queue>>,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    stages: Vec<vk::Pipeline>,
    sets: vk::DescriptorPool,
    /// When the card has begun and ended the work of every place, in units of so many seconds.
    clock: vk::QueryPool,
    tick: f64,
    /// Tiles that one workgroup enters.
    together: u32,
    most: usize,
    places: [OnceLock<Place>; PLACES],
    made: AtomicUsize,
    free: Mutex<Vec<usize>>,
    /// It gets nothing more to do ...
    resting: AtomicBool,
    /// ... and may still be at something, for ever.
    lost: AtomicBool,
}
// the mapped memory of a place belongs to whoever has taken it
unsafe impl Send for Card {}
unsafe impl Sync for Card {}

/// None if there is no card that is up to it. Tries it with a small block first.
pub fn open() -> Option<Box<dyn Helper>> {
    let card = {
        let _span = trace::span("(open card)");
        Card::open(None)?
    };
    let _span = trace::span("(try card)");
    (card.grow() && card.is_right()).then(|| Box::new(card) as _)
}

unsafe fn load() -> Option<ash::Entry> {
    let module = LoadLibraryExW(w!("vulkan-1.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
    if module.is_null() {
        return None;
    }
    let f = GetProcAddress(module, c"vkGetInstanceProcAddr".as_ptr().cast())?;
    type Get = unsafe extern "system" fn(vk::Instance, *const c_char) -> vk::PFN_vkVoidFunction;
    let get_instance_proc_addr = core::mem::transmute::<unsafe extern "system" fn() -> isize, Get>(f);
    Some(ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr }))
}

impl Card {
    /// `size`: of the subgroups, 64 or 32. Tests want to see both.
    pub fn open(size: Option<u32>) -> Option<Self> {
        unsafe { Self::open_with(size) }
    }
    unsafe fn open_with(size: Option<u32>) -> Option<Self> {
        let entry = load()?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        // Overlays and the like of other programs want to be loaded with everything that uses Vulkan. They have no business here.
        let setting = w!("VK_LOADER_LAYERS_DISABLE");
        let free = GetEnvironmentVariableW(setting, null_mut(), 0) == 0;
        if free {
            SetEnvironmentVariableW(setting, w!("~implicit~"));
        }
        let instance = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None);
        if free {
            SetEnvironmentVariableW(setting, null());
        }
        let instance = instance.ok()?;
        let card = Self::with(&instance, size);
        if card.is_none() {
            instance.destroy_instance(None);
        }
        card
    }
    unsafe fn with(instance: &ash::Instance, wanted: Option<u32>) -> Option<Self> {
        // A processor's own graphics share its memory, which is what everybody waits for.
        let fits = |d: &vk::PhysicalDevice| {
            let p = instance.get_physical_device_properties(*d);
            p.device_type == vk::PhysicalDeviceType::DISCRETE_GPU && p.api_version >= vk::API_VERSION_1_3
        };
        let physical = instance.enumerate_physical_devices().ok()?.into_iter().find(fits)?;
        let (mut p11, mut p13) =
            (vk::PhysicalDeviceVulkan11Properties::default(), vk::PhysicalDeviceVulkan13Properties::default());
        let mut all = vk::PhysicalDeviceProperties2::default().push_next(&mut p11).push_next(&mut p13);
        instance.get_physical_device_properties2(physical, &mut all);
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut f13);
        instance.get_physical_device_features2(physical, &mut features);
        let robust = features.features.robust_buffer_access;
        let tick = instance.get_physical_device_properties(physical).limits.timestamp_period;
        let sizes = p13.min_subgroup_size..=p13.max_subgroup_size;
        let size = [64, 32].into_iter().find(|s| sizes.contains(s) && wanted.is_none_or(|w| w == *s))?;
        let votes = p11.subgroup_supported_operations.contains(vk::SubgroupFeatureFlags::BALLOT)
            && p13.required_subgroup_size_stages.contains(vk::ShaderStageFlags::COMPUTE);
        if !votes || f13.subgroup_size_control == 0 || f13.compute_full_subgroups == 0 {
            return None;
        }
        let kinds = instance.get_physical_device_memory_properties(physical);
        let heaps = &kinds.memory_heaps[..kinds.memory_heap_count as usize];
        let own = heaps.iter().filter(|h| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)).map(|h| h.size).max()?;
        let most = own / 3 / ON_THE_CARD;
        if most < LEAST_PLACES {
            return None;
        }

        // the one that has nothing to do with the screen, if there is one
        let families = instance.get_physical_device_queue_family_properties(physical);
        let family = (0..families.len())
            .filter(|&i| families[i].queue_flags.contains(vk::QueueFlags::COMPUTE))
            .filter(|&i| families[i].timestamp_valid_bits != 0)
            .min_by_key(|&i| families[i].queue_flags.contains(vk::QueueFlags::GRAPHICS))?;
        let count = families[family].queue_count.min(PLACES as u32);
        let family = family as u32;
        let equal = [1.0; PLACES];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&equal[..count as usize])];
        let mut f13 =
            vk::PhysicalDeviceVulkan13Features::default().subgroup_size_control(true).compute_full_subgroups(true);
        let plain = vk::PhysicalDeviceFeatures { robust_buffer_access: robust, ..Default::default() };
        let info =
            vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_features(&plain).push_next(&mut f13);
        let device = instance.create_device(physical, &info, None).ok()?;
        let mut card = Self {
            instance: instance.clone(),
            queues: (0..count).map(|i| Mutex::new(device.get_device_queue(family, i))).collect(),
            device,
            kinds,
            family,
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            stages: Vec::new(),
            sets: vk::DescriptorPool::null(),
            clock: vk::QueryPool::null(),
            tick: f64::from(tick) * 1e-9,
            together: 64 / size,
            most: most.min(PLACES as u64) as usize,
            places: Default::default(),
            made: AtomicUsize::new(0),
            free: Mutex::default(),
            resting: AtomicBool::new(false),
            lost: AtomicBool::new(false),
        };
        // from here on `drop` tidies up
        card.prepare(size).ok()?;
        Some(card)
    }
    unsafe fn prepare(&mut self, size: u32) -> Result<(), vk::Result> {
        let device = &self.device;
        let kind = vk::DescriptorType::STORAGE_BUFFER;
        let binding = |i: usize| {
            let b = vk::DescriptorSetLayoutBinding::default().binding(i as u32).descriptor_type(kind);
            b.descriptor_count(1).stage_flags(vk::ShaderStageFlags::COMPUTE)
        };
        let bindings: [_; SIZES.len()] = core::array::from_fn(binding);
        let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        self.set_layout = device.create_descriptor_set_layout(&info, None)?;
        let push = [vk::PushConstantRange {
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            offset: 0,
            size: size_of::<Push>() as u32,
        }];
        let layouts = [self.set_layout];
        let info = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&push);
        self.layout = device.create_pipeline_layout(&info, None)?;
        let room = [vk::DescriptorPoolSize { ty: kind, descriptor_count: (SIZES.len() * PLACES) as u32 }];
        let info = vk::DescriptorPoolCreateInfo::default().max_sets(PLACES as u32).pool_sizes(&room);
        self.sets = device.create_descriptor_pool(&info, None)?;
        let info = vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP);
        self.clock = device.create_query_pool(&info.query_count(2 * PLACES as u32), None)?;

        let code: Vec<u32> =
            include_bytes!("unsort.spv").as_chunks().0.iter().map(|x| u32::from_le_bytes(*x)).collect();
        let module = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
        let mut result = Ok(());
        for stage in 0..6u32 {
            let (number, map) =
                (stage.to_le_bytes(), [vk::SpecializationMapEntry { constant_id: 0, offset: 0, size: 4 }]);
            let special = vk::SpecializationInfo::default().map_entries(&map).data(&number);
            let mut size =
                vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(size);
            const MAIN: &CStr = c"main";
            let shader = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(module)
                .name(MAIN)
                .specialization_info(&special)
                .flags(vk::PipelineShaderStageCreateFlags::REQUIRE_FULL_SUBGROUPS)
                .push_next(&mut size);
            let info = [vk::ComputePipelineCreateInfo::default().stage(shader).layout(self.layout)];
            match device.create_compute_pipelines(vk::PipelineCache::null(), &info, None) {
                Ok(made) => self.stages.extend(made),
                Err((_, e)) => result = Err(e),
            }
        }
        device.destroy_shader_module(module, None);
        result
    }

    /// `not`: what the memory had better not be.
    unsafe fn memory(&self, size: u64, must: vk::MemoryPropertyFlags, not: vk::MemoryPropertyFlags) -> Option<Memory> {
        use vk::BufferUsageFlags as Use;
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(Use::STORAGE_BUFFER | Use::TRANSFER_SRC | Use::TRANSFER_DST);
        let buffer = self.device.create_buffer(&info, None).ok()?;
        let needs = self.device.get_buffer_memory_requirements(buffer);
        let kind = |i: u32| self.kinds.memory_types[i as usize].property_flags;
        let all = (0..self.kinds.memory_type_count)
            .filter(|&i| needs.memory_type_bits >> i & 1 != 0 && kind(i).contains(must));
        let place = |i: u32| {
            let info = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(i);
            let memory = self.device.allocate_memory(&info, None).ok()?;
            let mut at = null_mut();
            let mut good = self.device.bind_buffer_memory(buffer, memory, 0).is_ok();
            if good && must.contains(vk::MemoryPropertyFlags::HOST_VISIBLE) {
                let whole = vk::WHOLE_SIZE;
                let there = self.device.map_memory(memory, 0, whole, vk::MemoryMapFlags::empty());
                (at, good) = (there.map_or(null_mut(), |p| p.cast()), there.is_ok());
            }
            if !good {
                self.device.free_memory(memory, None);
            }
            good.then_some(Memory { buffer, memory, at })
        };
        let made = all.min_by_key(|&i| kind(i).intersects(not)).and_then(place);
        if made.is_none() {
            self.device.destroy_buffer(buffer, None);
        }
        made
    }
    unsafe fn free_memory(&self, m: &Memory) {
        self.device.destroy_buffer(m.buffer, None);
        self.device.free_memory(m.memory, None);
    }
    unsafe fn make_place(&self) -> Option<Place> {
        use vk::MemoryPropertyFlags as Kind;
        let seen = Kind::HOST_VISIBLE | Kind::HOST_COHERENT;
        // the processor writes to the first one from front to back, and reads the last one
        let host = [(SIZES[SORTED], seen, Kind::HOST_CACHED | Kind::DEVICE_LOCAL)];
        let back = (SIZES[TEXT], seen | Kind::HOST_CACHED, Kind::DEVICE_LOCAL);
        let own = SIZES.iter().enumerate().map(|(i, &size)| match i {
            CHAINS => (size, seen | Kind::HOST_CACHED, Kind::DEVICE_LOCAL),
            _ => (size, Kind::DEVICE_LOCAL, Kind::HOST_VISIBLE),
        });
        let mut all = Vec::new();
        for (size, must, not) in own.chain(host).chain([back]) {
            match self.memory(size, must, not) {
                Some(m) => all.push(m),
                None => {
                    all.iter().for_each(|m| self.free_memory(m));
                    return None;
                }
            }
        }
        let (down, up) = (all.pop().unwrap(), all.pop().unwrap());
        let Ok(buffers) = <[Memory; SIZES.len()]>::try_from(all) else { unreachable!("as many as there are sizes") };
        let device = &self.device;
        // What is made here goes with its pool, and that and the fence with the card.
        let rest = || -> Result<_, vk::Result> {
            let layouts = [self.set_layout];
            let info = vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.sets).set_layouts(&layouts);
            let set = device.allocate_descriptor_sets(&info)?[0];
            let info = vk::CommandPoolCreateInfo::default().queue_family_index(self.family);
            let pool = device.create_command_pool(&info, None)?;
            let info = vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1);
            let more = device
                .allocate_command_buffers(&info)
                .and_then(|c| Ok((c[0], device.create_fence(&vk::FenceCreateInfo::default(), None)?)));
            if more.is_err() {
                device.destroy_command_pool(pool, None);
            }
            let (commands, done) = more?;
            Ok((set, pool, commands, done))
        };
        let Ok((set, pool, commands, done)) = rest() else {
            buffers.iter().chain([&up, &down]).for_each(|m| self.free_memory(m));
            return None;
        };
        for (i, m) in buffers.iter().enumerate() {
            let whole = [vk::DescriptorBufferInfo { buffer: m.buffer, offset: 0, range: vk::WHOLE_SIZE }];
            let write = vk::WriteDescriptorSet::default().dst_set(set).dst_binding(i as u32);
            let write = write.descriptor_type(vk::DescriptorType::STORAGE_BUFFER).buffer_info(&whole);
            device.update_descriptor_sets(&[write], &[]);
        }
        Some(Place { buffers, up, down, set, commands, pool, done, now: Mutex::default() })
    }

    unsafe fn record(&self, place: usize, p: &Place, n: u32, starts: &[u32]) -> Result<(), vk::Result> {
        let (device, c, watch) = (&self.device, p.commands, 2 * place as u32);
        let piece = piece_size(n as usize, starts.len()) as u32;
        let (tiles, chains) = (n.div_ceil(TILE), n.div_ceil(piece));
        device.reset_command_pool(p.pool, vk::CommandPoolResetFlags::empty())?;
        let once = vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT;
        device.begin_command_buffer(c, &vk::CommandBufferBeginInfo::default().flags(once))?;
        // everything before is done, and what it has written can be seen
        use vk::{AccessFlags as Access, PipelineStageFlags as Stage};
        let then = |from: Stage, to: Stage, read: Access| {
            let written = vk::MemoryBarrier::default()
                .src_access_mask(Access::SHADER_WRITE | Access::TRANSFER_WRITE)
                .dst_access_mask(read);
            device.cmd_pipeline_barrier(c, from, to, vk::DependencyFlags::empty(), &[written], &[], &[]);
        };
        let shader = Access::SHADER_READ | Access::SHADER_WRITE;
        let copy = |from: &Memory, to: &Memory, size: u64| {
            device.cmd_copy_buffer(c, from.buffer, to.buffer, &[vk::BufferCopy { src_offset: 0, dst_offset: 0, size }]);
        };
        device.cmd_reset_query_pool(c, self.clock, watch, 2);
        device.cmd_write_timestamp(c, Stage::TOP_OF_PIPE, self.clock, watch);
        copy(&p.up, &p.buffers[SORTED], u64::from(n).next_multiple_of(4));
        then(Stage::TRANSFER, Stage::COMPUTE_SHADER, shader);
        device.cmd_bind_descriptor_sets(c, vk::PipelineBindPoint::COMPUTE, self.layout, 0, &[p.set], &[]);
        // groups, and how many tiles or rows one of them does
        let work = [
            (tiles, 1),
            (256, 0),
            (1, 0),
            (tiles.div_ceil(self.together), self.together),
            (n.div_ceil(64), 64),
            (chains.div_ceil(64), 0),
        ];
        for (&stage, (groups, each)) in self.stages.iter().zip(work) {
            device.cmd_bind_pipeline(c, vk::PipelineBindPoint::COMPUTE, stage);
            const MOST: u32 = 65535; // that a card has to take at once
            for first in (0..groups).step_by(MOST as usize) {
                let push = Push { n, text_row: starts[0] - 1, tiles, chains, piece, first: first * each };
                let bytes = core::slice::from_raw_parts((&raw const push).cast::<u8>(), size_of::<Push>());
                device.cmd_push_constants(c, self.layout, vk::ShaderStageFlags::COMPUTE, 0, bytes);
                device.cmd_dispatch(c, MOST.min(groups - first), 1, 1);
            }
            then(Stage::COMPUTE_SHADER, Stage::COMPUTE_SHADER, shader);
        }
        then(Stage::COMPUTE_SHADER, Stage::TRANSFER, Access::TRANSFER_READ);
        copy(&p.buffers[TEXT], &p.down, u64::from(n).next_multiple_of(4));
        then(Stage::COMPUTE_SHADER | Stage::TRANSFER, Stage::HOST, Access::HOST_READ);
        device.cmd_write_timestamp(c, Stage::BOTTOM_OF_PIPE, self.clock, watch + 1);
        device.end_command_buffer(c)
    }

    /// Whether it does the right thing: a text of many tiles and one that ends within a word.
    fn is_right(&self) -> bool {
        let words: Vec<u8> = (0..20_000u32).flat_map(|i| (i.wrapping_mul(i) % 7919).to_string().into_bytes()).collect();
        [words.len(), 4097].into_iter().all(|n| {
            let mut text = Buffer::copy_of(&words[..n]);
            text.clear_slack();
            let (mut sorted, mut starts) = (Buffer::<u8>::with_size(n), [0; 70]);
            unsafe { bwt::forward(text.ptr(), n, sorted.mut_ptr(), &mut starts, &mut bwt::Workspace::default()) };
            undo(self, &sorted, &starts).is_some_and(|back| back[..] == text[..])
        })
    }
}
#[repr(C)]
struct Push {
    n: u32,
    text_row: u32,
    tiles: u32,
    chains: u32,
    piece: u32,
    first: u32,
}

/// One block, for tests and to see whether the card is all right.
pub fn undo(card: &Card, sorted: &[u8], starts: &[u32]) -> Option<Vec<u8>> {
    let place = card.take()?;
    if !card.begin(place, sorted, starts) || !card.finish(place) {
        return None;
    }
    let chains = sorted.len().div_ceil(piece_size(sorted.len(), starts.len()));
    let right = (1..chains).all(|k| card.end(place, k - 1) + 1 == starts[k]);
    let text = card.text(place).to_vec();
    card.give_back(place);
    right.then_some(text)
}

impl Helper for Card {
    fn grow(&self) -> bool {
        // only one thread does that
        let k = self.made.load(Ordering::Relaxed);
        if k >= self.most || self.resting.load(Ordering::Relaxed) {
            return false;
        }
        let Some(place) = (unsafe { self.make_place() }) else { return false };
        _ = self.places[k].set(place);
        self.made.store(k + 1, Ordering::Release);
        lock(&self.free).push(k);
        true
    }
    fn has_room(&self) -> bool {
        !self.resting.load(Ordering::Relaxed) && !lock(&self.free).is_empty()
    }
    fn take(&self) -> Option<usize> {
        if self.resting.load(Ordering::Relaxed) { None } else { lock(&self.free).pop() }
    }
    fn begin(&self, place: usize, sorted: &[u8], starts: &[u32]) -> bool {
        let n = sorted.len();
        assert!((1..=MAX_BLOCK).contains(&n) && (1..=MAX_LANES).contains(&starts.len()));
        let p = self.places[place].get().unwrap();
        *lock(&p.now) = (n, n.div_ceil(piece_size(n, starts.len())));
        unsafe {
            core::ptr::copy_nonoverlapping(sorted.as_ptr(), p.up.at, n);
            for (i, start) in starts.iter().enumerate() {
                p.buffers[CHAINS].at.cast::<u32>().add(i).write(start.wrapping_sub(1));
            }
            let go = || {
                self.record(place, p, n as u32, starts)?;
                self.device.reset_fences(&[p.done])?;
                let commands = [p.commands];
                let info = [vk::SubmitInfo::default().command_buffers(&commands)];
                self.device.queue_submit(*lock(&self.queues[place % self.queues.len()]), &info, p.done)
            };
            go().is_ok()
        }
    }
    fn finish(&self, place: usize) -> bool {
        let p = self.places[place].get().unwrap();
        let good = unsafe { self.device.wait_for_fences(&[p.done], true, PATIENCE.as_nanos() as u64) }.is_ok();
        if !good {
            self.lost.store(true, Ordering::Relaxed);
        }
        let took = || unsafe {
            let (mut times, what) = ([0u64; 2], vk::QueryResultFlags::TYPE_64);
            let known = self.device.get_query_pool_results(self.clock, 2 * place as u32, &mut times, what);
            if known.is_ok() { times[1].wrapping_sub(times[0]) as f64 * self.tick } else { 0.0 }
        };
        if !good || took() > TOO_SLOW {
            self.resting.store(true, Ordering::Relaxed);
        }
        good
    }
    fn text(&self, place: usize) -> &[u8] {
        let p = self.places[place].get().unwrap();
        let (n, _) = *lock(&p.now);
        unsafe { core::slice::from_raw_parts(p.down.at, n) }
    }
    fn end(&self, place: usize, chain: usize) -> u32 {
        let p = self.places[place].get().unwrap();
        let (_, chains) = *lock(&p.now);
        assert!(chain < chains);
        unsafe { p.buffers[CHAINS].at.cast::<u32>().add(chains + chain).read() }
    }
    fn give_back(&self, place: usize) {
        lock(&self.free).push(place);
    }
    fn fail(&self) {
        self.resting.store(true, Ordering::Relaxed);
    }
}
impl Drop for Card {
    fn drop(&mut self) {
        let _span = trace::span("(close card)");
        let device = &self.device;
        unsafe {
            // Whoever does not know what the card is doing leaves everything as it is: the system tidies up when the program ends.
            if self.lost.load(Ordering::Relaxed) || device.device_wait_idle().is_err() {
                return;
            }
            for p in self.places.iter().filter_map(OnceLock::get) {
                p.buffers.iter().chain([&p.up, &p.down]).for_each(|m| self.free_memory(m));
                device.destroy_command_pool(p.pool, None);
                device.destroy_fence(p.done, None);
            }
            self.stages.iter().for_each(|s| device.destroy_pipeline(*s, None));
            device.destroy_descriptor_pool(self.sets, None);
            device.destroy_query_pool(self.clock, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
            device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
