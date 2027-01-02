//! ```text
//! PROGRAM --shot <scene|start of scenes|all> <out.png|folder> [--theme dark|light|contrast] [--compact] [--language zh-CN] [--scale 1.5]
//! `--cut` names every text that had no room for all of it.
//!             [--size 1080x720] [--state hover:tag,press:tag,focus:tag,...] [--warp] [--open file.furl]
//!             [--film 30]      so many pictures instead of one, a thirtieth of a second apart, to judge how something moves
//! ```
//! Every program has its own scenes, see shot.rs.
use std::path::Path;

use super::say;
use super::stage::{Setup, StageOf};
use crate::base::geom::*;
use crate::base::words::Language;
use crate::gfx::density;
use crate::gfx::image::save_png;
use crate::shell::window::Program;

#[derive(Clone, Default)]
pub struct Options {
    pub setup: Setup,
    state: String,
    both: bool,
    cut: bool,
    film: usize,
}
fn apply_state<A: Program, M>(s: &StageOf<A, M>, state: &str) {
    for one in state.split(',').filter(|one| !one.is_empty()) {
        let (verb, what) = one.split_once(':').unwrap_or((one, ""));
        match verb {
            "hover" => s.hover(what),
            "press" => s.press(what),
            "focus" => s.focus(what),
            "click" => s.click(what),
            "key" => _ = s.key(what.parse().unwrap_or(0)),
            "wait" => s.advance(what.parse().unwrap_or(0.0)),
            // until an archive is open, however long that takes
            "opened" => s.wait_for(|| !s.app.is_opening()),
            // until something is on the screen that takes its time
            "until" => s.wait_for(|| s.app.ui().find(what).is_some()),
            "type" => s.type_in(what),
            _ => say(&format!("nobody knows how to {verb}")),
        }
        s.advance(0.3);
    }
}
pub fn shoot<A: Program, M>(
    make: fn(Setup) -> Option<StageOf<A, M>>, scene: impl Fn(&StageOf<A, M>), options: &Options, out: &Path,
) -> bool {
    let Some(stage) = make(options.setup) else { return false };
    scene(&stage);
    apply_state(&stage, &options.state);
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
/// `others`: what is no scene, by its name, with the options, the file of `--open` and where the picture goes.
pub fn run<A: Program, M>(
    arguments: &[String], scenes: &[(&str, fn(&StageOf<A, M>))], make: fn(Setup) -> Option<StageOf<A, M>>,
    others: impl Fn(&str, &Options, &str, &Path) -> Option<bool>,
) -> i32 {
    let [wanted, out, more @ ..] = arguments else {
        scenes.iter().for_each(|s| say(s.0));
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
    if let Some(done) = others(wanted, &options, &file, out) {
        return code(done);
    }
    if out.extension().is_some() {
        let Some(scene) = scenes.iter().find(|s| s.0 == wanted) else {
            say("There is no such scene.");
            return 2;
        };
        return code(shoot(make, scene.1, &options, out));
    }
    // A folder: every scene whose name starts with what was asked for, in one or both themes.
    _ = std::fs::create_dir_all(out);
    let (mut done, mut failed) = (0, 0);
    for (name, scene) in scenes.iter().filter(|s| wanted == "all" || s.0.starts_with(wanted)) {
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
            let ok = shoot(make, scene, &one, &out.join(format!("{name}-{theme}{look}{suffix}.png")));
            done += 1;
            failed += i32::from(!ok);
        }
    }
    say(&format!("{done} pictures, {failed} failed"));
    code(failed == 0)
}
