//! What the icon beside the clock says and offers: its three signs, the words of its tooltip, and its menu. Nothing of Windows in here, that is in `crate::tray`.
use std::time::Duration;

use furl_app::base::words;
use furl_app::gfx::theme::Tok;
use furl_app::t;

use super::say;
use crate::model::{Answer, Backend, Backup, Command, State, View};
use crate::profile::Profile;

/// Windows shows no more of a tooltip, in UTF-16.
pub const MOST: usize = 127;
/// A name in there.
const MOST_OF_NAME: usize = 40;
/// Windows starts the service a few minutes after people have signed in, so that long nothing is wrong if it doesn't answer.
const STARTS_WITHIN: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sign {
    Well,
    Running,
    Attention,
}
/// `view`: None if the service doesn't answer, and `silent` says for how long.
pub fn sign(view: Option<&View>, silent: Duration) -> Sign {
    match view {
        None if silent > STARTS_WITHIN => Sign::Attention,
        None => Sign::Well,
        Some(view) if !wrong(view).is_empty() => Sign::Attention,
        Some(view) if view.backups.iter().any(is_running) => Sign::Running,
        Some(_) => Sign::Well,
    }
}
fn is_running(b: &Backup) -> bool {
    matches!(b.state, State::Running(_))
}
/// How long until the service is asked again. `is_looked_at`: the pointer was on the icon just now.
pub fn pace(view: Option<&View>, is_looked_at: bool) -> Duration {
    Duration::from_secs(match view {
        _ if is_looked_at => 2,
        Some(view) if view.backups.iter().any(is_running) => 5,
        Some(_) => 30,
        // it may be just about to start
        None => 10,
    })
}

fn short(text: &str, most: usize) -> String {
    if text.encode_utf16().count() <= most {
        return text.into();
    }
    let mut left = most - 1;
    let fits = |c: &char| left.checked_sub(c.len_utf16()).map(|rest| left = rest).is_some();
    let all: String = text.chars().take_while(fits).collect();
    all + "\u{2026}"
}
fn name(b: &Backup) -> String {
    short(&b.profile.name, MOST_OF_NAME)
}
/// Everything that the window shows in yellow or red about backups, the most important first.
fn wrong(view: &View) -> Vec<String> {
    let mut all: Vec<String> = view.problem.iter().map(|x| words::of_any(x)).collect();
    for b in &view.backups {
        let status = say::status(b);
        if matches!(status.tone, Tok::Warn | Tok::Bad) {
            all.push(t!("{}: {}", name(b), status.head));
        }
    }
    if let Some(keeps) = &view.keeps {
        all.extend(keeps.problem.iter().map(|x| t!("{}: {}", t!("Backups of other PCs"), words::of_any(x))));
        let mut pcs: Vec<_> = keeps.pcs.iter().filter(|pc| pc.warning.is_some()).collect();
        pcs.sort_by_key(|pc| say::urgency(pc));
        all.extend(pcs.iter().map(|pc| t!("{}: {}", short(&pc.name, MOST_OF_NAME), say::pc_status(pc).0)));
    }
    all
}
fn running(b: &Backup) -> String {
    let status = say::status(b);
    match (&b.state, status.progress) {
        (State::Running(far), Some(done)) if !far.is_finishing => {
            t!("Backing up {}, {}%", name(b), (done * 100.0) as u32)
        }
        (_, Some(_)) => t!("{}: {}", name(b), status.head),
        _ => t!("Backing up {}", name(b)),
    }
}
/// One or two short lines.
pub fn tooltip(view: Option<&View>) -> String {
    let Some(view) = view else { return t!("The backup service isn't answering").into() };
    let mut lines = wrong(view);
    lines.extend(view.backups.iter().filter(|b| is_running(b)).map(running));
    if lines.is_empty() {
        let is_server = view.keeps.as_ref().is_some_and(|x| !x.pcs.is_empty());
        // one that is paused or has never run isn't wrong, but nobody should read that it's fine
        lines.push(match view.backups.iter().find(|b| matches!(b.state, State::New | State::Paused)) {
            Some(b) => t!("{}: {}", name(b), say::status(b).head),
            None if view.backups.is_empty() && !is_server => t!("No backup yet").into(),
            None => t!("All backups are fine").into(),
        });
    }
    let next = view.backups.iter().filter_map(|b| Some((b, b.next?))).min_by_key(|x| x.1);
    lines.extend(next.map(|(b, at)| say::next(&name(b), at)));
    let mut text = short(&lines[0], MOST);
    if let Some(second) = lines.get(1)
        && text.encode_utf16().count() + 1 + second.encode_utf16().count() <= MOST
    {
        text = format!("{text}\n{second}");
    }
    text
}

// ---- the menu

#[derive(Clone, PartialEq, Debug)]
pub enum Does {
    Open,
    /// And what people read if that fails.
    Send(Command, &'static str),
    /// Pauses this backup, or lets it go on, after Windows has asked for an administrator.
    Pause {
        id: u32,
        on: bool,
    },
    Hide,
}
#[derive(Clone, PartialEq, Debug)]
pub enum Entry {
    Line,
    /// Off if it does nothing. `note`: why, at the right end.
    One {
        text: String,
        note: String,
        does: Option<Does>,
    },
    More {
        text: String,
        all: Vec<Entry>,
    },
}
impl Entry {
    fn on(text: &str, does: Does) -> Self {
        Self::One { text: text.into(), note: String::new(), does: Some(does) }
    }
    fn off(text: &str, note: &str) -> Self {
        Self::One { text: text.into(), note: note.into(), does: None }
    }
}
/// Starting is for everybody. To pause one takes administrator rights, as everything that changes a backup does (`pipe::needs_rights`): a program that has got onto the PC could otherwise switch the backups off, and nobody would notice.
pub fn menu(view: Option<&View>) -> Vec<Entry> {
    let mut all = vec![Entry::on(t!("Open Furl Backup"), Does::Open)];
    match view {
        None => all.push(Entry::off(t!("The backup service isn't answering"), "")),
        Some(view) => {
            let backups: Vec<&Backup> = view.backups.iter().collect();
            let is_one = backups.len() == 1;
            all.extend(group(t!("Back up now"), is_one, &backups, back_up));
            let (paused, others): (Vec<_>, Vec<_>) = backups.iter().partition(|b| b.state == State::Paused);
            let pause = |on| move |text: &str, b: &Backup| pause(text, b, on, view.may_change);
            all.extend(group(t!("Pause"), is_one, &others, pause(true)));
            all.extend(group(t!("Resume"), is_one, &paused, pause(false)));
        }
    }
    all.extend([Entry::Line, Entry::on(t!("Hide this icon"), Does::Hide)]);
    all
}
/// The same for several backups, each with its name, or for the only one there is.
fn group(text: &str, is_one: bool, backups: &[&Backup], of: impl Fn(&str, &Backup) -> Entry) -> Option<Entry> {
    match backups {
        [] => None,
        [b] if is_one => Some(of(text, b)),
        all => Some(Entry::More { text: text.into(), all: all.iter().map(|b| of(&name(b), b)).collect() }),
    }
}
fn back_up(text: &str, b: &Backup) -> Entry {
    match b.state {
        State::Running(_) | State::Waiting | State::Paused => Entry::off(text, &say::status(b).head),
        _ => Entry::on(text, Does::Send(Command::BackUpNow { id: b.profile.id }, t!("The backup didn't start"))),
    }
}
fn pause(text: &str, b: &Backup, on: bool, may_change: bool) -> Entry {
    if !may_change {
        return Entry::on(text, Does::Pause { id: b.profile.id, on });
    }
    Entry::on(text, Does::Send(paused(b, on), not_paused(on)))
}
fn paused(b: &Backup, on: bool) -> Command {
    Command::Set(Box::new(Profile { paused: on, ..b.profile.clone() }))
}
pub fn not_paused(on: bool) -> &'static str {
    if on { t!("The backup wasn't paused") } else { t!("The backup wasn't resumed") }
}
/// What to do if nobody knows why.
pub fn try_there() -> &'static str {
    t!("Open Furl Backup and try it there.")
}

// ---- pausing, with administrator rights

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Failed {
    Silent,
    Refused,
}
/// The number of a backup, and "on" or "off". Anybody can start this with any words, so nothing else counts.
pub fn what_to_pause(words: &[String]) -> Option<(u32, bool)> {
    let [id, on] = words else { return None };
    let is_number = !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit());
    let on = ["off", "on"].iter().position(|x| x == on)? == 1;
    Some((id.parse().ok().filter(|id| is_number && *id != 0)?, on))
}
/// Changes this one thing. What the backup is, only the service says.
pub fn set_paused(service: &dyn Backend, id: u32, on: bool) -> Result<(), Failed> {
    let view = service.look().ok_or(Failed::Silent)?;
    let b = view.backups.iter().find(|b| b.profile.id == id).ok_or(Failed::Refused)?;
    if b.profile.paused == on {
        return Ok(());
    }
    match service.act(paused(b, on)) {
        Answer::Done => Ok(()),
        _ => Err(Failed::Refused),
    }
}
/// What people read when they have hidden it.
pub fn is_hidden() -> &'static str {
    t!(
        "The icon is hidden, and your backups go on. To show it again, open Furl Backup, click the gear and choose \"Show an icon in the taskbar\"."
    )
}
pub fn not_saved() -> &'static str {
    t!("Furl's settings can't be saved right now. Please try again.")
}

// ---- the picture

/// Puts the sign for a state into the corner of Furl's icon, which has `n` * `n` pixels from top to bottom, each with blue, green, red and alpha. Each sign has a shape of its own, for those who can't tell the colours apart, and an
/// edge that stands out on a light taskbar and on a dark one.
pub fn draw(sign: Sign, n: usize, pixels: &mut [[u8; 4]]) {
    const FINE: usize = 8;
    if sign == Sign::Well {
        return;
    }
    // a triangle looks smaller than a disc
    let wide = (n as f32 * if sign == Sign::Attention { 0.75 } else { 0.69 }).round();
    let from = n - wide as usize;
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (i % n, i / n);
        if x < from || y < from {
            continue;
        }
        let (mut sum, mut hits) = ([0.0; 3], 0.0);
        for k in 0..FINE * FINE {
            let at = |x: usize, k: usize| ((x - from) as f32 + (k as f32 + 0.5) / FINE as f32) / wide;
            if let Some(colour) = colour_at(sign, wide, at(x, k % FINE), at(y, k / FINE)) {
                (0..3).for_each(|c| sum[c] += f32::from(colour[c]));
                hits += 1.0;
            }
        }
        let share = hits / (FINE * FINE) as f32;
        let below = f32::from(pixel[3]) / 255.0 * (1.0 - share);
        let alpha = share + below;
        if hits > 0.0 {
            for c in 0..3 {
                pixel[c] = ((sum[c] / hits * share + f32::from(pixel[c]) * below) / alpha).round() as u8;
            }
            pixel[3] = (alpha * 255.0).round() as u8;
        }
    }
}
/// Blue, green and red of a sign at a place from 0 to 1, if it has anything there. `wide`: how many pixels that is.
fn colour_at(sign: Sign, wide: f32, x: f32, y: f32) -> Option<[u8; 3]> {
    const WHITE: [u8; 3] = [255; 3];
    const BLUE: [u8; 3] = [0xd8, 0x62, 0x0a];
    const DARK: [u8; 3] = [0x1a, 0x12, 0x10];
    const YELLOW: [u8; 3] = [0x1e, 0xc8, 0xff];
    let (dx, dy) = (x - 0.5, y - 0.5);
    match sign {
        Sign::Well => None,
        // a disc with the arrow of "play"
        Sign::Running => match dx.hypot(dy) {
            far if far > 0.5 => None,
            far if far > 0.42 => Some(WHITE),
            _ => Some(if x > 0.36 && dy.abs() < (0.76 - x) * 0.62 { WHITE } else { BLUE }),
        },
        // a triangle with an exclamation mark
        Sign::Attention => {
            // how far inside of its nearest side
            let inside = (1.0 - y).min((y * 0.5 - dx.abs()) * 0.894);
            // whole pixels in the middle, or nobody could read it in a small one
            let odd = wide % 2.0;
            let half = (((0.17 * wide + 0.5 - odd) / 2.0).floor() * 2.0 + odd).max(1.0) / 2.0;
            let is_within = |from: f32, to: f32| ((from * wide).round()..(to * wide).round()).contains(&(y * wide));
            let is_mark = dx.abs() * wide < half && (is_within(0.34, 0.66) || is_within(0.74, 0.86));
            (inside > 0.0).then_some(if inside < 0.07 || is_mark { DARK } else { YELLOW })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HowFar, Keeps, Pc, Warning};
    use crate::window::pretended::{Pretended, at, many};

    /// So many good ones, and the next one comes tomorrow.
    fn good(n: u32) -> View {
        let mut view = many(n);
        (view.problem, view.keeps, view.may_change) = (None, None, false);
        for (i, b) in view.backups.iter_mut().enumerate() {
            (b.state, b.test, b.last_good) = (State::Good, None, Some(at(0, 1, 0)));
            (b.profile.id, b.profile.name) = (i as u32 + 1, format!("Number {}", i + 1));
            b.next = Some(at(-1 - i as i64, 21, 0));
        }
        view
    }
    fn running() -> State {
        State::Running(HowFar { done: 41, total: 100, ..HowFar::default() })
    }
    fn failed() -> State {
        State::Failed { why: "No.".into(), trouble: None }
    }
    fn of(view: &View) -> (Sign, String) {
        (sign(Some(view), Duration::ZERO), tooltip(Some(view)))
    }

    #[test]
    fn what_it_says() {
        let mut view = good(2);
        let next = format!("\nNext: Number 1, tomorrow at {}", furl_app::base::format::time(at(-1, 21, 0)));
        assert_eq!(of(&view), (Sign::Well, format!("All backups are fine{next}")));
        view.backups[1].state = State::Paused;
        assert_eq!(of(&view), (Sign::Well, format!("Number 2: Paused{next}")));
        view.backups[0].state = running();
        assert_eq!(of(&view), (Sign::Running, format!("Backing up Number 1, 41%{next}")));
        // what is wrong comes before everything else
        view.backups[1].state = failed();
        assert_eq!(
            of(&view),
            (Sign::Attention, "Number 2: The last backup failed\nBacking up Number 1, 41%".to_string())
        );
        assert_eq!(of(&good(0)), (Sign::Well, "No backup yet".to_string()));
        let pc = Pc {
            name: "Laptop".into(),
            fingerprint: String::new(),
            backups: 1,
            size: 1,
            last: None,
            is_read: false,
            warning: Some(Warning::Full),
        };
        view = View { keeps: Some(Keeps { pcs: vec![pc], ..Keeps::default() }), ..good(0) };
        assert_eq!(of(&view), (Sign::Attention, "Laptop: Out of space".to_string()));
        view.keeps.as_mut().unwrap().pcs[0].warning = None;
        assert_eq!(of(&view), (Sign::Well, "All backups are fine".to_string()));
    }
    #[test]
    fn a_service_that_does_not_answer() {
        assert_eq!(tooltip(None), "The backup service isn't answering");
        let after = |minutes: u64| sign(None, Duration::from_secs(60 * minutes));
        assert_eq!((after(1), after(6)), (Sign::Well, Sign::Attention));
        let off = Entry::off("The backup service isn't answering", "");
        assert_eq!(menu(None)[1], off);
        assert_eq!(menu(None).len(), 4);
    }
    #[test]
    fn no_more_than_there_is_room_for() {
        let mut view = good(1);
        view.backups[0].profile.name = "\u{1f600}".repeat(90);
        view.backups[0].state = failed();
        assert!(tooltip(Some(&view)).encode_utf16().count() <= MOST);
        view.problem = Some("x".repeat(500));
        assert_eq!(tooltip(Some(&view)), "x".repeat(MOST - 1) + "\u{2026}");
    }
    #[test]
    fn asked_rarely() {
        let mut view = good(1);
        let seconds = |view: &View, is_looked_at| pace(Some(view), is_looked_at).as_secs();
        assert_eq!((seconds(&view, false), seconds(&view, true), pace(None, false).as_secs()), (30, 2, 10));
        view.backups[0].state = running();
        assert_eq!(seconds(&view, false), 5);
    }
    #[test]
    fn what_it_offers() {
        let start = |text: &str, id| Entry::on(text, Does::Send(Command::BackUpNow { id }, "The backup didn't start"));
        let mut view = good(1);
        let open = Entry::on("Open Furl Backup", Does::Open);
        let rest = [Entry::Line, Entry::on("Hide this icon", Does::Hide)];
        let all =
            [&[open, start("Back up now", 1), Entry::on("Pause", Does::Pause { id: 1, on: true })], &rest[..]].concat();
        assert_eq!(menu(Some(&view)), all);
        view.backups[0].state = running();
        assert_eq!(menu(Some(&view))[1], Entry::off("Back up now", "Backing up, 41%"));
        assert_eq!(menu(Some(&good(0))).len(), 3);

        // several, by name
        view = good(3);
        view.backups[2].state = State::Paused;
        let names = vec![start("Number 1", 1), start("Number 2", 2), Entry::off("Number 3", "Paused")];
        assert_eq!(menu(Some(&view))[1], Entry::More { text: "Back up now".into(), all: names });
        let resume = Entry::on("Number 3", Does::Pause { id: 3, on: false });
        assert_eq!(menu(Some(&view))[3], Entry::More { text: "Resume".into(), all: vec![resume] });
        view.may_change = true;
        let Entry::More { text, all } = &menu(Some(&view))[3] else { panic!() };
        let profile = Profile { paused: false, ..view.backups[2].profile.clone() };
        let resume = Does::Send(Command::Set(Box::new(profile)), "The backup wasn't resumed");
        assert_eq!((&text[..], &all[..]), ("Resume", &[Entry::on("Number 3", resume)][..]));
    }
    /// Anybody can start that, with any words.
    #[test]
    fn one_thing_and_nothing_else() {
        let of = |text: &str| what_to_pause(&text.split(' ').map(String::from).collect::<Vec<_>>());
        assert_eq!((of("3 on"), of("12 off")), (Some((3, true)), Some((12, false))));
        for wrong in ["", "3", "on", "0 on", "+3 on", "-3 on", "3 ON", "3 on x", "99999999999 on", " on", "x off"] {
            assert_eq!(of(wrong), None, "{wrong}");
        }
        let service = Pretended::new(View { may_change: true, ..good(2) });
        let before = service.view.lock().unwrap().backups[1].profile.clone();
        assert_eq!(set_paused(&service, 2, true), Ok(()));
        assert_eq!(set_paused(&service, 2, true), Ok(()), "it is already");
        let only = Command::Set(Box::new(Profile { paused: true, ..before }));
        assert_eq!(*service.told.lock().unwrap(), [only]);
        assert_eq!(set_paused(&service, 7, true), Err(Failed::Refused));
        service.change(|x| x.may_change = false);
        assert_eq!(set_paused(&service, 1, true), Err(Failed::Refused));
        service.is_silent.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(set_paused(&service, 1, true), Err(Failed::Silent));
    }
    /// They are told apart by their shape, and the edge is there on a light and on a dark taskbar.
    #[test]
    fn three_pictures() {
        for n in [16, 20, 24, 28, 32, 40, 48, 64] {
            let of = |sign| {
                let mut all = vec![[0u8; 4]; n * n];
                draw(sign, n, &mut all);
                all
            };
            let filled = |all: &[[u8; 4]]| all.iter().filter(|x| x[3] > 127).count() * 100 / (n * n);
            assert_eq!(filled(&of(Sign::Well)), 0);
            let (running, attention) = (of(Sign::Running), of(Sign::Attention));
            assert!((30..45).contains(&filled(&running)), "{n}: {}", filled(&running));
            assert!((18..30).contains(&filled(&attention)), "{n}: {}", filled(&attention));
            let light = |x: &[u8; 4]| x[..3].iter().all(|c| *c > 200);
            let dark = |x: &[u8; 4]| x[3] > 200 && x[..3].iter().all(|c| *c < 90);
            assert!(running.iter().any(light) && attention.iter().any(dark));
        }
    }
}
