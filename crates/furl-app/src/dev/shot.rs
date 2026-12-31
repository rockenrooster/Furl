//! ```text
//! FurlApp.exe --shot <scene|start of scenes|all> <out.png|folder> [--theme dark|light|contrast] [--compact] [--language zh-CN] [--scale 1.5]
//! `--cut` names every text that had no room for all of it.
//!             [--size 1080x720] [--state hover:tag,press:tag,focus:tag,...] [--warp] [--open file.furl]
//!             [--film 30]      so many pictures instead of one, a thirtieth of a second apart, to judge how something moves
//! ```
//! The scene "file" shows the archive given with `--open`, whichever engine is linked. Most others need the fake one.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use furl_engine::*;

use super::pretend_updates::PretendUpdates;
use super::say;
use super::stage::{Setup, Stage};
use crate::base::format;
use crate::base::geom::*;
use crate::base::kinds::Kind;
use crate::base::words::Language;
use crate::core::app::Wishes;
use crate::core::archive_model::simplify;
use crate::core::job::{Existing, JobKind, JobPlan, Work};
use crate::core::scan::ScanTotals;
use crate::core::settings::Recent;
use crate::gfx::app_icon::{draw_app_icon, draw_document_icon};
use crate::gfx::canvas::{Canvas, translation};
use crate::gfx::density;
use crate::gfx::device::{Gfx, Image, render_offscreen};
use crate::gfx::icons::Icon;
use crate::gfx::image::{save_ico, save_png};
use crate::gfx::roll::{Band, Roll, Stripe, Wave, band, bands_of, brand_bands, draw_ribbon};
use crate::gfx::text::{TextEngine, Type};
use crate::gfx::theme::{DARK, LIGHT, Tok};
use crate::shell::explorer::ExplorerWish;
use crate::shell::explorer::pretend::Pretend;
use crate::ui::controls::*;
use crate::ui::host::Host;
use crate::ui::list::List;
use crate::ui::widget::*;
use crate::update::{Stage as Step, Version, VersionNotes};
use crate::views::View;
use crate::views::archive_view::ArchiveView;
use crate::views::create_view::CreateView;
use crate::views::dialogs::{confirm, conflict_dialog, links_dialog, password_dialog};
use crate::views::job_view::JobView;
use crate::views::unfurl_view::UnfurlView;

const DAY: u64 = 864_000_000_000;

// ---- props

const fn stripe(kind: Kind, share: f32) -> Stripe {
    Stripe { kind, share }
}
const PROJECT: [Stripe; 10] = [
    stripe(Kind::Picture, 0.10),
    stripe(Kind::Media, 0.09),
    stripe(Kind::Program, 0.17),
    stripe(Kind::Text, 0.05),
    stripe(Kind::Code, 0.16),
    stripe(Kind::Picture, 0.13),
    stripe(Kind::Other, 0.04),
    stripe(Kind::Code, 0.09),
    stripe(Kind::Media, 0.11),
    stripe(Kind::Text, 0.06),
];
fn mix(all: &[(Kind, f32)]) -> Vec<Stripe> {
    all.iter().map(|&(kind, share)| stripe(kind, share)).collect()
}

fn add_recent(s: &Stage) {
    let now = format::now();
    let mut settings = s.app.settings.borrow_mut();
    let mut item = |path: &str, mb: f64, percent: f64, days: u64, stripes: Vec<Stripe>| {
        let size = (mb * 1_048_576.0) as u64;
        let packed = (size as f64 * (100.0 - percent) / 100.0) as u64;
        settings.recent.push(Recent { path: path.into(), size, packed, opened: now - days * DAY, stripes });
    };
    use Kind::*;
    item("D:\\Backups\\Harbour.furl", 105.6, 87.0, 0, PROJECT.to_vec());
    let norway = "C:\\Users\\Mara\\Pictures\\Norway 2025.furl";
    item(norway, 2410.0, 4.0, 0, mix(&[(Picture, 0.82), (Media, 0.16), (Text, 0.02)]));
    let thesis = "C:\\Users\\Mara\\Documents\\Thesis\\Thesis, final version.furl";
    item(thesis, 48.2, 71.0, 1, mix(&[(Text, 0.6), (Picture, 0.25), (Code, 0.15)]));
    let nightly = "\\\\atlas\\projects\\releases\\2025\\Q4\\engine-nightly-2025-12-18.furl";
    item(nightly, 612.0, 64.0, 3, mix(&[(Program, 0.55), (Code, 0.2), (Other, 0.25)]));
    item("D:\\Music\\Field recordings.furl", 1290.0, 38.0, 5, mix(&[(Media, 0.97), (Text, 0.03)]));
    let papers = "C:\\Users\\Mara\\Downloads\\資料_2025年度.furl";
    item(papers, 17.9, 58.0, 12, mix(&[(Text, 0.7), (Other, 0.3)]));
    let old = "D:\\Backups\\Old\\website.furl";
    item(old, 8.4, 79.0, 61, mix(&[(Code, 0.5), (Picture, 0.4), (Text, 0.1)]));
}

fn open(s: &Stage, path: &str) {
    s.app.open_archive(Path::new(path));
    s.wait_for(|| s.app.ui.modal() || (s.app.model().is_some() && s.app.view_as::<ArchiveView>().is_some()));
    s.advance(1.2);
}
const HARBOUR: &str = "D:\\Backups\\Harbour.furl";
const RAR: &str = "D:\\Backups\\Harbour.rar";
const VERSIONS: &str = "D:\\Backups\\Harbour, all versions.furl";
fn versions(s: &Stage) {
    open(s, VERSIONS);
    s.click("versions");
    s.advance(0.6);
}
fn harbour(s: &Stage) {
    open(s, HARBOUR);
}
fn archive(s: &Stage) -> Rc<ArchiveView> {
    s.app.view_as().expect("an archive is shown")
}
fn row_at(s: &Stage, i: usize, x: f32) -> Point {
    s.app.ui.layout_now();
    let r = archive(s).list().row_rect(i);
    point(r.x + x, r.centre().y)
}
fn row(s: &Stage, i: usize) -> Point {
    row_at(s, i, 60.0)
}

fn totals(mb: u64, files: u32, folders: u32, stripes: &[(Kind, f32)]) -> ScanTotals {
    let mut t = ScanTotals { bytes: mb << 20, files, folders, stripes: mix(stripes), ..Default::default() };
    for &(kind, share) in stripes {
        t.kinds[kind as usize] += (t.bytes as f64 * f64::from(share)) as u64;
    }
    t
}
fn fill_create(s: &Stage) {
    use Kind::*;
    s.app.show_create(Vec::new());
    let view = s.app.view_as::<CreateView>().expect("the view for new archives");
    let add = |name: &str, folder, totals| view.add_ready(format!("D:\\Projects\\Harbour\\{name}"), folder, totals);
    add("assets", true, totals(96, 612, 18, &[(Picture, 0.6), (Media, 0.34), (Text, 0.06)]));
    add("bin", true, totals(38, 24, 3, &[(Program, 1.0)]));
    add("src", true, totals(61, 598, 71, &[(Code, 0.95), (Text, 0.05)]));
    add("docs", true, totals(9, 48, 4, &[(Text, 0.9), (Picture, 0.1)]));
    add("Contract - final (signed).pdf", false, totals(4, 1, 0, &[(Text, 1.0)]));
    add("trailer.mp4", false, totals(4, 1, 0, &[(Media, 1.0)]));
    s.advance(0.8);
}
/// Picks a kind of archive in the menu at the end of the name field, with the keyboard.
fn choose(s: &Stage, letter: &str) {
    s.focus("format");
    s.key(key::SPACE);
    s.type_in(letter);
    s.key(key::ENTER);
    s.advance(0.3);
    s.app.ui.focus(None, false);
    s.advance(0.3);
}
/// The Explorer switches, on a registry that is not the real one.
fn explorer_switches(s: &Stage, open: bool, menu: bool, others: bool) {
    *s.host.registry.borrow_mut() = Some(Box::new(Pretend::default()));
    s.host.set_explorer(ExplorerWish { open, menu, others });
}

/// A new version of Furl is there.
fn offer(s: &Stage, several: bool) {
    let mut news = PretendUpdates::news();
    if several {
        let notes = |version: &str, items: &[&str]| VersionNotes {
            version: Version::parse(version).unwrap(),
            items: items.iter().map(|&i| i.into()).collect(),
        };
        news.latest = Version::parse("9.2.0").unwrap();
        news.notes.insert(
            0,
            notes(
                "9.2.0",
                &[
                    "Archives can be cut into parts of any size, and put together again.",
                    "The roll of an archive can be saved as a picture.",
                    "Searching finds text inside of files.",
                ],
            ),
        );
        news.notes.push(notes(
            "9.0.2",
            &[
                "Dragging files out of a very large archive starts at once.",
                "Names with accents in old ZIP archives are shown correctly.",
                "Fixed: the window came back on the wrong screen.",
            ],
        ));
        news.notes.push(notes("9.0.1", &["Fixed: the level in the settings was not used."]));
    }
    s.updates.tell(news);
    s.advance(0.5);
}
fn open_update(s: &Stage, several: bool) {
    home(s);
    offer(s, several);
    s.click("banner-news");
    s.advance(0.6);
}
/// "Update now" in the banner, and what comes of it.
fn update_now(s: &Stage, stage: Step, progress: f64, message: &str) {
    s.click("banner-update");
    s.updates.stage(stage, progress, message);
    s.advance(0.4);
}

/// Plays a made-up job up to `fraction` of its way.
fn play_for(s: &Stage, kind: JobKind, fraction: f64, length: f64) -> Rc<JobView> {
    let work = Work { kind, archive: HARBOUR.into(), destination: "D:\\Backups\\Harbour".into(), ..Default::default() };
    let plan = JobPlan { work, subject: "Harbour.furl".into(), stripes: PROJECT.to_vec(), ..Default::default() };
    let job = JobView::new(&Rc::downgrade(&s.app), &plan, s.app.is_small());
    s.app.put_view(job.clone());
    let (total, step) = (212u64 << 20, 1.0 / 15.0);
    let mut t = 0.0;
    while t < fraction * length {
        let p: f64 = t / length;
        let wander = 0.018 * (p * 21.0).sin() * (1.0 - p) + 0.008 * (p * 57.0).sin() * (1.0 - p);
        let bytes_done = (total as f64 * (p + wander)) as u64;
        job.news(&Progress {
            phase: if kind == JobKind::Create { Phase::Compressing } else { Phase::Extracting },
            bytes_total: total,
            bytes_done,
            bytes_packed: bytes_done / 5 + 20000,
            files_total: 1284,
            files_done: (1284.0 * p) as u32,
            seconds: t,
            current: "assets/textures/harbour/lighthouse_lantern_room_window_frame_07_albedo.png".into(),
        });
        s.advance(step);
        t += step;
    }
    s.advance(0.3);
    job
}
fn play(s: &Stage, kind: JobKind, fraction: f64) -> Rc<JobView> {
    play_for(s, kind, fraction, 12.0)
}
/// The engine still says something during a pause, and the processors have nothing to do.
fn pause(s: &Stage, job: &JobView) {
    s.click("pause");
    s.host.busy_share.set(0.0);
    for _ in 0..2 {
        s.advance(0.3);
        job.look_at_usage();
    }
    s.advance(0.3);
}
/// As if all processors had worked for 71% of the time.
fn finish(s: &Stage, kind: JobKind, result: Result<Stats>) {
    let before = s.host.load().worked / 32.0;
    let job = play(s, kind, 1.0);
    s.host.has_worked(before + result.as_ref().map_or(0.0, |stats| 0.71 * stats.seconds));
    job.done(&result);
}
fn stats(seconds: f64, skipped: bool) -> Result<Stats> {
    // the Silesia corpus at the default level, so that pictures do not promise too much
    let (bytes_in, bytes_packed, files, folders) = (211_948_032, 45_185_691, 1284, 96);
    let mut stats = Stats { bytes_in, bytes_packed, files, folders, seconds, ..Default::default() };
    for (path, code, os_code) in [
        ("C:\\Users\\Mara\\AppData\\Outlook.pst", Errc::AccessDenied, 32),
        ("D:\\Projects\\Harbour\\cache\\index.lock", Errc::AccessDenied, 5),
        ("D:\\Projects\\Harbour\\Temp\\~WRL2714.tmp", Errc::NotFound, 2),
    ] {
        if skipped {
            let path = PathBuf::from(path);
            let reason = Error { code, path: path.clone(), os_code, ..Default::default() };
            stats.skipped.push(Skipped { path, reason });
        }
    }
    Ok(stats)
}
fn failure(code: Errc, detail: &str, path: &str, os_code: u32) -> Result<Stats> {
    Err(Error { code, detail: detail.into(), path: path.into(), os_code })
}

fn home(s: &Stage) {
    add_recent(s);
    s.app.show_home();
    s.advance(7.0);
}
fn until_modal(s: &Stage) {
    s.wait_for(|| s.app.ui.modal());
    s.advance(0.6);
}
fn home_opening(s: &Stage, path: &str) {
    home(s);
    s.app.open_archive(Path::new(path));
    until_modal(s);
}
fn drag_in(s: &Stage, names: &[&str]) {
    s.app.set_dragging(true, names.iter().map(|n| format!("D:\\x\\{n}").into()).collect());
}
/// The small window of a job from Explorer, as large as it wants to be.
fn small(s: &Stage) {
    s.app.be_small();
    s.resize(s.app.small_size());
}
fn unpacking(s: &Stage, name: &str) {
    // the folder that it would suggest here has the name of whoever makes the picture in it
    let folder = std::path::Path::new("D:\\Downloads").join(name.split('.').next().unwrap());
    s.app.unpack_itself(&std::env::temp_dir().join(name), Wishes { folder: Some(folder), ..Default::default() });
    s.wait_for(|| s.app.view_as::<UnfurlView>().is_some() || s.app.ui.modal());
    s.resize(s.app.small_size());
    s.advance(0.6);
}
fn some_links(n: usize) -> Vec<LinkOutside> {
    let all = [
        ("Old plans", "D:\\Archive\\Plans"),
        ("Fonts", "C:\\Windows\\Fonts"),
        ("Notes for the harbour, second part.txt", "C:\\Users\\Kim\\Documents\\Letters and more\\Private\\Notes.txt"),
    ];
    let link = |(name, to): &(&str, &str)| LinkOutside { path: Path::new("D:\\Projects").join(name), to: to.into() };
    all.iter().cycle().take(n).map(link).collect()
}
fn small_command(s: &Stage, verb: &str, path: &str) {
    s.app.run_command_line(&[verb.into(), path.into()]);
    s.resize(s.app.small_size());
}

/// Every control in every state.
struct ControlsView {
    base: Base,
    cells: RefCell<Vec<Rc<dyn Widget>>>,
}
impl ControlsView {
    fn new() -> Rc<Self> {
        let view = Rc::new_cyclic(|me| Self { base: Base::new(me), cells: RefCell::default() });
        /// The states: at rest, hovered, pressed, focused, off.
        macro_rules! row {
            ($make:expr) => {
                for state in 0..5 {
                    let w = view.add($make);
                    let on = |yes: bool| if yes { 1.0 } else { 0.0 };
                    if state == 4 {
                        w.enable(false);
                    } else {
                        w.pose(on(state == 1 || state == 2), on(state == 2), on(state == 3));
                    }
                    view.cells.borrow_mut().push(w);
                }
            };
        }
        row!(Button::new("Furl files", Icon::Add, Look::Accent));
        row!(Button::new("Open archive", Icon::OpenFile, Look::Plain));
        row!(Button::new("Add", Icon::Add, Look::Ghost));
        row!(Button::new("Delete", Icon::None, Look::Danger));
        row!(Button::new("", Icon::Settings, Look::Ghost));
        row!(Switch::new("Off", ""));
        row!({
            let s = Switch::new("On", "");
            s.set_on(true);
            s
        });
        row!(Checkbox::new("Do this for"));
        row!({
            let c = Checkbox::new("Do this for");
            c.set_on(true);
            c
        });
        row!(Segmented::new("x", &["One", "Two"]));
        row!({
            let s = Slider::new("x", 1, 32);
            s.set(12);
            s
        });
        view
    }
}
impl View for ControlsView {
    fn back(&self) {}
}
impl Widget for ControlsView {
    fn base(&self) -> &Base {
        &self.base
    }
    fn layout(&self) {
        let r = self.rect().inset_by(24.0, 40.0);
        for (i, w) in self.cells.borrow().iter().enumerate() {
            let size = w.measure(150.0);
            let (x, y) = (r.x + (i % 5) as f32 * 206.0, r.y + (i / 5) as f32 * 54.0);
            w.place(rect(x, y, size.w.min(180.0), size.h));
        }
    }
    fn paint(&self, c: &Canvas) {
        let r = self.rect();
        for (i, name) in ["rest", "hover", "pressed", "focus", "off"].into_iter().enumerate() {
            let place = rect(r.x + 24.0 + i as f32 * 206.0, r.y + 6.0, 180.0, 24.0);
            c.text(place, name, Type::Caption, c[Tok::Text2]);
        }
        draw_drag_label(c, rect(r.x + 880.0, r.bottom() - 56.0, 150.0, DRAG_LABEL_HEIGHT), "12 items");
        self.paint_children(c);
    }
}

type Scene = fn(&Stage);
const SCENES: &[(&str, Scene)] = &[
    ("home", home),
    ("home-first-run", |s| {
        s.app.show_home();
        s.advance(7.0);
    }),
    ("home-hover", |s| {
        home(s);
        s.hover("create");
        s.advance(0.3);
    }),
    ("home-row-hover", |s| {
        home(s);
        s.hover_at(point(400.0, s.rect_of("recent").y + 80.0));
        s.advance(0.3);
    }),
    ("home-focus", |s| {
        home(s);
        s.key(key::TAB);
        s.advance(0.3);
    }),
    ("home-row-focus", |s| {
        home(s);
        s.focus("recent");
        s.key(key::DOWN);
        s.advance(0.3);
    }),
    ("home-row-menu", |s| {
        home(s);
        s.right_click_at(point(460.0, s.rect_of("recent").y + 80.0));
        s.advance(0.3);
        s.key(key::DOWN);
        s.advance(0.2);
    }),
    ("home-drag", |s| {
        home(s);
        drag_in(s, &["a.png", "b.cpp", "c.mp3", "d.pdf", "e.exe", "f.jpg", "g.png", "h.hpp"]);
        s.advance(0.8);
    }),
    ("home-drag-archive", |s| {
        home(s);
        drag_in(s, &["Harbour.furl"]);
        s.advance(0.8);
    }),
    ("create", fill_create),
    ("create-empty", |s| {
        s.app.show_create(Vec::new());
        s.advance(0.8);
    }),
    ("create-drag", |s| {
        s.app.show_create(Vec::new());
        s.advance(0.5);
        drag_in(s, &["a.png"]);
        s.advance(0.5);
    }),
    ("create-password", |s| {
        fill_create(s);
        s.click("protect");
        s.advance(0.4);
        s.type_in("Slack water 42");
        s.key(key::TAB);
        s.type_in("Slack wat");
        s.advance(0.4);
    }),
    ("create-mismatch", |s| {
        fill_create(s);
        s.click("protect");
        s.advance(0.4);
        s.type_in("lantern");
        s.key(key::TAB);
        s.type_in("lamtern");
        s.advance(0.4);
    }),
    ("create-formats", |s| {
        fill_create(s);
        s.click("format");
        s.advance(0.3);
    }),
    ("create-formats-keys", |s| {
        fill_create(s);
        choose(s, "z");
        s.focus("format");
        s.key(key::DOWN);
        s.advance(0.3);
        s.key(key::DOWN);
        s.advance(0.2);
    }),
    ("create-format-hover", |s| {
        fill_create(s);
        s.hover("format");
        s.advance(1.2);
    }),
    ("create-format-press", |s| {
        fill_create(s);
        s.press("format");
        s.advance(0.2);
    }),
    ("create-format-focus", |s| {
        fill_create(s);
        s.focus("format");
        s.advance(0.3);
    }),
    ("create-zip-password", |s| {
        fill_create(s);
        choose(s, "z");
        s.click("protect");
        s.advance(0.4);
        s.type_in("Slack water");
        s.key(key::TAB);
        s.type_in("Slack water");
        s.advance(0.4);
    }),
    ("create-7z", |s| {
        fill_create(s);
        choose(s, "7");
    }),
    ("create-tar", |s| {
        fill_create(s);
        s.focus("format");
        s.key(key::SPACE);
        s.key(key::END);
        s.key(key::ENTER);
        s.app.ui.focus(None, false);
        s.advance(0.6);
    }),
    ("create-typed-format", |s| {
        fill_create(s);
        s.focus("name");
        s.type_in("Harbour, 19 December.tar.gz");
        s.advance(0.4);
    }),
    ("create-hover", |s| {
        fill_create(s);
        let r = s.rect_of("level");
        s.hover_at(point(r.x + 60.0, r.y + 20.0));
        s.advance(0.3);
    }),
    ("create-row-hover", |s| {
        fill_create(s);
        let r = s.rect_of("inputs");
        s.hover_at(point(r.right() - 26.0, r.y + 54.0));
        s.advance(0.3);
    }),
    ("archive", harbour),
    ("archive-folder", |s| {
        harbour(s);
        archive(s).browse("assets/audio/effects", true);
        s.advance(0.6);
    }),
    ("archive-deep", |s| {
        harbour(s);
        let deep =
            "tools/asset-pipeline/plugins/texture-compression/vendor/third-party/bc7enc/test-data/expected-output";
        archive(s).browse(deep, true);
        s.advance(0.6);
    }),
    ("archive-names", |s| {
        harbour(s);
        archive(s).browse("localisation", true);
        s.advance(0.6);
    }),
    ("archive-selected", |s| {
        harbour(s);
        s.click_at(row(s, 2));
        s.click_with(row(s, 5), 1, Mods::SHIFT);
        s.click_with(row(s, 8), 1, Mods::CTRL);
        s.hover_at(row(s, 10));
        s.advance(0.4);
    }),
    ("archive-focus", |s| {
        harbour(s);
        s.focus("files");
        s.key(key::DOWN);
        s.key(key::DOWN);
        s.key(key::DOWN);
        s.key_with(key::DOWN, Mods::CTRL);
        s.advance(0.4);
    }),
    ("archive-search", |s| {
        harbour(s);
        s.key_with(key::of('F'), Mods::CTRL);
        s.type_in("light");
        s.advance(0.6);
    }),
    ("archive-nothing", |s| {
        harbour(s);
        s.key_with(key::of('F'), Mods::CTRL);
        s.type_in("zeppelin");
        s.advance(0.6);
    }),
    ("archive-empty", |s| open(s, "D:\\Backups\\empty.furl")),
    ("archive-huge", |s| {
        open(s, "D:\\Backups\\huge.furl");
        archive(s).browse("frames", true);
        s.wait_for(|| !archive(s).working());
        archive(s).list().scroll_to(7.2e6, true);
        s.advance(0.6);
    }),
    ("archive-loading", |s| {
        s.app.show_loading(Path::new("D:\\Backups\\huge.furl"));
        s.advance(1.1);
    }),
    ("archive-menu", |s| {
        harbour(s);
        s.right_click_at(row_at(s, 4, 150.0));
        s.advance(0.3);
        s.key(key::DOWN);
        s.key(key::DOWN);
        s.advance(0.2);
    }),
    ("archive-extract-menu", |s| {
        harbour(s);
        let r = s.rect_of("extract");
        s.click_at(point(r.right() - 12.0, r.centre().y));
        s.advance(0.3);
        s.hover_at(point(r.x + 60.0, r.bottom() + 58.0));
        s.advance(0.2);
    }),
    ("archive-legend", |s| {
        harbour(s);
        s.hover_at(point(240.0, 100.0));
        s.advance(0.4);
    }),
    ("archive-info", |s| {
        harbour(s);
        s.click("info");
        s.advance(0.6);
    }),
    ("archive-delete", |s| {
        harbour(s);
        s.click_at(row(s, 3));
        s.key(key::DELETE);
        s.advance(0.6);
    }),
    ("archive-drag", |s| {
        harbour(s);
        drag_in(s, &["Notes.txt"]);
        s.app.drag_move(row_at(s, 2, 200.0));
        s.advance(0.5);
    }),
    ("archive-band", |s| {
        harbour(s);
        archive(s).browse("assets/audio/effects", true);
        s.advance(0.5);
        let a = row_at(s, 2, 640.0);
        s.press_at(a);
        s.hover_at(point(a.x - 20.0, a.y + 20.0));
        s.hover_at(row_at(s, 7, 300.0));
        s.advance(0.2);
    }),
    ("archive-tooltip", |s| {
        harbour(s);
        s.hover("test");
        s.advance(1.2);
    }),
    ("archive-zip", |s| open(s, "D:\\Backups\\Harbour.zip")),
    ("archive-zip-info", |s| {
        open(s, "D:\\Backups\\Harbour.zip");
        s.click("info");
        s.advance(0.6);
    }),
    ("archive-tar-gz-menu", |s| {
        open(s, "D:\\Backups\\Harbour.tar.gz");
        let r = s.rect_of("extract");
        s.click_at(point(r.right() - 12.0, r.centre().y));
        s.advance(0.3);
    }),
    ("archive-rar", |s| {
        open(s, RAR);
        s.click_at(row(s, 3));
        s.hover("add");
        s.advance(1.2);
    }),
    ("archive-rar-menu", |s| {
        open(s, RAR);
        s.right_click_at(row_at(s, 4, 150.0));
        s.advance(0.3);
    }),
    ("archive-rar-space-menu", |s| {
        open(s, RAR);
        archive(s).browse("docs", true);
        s.advance(0.6);
        s.right_click_at(point(400.0, 500.0));
        s.advance(0.3);
    }),
    ("archive-rar-drop", |s| {
        open(s, RAR);
        s.app.drag_over(vec!["D:\\x\\Notes.txt".into()]);
        s.advance(0.6);
    }),
    ("archive-rar-info", |s| {
        open(s, RAR);
        s.click("info");
        s.advance(0.6);
    }),
    ("archive-rar-empty", |s| open(s, "D:\\Backups\\empty.rar")),
    ("archive-disk-info", |s| {
        open(s, "D:\\Backups\\Harbour.vhdx");
        s.click("info");
        s.advance(0.6);
    }),
    ("versions-archive", |s| open(s, VERSIONS)),
    ("versions", versions),
    ("changes", |s| {
        versions(s);
        (0..6).for_each(|_| _ = s.key(key::DOWN));
        s.click("compare-versions");
        s.wait_for(|| s.app.ui.find("changes-sheet").is_some());
        s.advance(0.6);
    }),
    ("versions-zpaq", |s| {
        open(s, "D:\\Backups\\Harbour versions.zpaq");
        s.click("versions");
        s.advance(0.5);
    }),
    ("versions-lost", |s| {
        open(s, "D:\\Backups\\Harbour lost versions.furl");
        s.click("versions");
        s.advance(0.3);
    }),
    ("versions-lost-archive", |s| open(s, "D:\\Backups\\Harbour lost versions.furl")),
    ("versions-lost-test", |s| {
        open(s, "D:\\Backups\\quick lost versions.furl");
        s.app.test_archive();
        s.wait_for(|| !s.app.working());
        s.advance(1.0);
    }),
    ("versions-lost-small", |s| {
        small_command(s, "--extract-here", "D:\\Backups\\quick clean lost versions.furl");
        s.wait_for(|| s.app.view_as::<JobView>().is_some_and(|v| v.finished()));
        s.resize(s.app.small_size());
        s.advance(1.0);
    }),
    ("versions-selected", |s| {
        versions(s);
        s.key(key::DOWN);
        s.key_with(key::DOWN, Mods::SHIFT);
        s.key_with(key::DOWN, Mods::SHIFT);
        s.advance(0.3);
    }),
    ("versions-menu", |s| {
        versions(s);
        let r = s.rect_of("version-list");
        s.right_click_at(point(r.x + 200.0, r.y + 120.0));
        s.advance(0.3);
        s.key(key::DOWN);
        s.advance(0.2);
    }),
    ("versions-delete", |s| {
        versions(s);
        s.key(key::DOWN);
        s.key(key::DELETE);
        s.advance(0.6);
    }),
    ("versions-old", |s| {
        versions(s);
        (0..4).for_each(|_| _ = s.key(key::DOWN));
        s.key(key::ENTER);
        s.wait_for(|| s.app.model().is_some_and(|m| m.info().version == 10));
        s.advance(1.0);
        s.hover("add");
        s.advance(1.2);
    }),
    ("versions-none", |s| {
        harbour(s);
        s.click("versions");
        s.advance(0.6);
    }),
    ("versions-info", |s| {
        open(s, VERSIONS);
        s.click("info");
        s.advance(0.6);
    }),
    ("versions-new", |s| {
        open(s, VERSIONS);
        s.app.new_version();
        let view = s.app.view_as::<CreateView>().expect("the form");
        let of = totals(212, 1284, 96, &[(Kind::Picture, 0.6), (Kind::Code, 0.3), (Kind::Media, 0.1)]);
        view.add_ready("D:\\Projects\\Harbour", true, of);
        s.advance(0.8);
    }),
    ("versions-new-done", |s| {
        let version = furl_engine::Version { number: 15, read: 903_646, added: 3_153, ..Default::default() };
        let done = stats(0.21, false).map(|s| Stats { version: Some(version), ..s });
        finish(s, JobKind::Snapshot, done);
        s.advance(1.0);
    }),
    ("job-0", |s| _ = play(s, JobKind::Create, 0.004)),
    ("job-35", |s| _ = play(s, JobKind::Create, 0.35)),
    ("job-paused", |s| {
        pause(s, &play(s, JobKind::Create, 0.6));
    }),
    ("job-80", |s| _ = play(s, JobKind::Create, 0.80)),
    ("job-long", |s| _ = play_for(s, JobKind::Create, 0.62, 90.0)),
    ("job-done", |s| {
        finish(s, JobKind::Create, stats(0.47, false));
        s.advance(1.0);
    }),
    ("job-winding", |s| {
        play_for(s, JobKind::Create, 0.5, 0.3).done(&stats(0.47, false));
        s.advance(0.1);
    }),
    ("job-skipped", |s| {
        finish(s, JobKind::Create, stats(12.2, true));
        s.advance(1.0);
    }),
    ("job-extract-35", |s| _ = play(s, JobKind::Extract, 0.35)),
    ("job-extract-80", |s| _ = play(s, JobKind::Extract, 0.80)),
    ("job-extract-done", |s| {
        finish(s, JobKind::Extract, stats(1.27, false));
        s.advance(1.2);
    }),
    ("job-extract-again", |s| {
        finish(s, JobKind::Extract, stats(1.27, false).map(|s| Stats { unchanged: 1280, ..s }));
        s.advance(1.2);
    }),
    ("job-extract-short", |s| {
        play_for(s, JobKind::Extract, 0.4, 0.3).done(&stats(0.31, false));
    }),
    ("job-extract-settling", |s| {
        finish(s, JobKind::Extract, stats(1.27, false));
        s.advance(0.28);
    }),
    ("job-test-60", |s| _ = play(s, JobKind::Test, 0.6)),
    ("job-test-done", |s| {
        finish(s, JobKind::Test, stats(0.42, false));
        s.advance(1.0);
    }),
    ("job-test-no-checksums", |s| {
        open(s, "D:\\Backups\\quick.tar");
        s.click("test");
        s.wait_for(|| s.app.view_as::<JobView>().is_some_and(|v| v.finished()));
        s.advance(1.0);
    }),
    ("job-extract-damaged", |s| {
        play(s, JobKind::Extract, 0.7).done(&failure(Errc::Corrupt, "", "D:\\Backups\\Harbour.zip", 0));
        s.advance(1.0);
    }),
    ("job-failed", |s| {
        let why = "There is not enough space on the disk.";
        play(s, JobKind::Create, 0.46).done(&failure(Errc::DiskFull, why, HARBOUR, 112));
        s.advance(1.0);
    }),
    ("job-failed-details", |s| {
        let why = "Block 17 of 26 does not match its checksum.";
        play(s, JobKind::Test, 0.46).done(&failure(Errc::Corrupt, why, HARBOUR, 0));
        s.advance(0.6);
        s.click("toggle-details");
        s.advance(0.5);
    }),
    ("job-conflict", |s| {
        play(s, JobKind::Extract, 0.35);
        let day = format::now();
        let question = Existing {
            destination: "D:\\Backups\\Harbour\\docs\\Release checklist.md".into(),
            existing_size: 48_211,
            existing_modified: day - 41 * DAY,
            incoming_size: 51_020,
            incoming_modified: day - 3 * DAY,
        };
        s.app.ui.open(conflict_dialog(question, |_, _| {}));
        s.advance(0.6);
    }),
    ("job-links", |s| {
        play(s, JobKind::Create, 0.0);
        s.app.ui.open(links_dialog(&some_links(3), false, |_| {}));
        s.advance(0.6);
    }),
    ("job-more-links", |s| {
        play(s, JobKind::Create, 0.0);
        s.app.ui.open(links_dialog(&some_links(2), true, |_| {}));
        s.advance(0.6);
    }),
    ("job-many-links", |s| {
        play(s, JobKind::Create, 0.0);
        s.app.ui.open(links_dialog(&some_links(43), false, |_| {}));
        s.advance(0.6);
    }),
    ("job-stop", |s| {
        play(s, JobKind::Create, 0.35);
        let note = "The unfinished archive will be removed.";
        confirm(&s.app.ui, "Stop creating Harbour.furl?", note, ("Stop and close", Look::Danger), "Cancel", || {});
        s.advance(0.6);
    }),
    ("settings", |s| {
        home(s);
        s.app.show_settings();
        s.advance(0.6);
    }),
    ("settings-folder", |s| {
        {
            let mut settings = s.app.settings.borrow_mut();
            settings.beside = false;
            settings.folder = "D:\\Backups".into();
            settings.threads = 12;
        }
        home(s);
        s.app.show_settings();
        s.advance(0.6);
        s.focus("default-level");
        s.advance(0.3);
    }),
    // of a copy that the installer has put there
    ("settings-explorer", |s| {
        s.host.shared_registry.set(true);
        explorer_switches(s, true, true, true);
        home(s);
        s.app.show_settings();
        s.advance(0.6);
    }),
    ("settings-explorer-focus", |s| {
        explorer_switches(s, false, true, false);
        home(s);
        s.app.show_settings();
        s.advance(0.6);
        s.focus("explorer-others");
        s.advance(0.3);
    }),
    ("settings-checking", |s| {
        home(s);
        s.app.show_settings();
        s.advance(0.6);
        s.click("check-updates");
        s.advance(0.3);
    }),
    ("settings-current", |s| {
        home(s);
        s.app.show_settings();
        s.updates.stage(Step::Current, 0.0, "");
        s.advance(0.6);
    }),
    ("settings-update", |s| {
        home(s);
        offer(s, false);
        s.app.show_settings();
        s.advance(0.6);
    }),
    ("settings-update-failed", |s| {
        home(s);
        s.app.show_settings();
        let why = "GitHub did not answer. Check the connection to the internet and try again.";
        s.updates.stage(Step::Failed, 0.0, why);
        s.advance(0.6);
    }),
    ("update-banner", |s| {
        home(s);
        offer(s, false);
        s.hover("banner-update");
        s.advance(1.2);
    }),
    ("update-banner-archive", |s| {
        harbour(s);
        offer(s, false);
        s.focus("banner-later");
        s.advance(0.4);
    }),
    ("update-banner-create", |s| {
        fill_create(s);
        offer(s, false);
    }),
    ("update-banner-loading", |s| {
        harbour(s);
        offer(s, false);
        update_now(s, Step::Downloading, 0.42, "");
    }),
    ("update-banner-installing", |s| {
        home(s);
        offer(s, false);
        update_now(s, Step::Ready, 1.0, "");
    }),
    ("update-banner-failed", |s| {
        harbour(s);
        offer(s, false);
        update_now(s, Step::Failed, 0.0, "The connection was interrupted.");
    }),
    ("update-banner-by-hand", |s| {
        s.updates.from_installer.set(false);
        home(s);
        offer(s, false);
    }),
    ("update-button", |s| {
        harbour(s);
        offer(s, false);
        s.click("banner-later");
        s.advance(0.4);
        s.hover("update");
        s.advance(1.2);
    }),
    ("update", |s| open_update(s, false)),
    ("update-several", |s| open_update(s, true)),
    ("update-without-notes", |s| {
        let mut news = PretendUpdates::news();
        news.notes.clear();
        home(s);
        s.updates.tell(news);
        s.advance(0.5);
        s.click("banner-news");
        s.advance(0.6);
    }),
    ("update-from-settings", |s| {
        home(s);
        offer(s, false);
        s.app.show_settings();
        s.advance(0.4);
        s.click("get-update");
        s.advance(0.6);
    }),
    ("update-loading", |s| {
        open_update(s, false);
        s.click("update-now");
        s.updates.stage(Step::Downloading, 0.42, "");
        s.advance(0.4);
    }),
    ("update-installing", |s| {
        open_update(s, false);
        s.click("update-now");
        s.updates.stage(Step::Ready, 1.0, "");
        s.advance(0.4);
    }),
    ("update-failed", |s| {
        open_update(s, false);
        s.click("update-now");
        s.advance(0.3);
        let why = "The download stopped halfway. Check the connection and try again.";
        s.updates.stage(Step::Failed, 0.0, why);
        s.advance(0.4);
    }),
    ("update-other-window", |s| {
        s.host.others.set(true);
        open_update(s, false);
        s.click("update-now");
        s.updates.stage(Step::Ready, 1.0, "");
        s.advance(0.6);
    }),
    ("update-by-hand", |s| {
        s.updates.from_installer.set(false);
        open_update(s, false);
    }),
    ("update-while-busy", |s| {
        offer(s, false);
        s.app.show_create(Vec::new());
        let create = || s.app.view_as::<CreateView>().unwrap();
        create().add_ready("D:\\x\\Harbour", true, ScanTotals::default());
        s.app.draft_or_new().borrow_mut().folder = "C:\\".into();
        create().create();
        s.advance(0.4);
        s.click("update");
        s.advance(0.6);
    }),
    ("updated", |s| {
        s.app.run_command_line(&["--updated".into()]);
        s.advance(1.0);
    }),
    ("error-strange", |s| home_opening(s, "D:\\Backups\\strange.rar")),
    ("password", |s| home_opening(s, "D:\\Backups\\locked.furl")),
    ("password-wrong", |s| {
        home_opening(s, "D:\\Backups\\locked.furl");
        s.type_in("harbour");
        s.key(key::ENTER);
        until_modal(s);
        s.type_in("har");
        s.key(key::LEFT);
        s.advance(0.1);
        s.app.ui.close(&*s.app.ui.top().unwrap());
        s.advance(0.3);
        let wrong = furl_engine::Error::new(furl_engine::Errc::WrongPassword, "", "locked.furl");
        s.app.ui.open(password_dialog("locked.furl", &wrong, |_| {}, || {}));
        s.advance(0.6);
    }),
    ("error", |s| home_opening(s, "D:\\Backups\\broken.furl")),
    ("error-details", |s| {
        home_opening(s, "D:\\Backups\\broken.furl");
        s.click("toggle-details");
        s.advance(0.4);
    }),
    ("controls", |s| {
        s.app.put_view(ControlsView::new());
        s.advance(0.4);
    }),
    ("moving-view", |s| {
        home(s);
        s.click("create");
        s.advance(0.07);
    }),
    ("moving-sheet", |s| {
        home(s);
        s.app.show_settings();
        s.advance(0.07);
    }),
    ("moving-ribbon", |s| {
        home(s);
        drag_in(s, &["a.png", "b.cpp", "c.mp3", "d.pdf"]);
        s.advance(0.2);
    }),
    ("toast", |s| {
        harbour(s);
        s.app.ui.toast("Added 12 items", Icon::Check);
        s.advance(0.6);
    }),
    // the small window for jobs from Explorer
    ("small-opening", |s| {
        small_command(s, "--extract-here", "D:\\Backups\\Harbour.furl");
        s.advance(0.4);
    }),
    ("small-gathering", |s| {
        small_command(s, "--create-here", "D:\\Projects\\Harbour");
        s.advance(0.3);
    }),
    ("small-extract-35", |s| {
        small(s);
        play(s, JobKind::Extract, 0.35);
    }),
    ("small-paused", |s| {
        small(s);
        pause(s, &play(s, JobKind::Extract, 0.6));
    }),
    ("small-create-80", |s| {
        small(s);
        play(s, JobKind::Create, 0.8);
    }),
    ("small-extract-done", |s| {
        small(s);
        finish(s, JobKind::Extract, stats(1.27, false));
        s.advance(0.7);
    }),
    ("small-create-done", |s| {
        small(s);
        finish(s, JobKind::Create, stats(0.47, false));
        s.advance(0.7);
    }),
    ("small-test-done", |s| {
        small(s);
        finish(s, JobKind::Test, stats(0.42, false));
        s.advance(0.7);
    }),
    ("small-skipped", |s| {
        small(s);
        finish(s, JobKind::Extract, stats(12.2, true));
        s.advance(1.0);
        s.resize(s.app.small_size());
        s.advance(0.3);
    }),
    ("small-failed", |s| {
        small(s);
        let why = "There is not enough space on the disk.";
        play(s, JobKind::Extract, 0.46).done(&failure(Errc::DiskFull, why, HARBOUR, 112));
        s.resize(s.app.small_size());
        s.advance(1.0);
    }),
    ("small-failed-details", |s| {
        small(s);
        play(s, JobKind::Test, 0.3).done(&failure(Errc::AccessDenied, "", HARBOUR, 32));
        s.resize(s.app.small_size());
        s.click("toggle-details");
        s.resize(s.app.small_size());
        s.advance(1.0);
    }),
    ("small-create-taken", |s| {
        small(s);
        let mut stats = stats(0.47, false);
        stats.as_mut().unwrap().archive = "D:\\Projects\\Harbour (2).furl".into();
        finish(s, JobKind::Create, stats);
        s.advance(0.7);
    }),
    ("small-long-name", |s| {
        small(s);
        let mut stats = stats(0.47, false);
        let name = "Photos and films of the whole summer, sorted by place and by who took them, together with those of the \
                    second camera, which had the wrong date for the first three weeks (2).furl";
        stats.as_mut().unwrap().archive = Path::new("D:\\Projects").join(name);
        finish(s, JobKind::Create, stats);
        s.resize(s.app.small_size());
        s.advance(0.7);
    }),
    // archives that unpack themselves
    ("self", |s| unpacking(s, "Harbour.furl.exe")),
    ("self-opens", |s| unpacking(s, "Harbour opens.furl.exe")),
    ("self-running", |s| {
        unpacking(s, "Harbour.furl.exe");
        s.click("unfurl");
        s.advance(0.1);
        s.wait_for(|| s.app.view_as::<JobView>().is_some_and(|v| v.headline() > "3".into()));
        s.advance(0.1);
    }),
    ("self-done", |s| {
        unpacking(s, "quick clean.furl.exe");
        s.click("unfurl");
        s.wait_for(|| s.app.view_as::<JobView>().is_some_and(|v| v.finished()));
        s.advance(1.0);
    }),
    ("self-failed", |s| {
        unpacking(s, "quick clean torn.furl.exe");
        s.click("unfurl");
        s.wait_for(|| s.app.view_as::<JobView>().is_some_and(|v| v.finished()));
        s.resize(s.app.small_size());
        s.advance(1.0);
    }),
    ("self-password", |s| unpacking(s, "locked.furl.exe")),
    ("create-self", |s| {
        fill_create(s);
        s.app.view_as::<CreateView>().unwrap().form().choose(Format::SelfExtracting);
        s.advance(0.6);
    }),
    ("small-links", |s| {
        small(s);
        play(s, JobKind::Create, 0.0);
        s.app.ui.open(links_dialog(&some_links(3), false, |_| {}));
        s.resize(s.app.small_size());
        s.advance(0.6);
    }),
    ("small-password", |s| {
        small_command(s, "--extract-here", "D:\\Backups\\locked.furl");
        s.wait_for(|| s.app.ui.modal());
        s.resize(s.app.small_size());
        s.advance(0.6);
    }),
];

/// Rolls and icons on their own, at every size they are used.
fn draw_lab(c: &Canvas) {
    let (brand, bands) = (brand_bands(c.theme), bands_of(c.theme, &PROJECT));
    let mut x = 24.0;
    for p in [0.0, 0.35, 0.8, 1.0] {
        let roll = Roll::with(110.0, 6.5, 1.1, 0.19, 0.0);
        let wound = roll.start() + (roll.rest() - roll.start()) * p;
        roll.draw(c, point(x + 110.0, 260.0), wound, &bands, x + 250.0, 0.0);
        x += 264.0;
    }
    x = 24.0;
    for size in [16.0f32, 20.0, 22.0, 24.0, 28.0, 32.0, 40.0, 48.0, 56.0, 72.0, 96.0] {
        let few = if size < 34.0 { bands_of(c.theme, &simplify(&PROJECT, 5)) } else { bands.clone() };
        let roll = Roll::fitted(size, c.scale);
        roll.draw_still(c, rect(x, 290.0, size * 1.4, 100.0), &few, 0.0);
        roll.draw_still(c, rect(x, 390.0, size * 1.4, 100.0), &brand, 0.0);
        x += size * 1.4 + 24.0;
    }
    // Ribbons for the start page
    let (coral, cream) = (c.theme.roll_coral, c.theme.roll_cream);
    let kinds = |all: &[(Kind, f32)]| -> Vec<Band> { all.iter().map(|&(k, share)| band(c[k], share)).collect() };
    use Kind::*;
    let mixed = kinds(&[(Picture, 0.05), (Media, 0.07), (Program, 0.05), (Code, 0.08), (Text, 0.05)]);
    let ribbons = [
        vec![band(coral, 1.0)],
        [(coral, 0.56), (cream, 0.022), (coral, 0.022), (cream, 0.09), (coral, 0.022), (cream, 0.022), (coral, 0.262)]
            .map(|(ink, share)| band(ink, share))
            .into(),
        kinds(&[
            (Picture, 0.13),
            (Code, 0.22),
            (Text, 0.07),
            (Program, 0.15),
            (Media, 0.10),
            (Picture, 0.06),
            (Code, 0.09),
            (Other, 0.03),
            (Text, 0.15),
        ]),
        [vec![band(coral, 0.50)], mixed, vec![band(coral, 0.20)]].concat(),
    ];
    let mut y = 700.0;
    for ribbon in &ribbons {
        let wave = Wave { amplitude: 9.0, length: 560.0, phase: 0.6, ..Default::default() };
        draw_ribbon(c, -10.0, 1090.0, y, 20.0, &wave, ribbon);
        y += 52.0;
    }
    x = 24.0;
    for size in [16.0, 20.0, 24.0, 32.0, 40.0, 48.0, 64.0, 128.0] {
        for (left, draw) in [(x, draw_app_icon as fn(&Canvas, f32)), (x + 530.0, draw_document_icon)] {
            let _there = c.transform(translation(left, 520.0));
            draw(c, size);
        }
        x += size + 18.0;
    }
}

#[derive(Clone, Default)]
struct Options {
    setup: Setup,
    state: String,
    both: bool,
    cut: bool,
    film: usize,
}
fn apply_state(s: &Stage, state: &str) {
    for one in state.split(',').filter(|one| !one.is_empty()) {
        let (verb, what) = one.split_once(':').unwrap_or((one, ""));
        match verb {
            "hover" => s.hover(what),
            "press" => s.press(what),
            "focus" => s.focus(what),
            "click" => s.click(what),
            "key" => _ = s.key(what.parse().unwrap_or(0)),
            "wait" => s.advance(what.parse().unwrap_or(0.0)),
            "type" => s.type_in(what),
            _ => say(&format!("nobody knows how to {verb}")),
        }
        s.advance(0.3);
    }
}
fn shoot(scene: impl Fn(&Stage), options: &Options, out: &Path) -> bool {
    let Some(stage) = Stage::new(options.setup) else { return false };
    scene(&stage);
    apply_state(&stage, &options.state);
    #[cfg(feature = "mock")]
    if options.cut {
        stage.text.cut_off.borrow().iter().for_each(|text| say(&format!("{}: {text}", out.display())));
    }
    let save = |out: &Path| stage.render().is_some_and(|image| save_png(&image, out).is_ok());
    if options.film == 0 {
        return save(out);
    }
    let name = out.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    (0..options.film).all(|i| {
        let saved = save(&out.with_file_name(format!("{name}-{i:03}.png")));
        stage.advance(1.0 / 30.0);
        saved
    })
}
fn shoot_lab(options: &Options, out: &Path) -> bool {
    let (Ok(gfx), Ok(text)) = (Gfx::new(options.setup.software), TextEngine::new()) else { return false };
    let (scale, theme) = (options.setup.scale, if options.setup.dark { &DARK } else { &LIGHT });
    let pixels = |v: f32| (v * scale) as u32;
    let image = render_offscreen(&gfx, pixels(1080.0), pixels(900.0), 96.0 * scale, || {
        if let Ok(c) = Canvas::new(&gfx, &text, theme, scale, 0.0) {
            unsafe { c.dc().Clear(Some(&c[Tok::Bg].d2d())) };
            draw_lab(&c);
        }
    });
    image.is_ok_and(|image| save_png(&image, out).is_ok())
}

pub fn run(arguments: &[String]) -> i32 {
    let [wanted, out, more @ ..] = arguments else {
        SCENES.iter().for_each(|s| say(s.0));
        return 2;
    };
    let mut options = Options { both: true, ..Default::default() };
    let mut file = String::new();
    let mut more = more.iter();
    while let Some(name) = more.next() {
        let mut value = || more.next().cloned().unwrap_or_default();
        match &name[..] {
            "--theme" => {
                let theme = value();
                options.setup.dark = theme != "light";
                options.setup.contrast = theme == "contrast";
                options.both = false;
            }
            "--scale" => options.setup.scale = value().parse().unwrap_or(1.0),
            "--compact" => options.setup.compact = true,
            "--language" => options.setup.language = Language::of_code(&value()),
            "--cut" => options.cut = true,
            "--film" => options.film = value().parse().unwrap_or(30),
            "--state" => options.state = value(),
            "--open" => file = value(),
            "--warp" => options.setup.software = true,
            "--size" => {
                let numbers: Vec<f32> = value().split('x').filter_map(|v| v.parse().ok()).collect();
                if let [w, h] = numbers[..] {
                    options.setup.size = size(w, h);
                }
            }
            _ => say(&format!("nobody knows what {name} is")),
        }
    }
    // as many pixels as in the normal look
    let by = options.setup.scale / density::scale(options.setup.scale, options.setup.compact);
    options.setup.size = size(options.setup.size.w * by, options.setup.size.h * by);
    let (out, code) = (Path::new(out), |ok: bool| i32::from(!ok));
    if wanted == "lab" {
        return code(shoot_lab(&options, out));
    }
    if wanted == "file" {
        return code(shoot(|s| open(s, &file), &options, out));
    }
    if out.extension().is_some() {
        let Some(scene) = SCENES.iter().find(|s| s.0 == wanted) else {
            say("There is no such scene.");
            return 2;
        };
        return code(shoot(scene.1, &options, out));
    }
    // A folder: every scene whose name starts with what was asked for, in one or both themes.
    _ = std::fs::create_dir_all(out);
    let (mut done, mut failed) = (0, 0);
    for (name, scene) in SCENES.iter().filter(|s| wanted == "all" || s.0.starts_with(wanted)) {
        for dark in [true, false] {
            if !options.both && dark != options.setup.dark {
                continue;
            }
            let mut one = options.clone();
            one.setup.dark = dark;
            let scale = options.setup.scale;
            let suffix = if scale == 1.0 { String::new() } else { format!("@{scale}") };
            let theme = if dark { "dark" } else { "light" };
            let look = if options.setup.compact { "-compact" } else { "" };
            let ok = shoot(scene, &one, &out.join(format!("{name}-{theme}{look}{suffix}.png")));
            done += 1;
            failed += i32::from(!ok);
        }
    }
    say(&format!("{done} pictures, {failed} failed"));
    code(failed == 0)
}

pub fn write_icons(arguments: &[String]) -> i32 {
    let Some(folder) = arguments.first().map(PathBuf::from) else { return 2 };
    let (Ok(gfx), Ok(text)) = (Gfx::new(false), TextEngine::new()) else { return 1 };
    let write = |draw: fn(&Canvas, f32), name: &str| -> windows::core::Result<()> {
        let mut images: Vec<Image> = Vec::new();
        for size in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
            images.push(render_offscreen(&gfx, size, size, 96.0, || {
                if let Ok(c) = Canvas::new(&gfx, &text, &DARK, 1.0, 0.0) {
                    unsafe { c.dc().Clear(Some(&Default::default())) };
                    draw(&c, size as f32);
                }
            })?);
        }
        save_ico(&images, &folder.join(name))?;
        save_png(images.last().unwrap(), &folder.join(name).with_extension("png"))
    };
    let done = write(draw_app_icon, "furl.ico").and_then(|()| write(draw_document_icon, "furl-file.ico"));
    i32::from(done.is_err())
}
