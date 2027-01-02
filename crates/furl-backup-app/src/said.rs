//! `model` as text, for the pipe between the window and the service. Both are of the same version, so whatever one of them does not understand is an error, and nobody guesses.
use furl_engine::Keep;
use serde_json::{Value, json};

use crate::history;
#[cfg(test)]
use crate::history::Run;
use crate::model::*;
use crate::profile::{Profile, keep_from_json, keep_to_json, target_from_json, target_to_json};
use crate::when::Trouble;

fn text(v: &Value) -> Option<String> {
    v.as_str().map(Into::into)
}
fn small(v: &Value) -> Option<u32> {
    v.as_u64()?.try_into().ok()
}
/// Null is an answer, and nothing at all is none.
fn maybe<T>(v: &Value, name: &str, read: impl Fn(&Value) -> Option<T>) -> Option<Option<T>> {
    let v = v.get(name)?;
    if v.is_null() { Some(None) } else { read(v).map(Some) }
}
fn list<T>(v: &Value, read: impl Fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    v.as_array()?.iter().map(read).collect()
}
fn pair(v: &Value) -> Option<(String, String)> {
    Some((text(v.get(0)?)?, text(v.get(1)?)?))
}
fn keep(v: &Value) -> Option<Keep> {
    keep_from_json(v)
}
/// Of a server that can't say it, because something is wrong with it.
fn keep_or_none(v: &Value) -> Option<Keep> {
    if *v == keep_to_json(&Keep::default()) { Some(Keep::default()) } else { keep(v) }
}

fn trouble_to_json(x: &Trouble) -> Value {
    match x {
        Trouble::Failed => json!("failed"),
        Trouble::Missing { since } => json!({ "since": since }),
    }
}
fn trouble(v: &Value) -> Option<Trouble> {
    if v == "failed" {
        Some(Trouble::Failed)
    } else {
        Some(Trouble::Missing { since: maybe(v, "since", Value::as_u64)? })
    }
}
pub(crate) fn how_far_to_json(x: &HowFar) -> Value {
    json!({
        "done": x.done, "total": x.total, "added": x.added, "files": x.files, "filesTotal": x.files_total, "seconds": x.seconds,
        "speed": x.speed, "memory": x.memory, "finishing": x.is_finishing,
    })
}
pub(crate) fn how_far(v: &Value) -> Option<HowFar> {
    Some(HowFar {
        done: v["done"].as_u64()?,
        total: v["total"].as_u64()?,
        added: v["added"].as_u64()?,
        files: small(&v["files"])?,
        files_total: small(&v["filesTotal"])?,
        seconds: small(&v["seconds"])?,
        speed: v["speed"].as_u64()?,
        memory: v["memory"].as_u64()?,
        is_finishing: v["finishing"].as_bool()?,
    })
}
fn state_to_json(x: &State) -> Value {
    match x {
        State::New => json!("new"),
        State::Good => json!("good"),
        State::Waiting => json!("waiting"),
        State::Paused => json!("paused"),
        State::Running(x) => how_far_to_json(x),
        State::Failed { why, trouble } => json!({ "why": why, "trouble": trouble.as_ref().map(trouble_to_json) }),
    }
}
fn state(v: &Value) -> Option<State> {
    Some(match v.as_str() {
        Some("new") => State::New,
        Some("good") => State::Good,
        Some("waiting") => State::Waiting,
        Some("paused") => State::Paused,
        Some(_) => return None,
        None if v.get("done").is_some() => State::Running(how_far(v)?),
        None => State::Failed { why: text(&v["why"])?, trouble: maybe(v, "trouble", trouble)? },
    })
}
fn backup_to_json(x: &Backup) -> Value {
    json!({
        "profile": x.profile.to_json(), "state": state_to_json(&x.state), "lastGood": x.last_good, "versions": x.versions, "size": x.size, "next": x.next, "skipped": x.skipped,
        "mayStop": x.may_stop, "unread": x.unread, "links": x.links, "unfollowed": x.unfollowed, "archive": x.archive, "isOnServer": x.is_on_server, "test": x.test.as_ref().map(test_to_json), "read": x.read, "missedSome": x.missed_some, "wantsRestart": x.wants_restart,
    })
}
fn backup(v: &Value) -> Option<Backup> {
    Some(Backup {
        profile: Profile::from_json(&v["profile"])?,
        state: state(&v["state"])?,
        last_good: maybe(v, "lastGood", Value::as_u64)?,
        versions: maybe(v, "versions", small)?,
        size: maybe(v, "size", Value::as_u64)?,
        next: maybe(v, "next", Value::as_u64)?,
        skipped: list(&v["skipped"], pair)?,
        unread: small(&v["unread"])?,
        links: list(&v["links"], pair)?,
        unfollowed: small(&v["unfollowed"])?,
        archive: maybe(v, "archive", text)?,
        is_on_server: v["isOnServer"].as_bool()?,
        may_stop: v["mayStop"].as_bool()?,
        test: maybe(v, "test", test)?,
        read: maybe(v, "read", Value::as_u64)?,
        missed_some: v["missedSome"].as_bool()?,
        wants_restart: v["wantsRestart"].as_bool()?,
    })
}
fn test_to_json(x: &Test) -> Value {
    let running = x.running.map(|x| json!({ "everyFile": x.every_file, "percent": x.percent }));
    json!({ "everyFile": x.every_file, "read": x.read, "running": running, "flaw": x.flaw.as_ref().map(flaw_to_json) })
}
fn test(v: &Value) -> Option<Test> {
    let running = |v: &Value| Some(Testing { every_file: v["everyFile"].as_bool()?, percent: small(&v["percent"])? });
    Some(Test {
        every_file: maybe(v, "everyFile", Value::as_u64)?,
        read: maybe(v, "read", Value::as_u64)?,
        running: maybe(v, "running", running)?,
        flaw: maybe(v, "flaw", flaw)?,
    })
}
pub(crate) fn flaw_to_json(x: &Flaw) -> Value {
    json!({ "why": x.why, "files": x.files, "count": x.count })
}
pub(crate) fn flaw(v: &Value) -> Option<Flaw> {
    Some(Flaw { why: text(&v["why"])?, files: list(&v["files"], pair)?, count: small(&v["count"])? })
}
fn server_to_json(x: &Server) -> Value {
    json!({ "name": x.name, "fingerprint": x.fingerprint, "free": x.free, "keep": x.keep.as_ref().map(keep_to_json) })
}
fn server(v: &Value) -> Option<Server> {
    Some(Server {
        name: text(&v["name"])?,
        fingerprint: text(&v["fingerprint"])?,
        free: maybe(v, "free", Value::as_u64)?,
        keep: maybe(v, "keep", keep)?,
    })
}
fn drive_to_json(x: &Drive) -> Value {
    json!({ "root": x.root, "label": x.label, "used": x.used, "size": x.size, "isSystem": x.is_system, "asImage": x.as_image })
}
fn drive(v: &Value) -> Option<Drive> {
    Some(Drive {
        root: text(&v["root"])?,
        label: text(&v["label"])?,
        used: v["used"].as_u64()?,
        size: v["size"].as_u64()?,
        is_system: v["isSystem"].as_bool()?,
        as_image: v["asImage"].as_bool()?,
    })
}
fn warning_to_json(x: &Warning) -> Value {
    match x {
        Warning::Missing { days } => json!({ "missing": days }),
        Warning::Unusual { backup, version, is_less, archive } => {
            json!({ "unusual": backup, "version": version, "isLess": is_less, "archive": archive })
        }
        Warning::Full => json!("full"),
        Warning::Damaged { backup, why } => json!({ "damaged": backup, "why": why }),
        Warning::Untidy { backup, why } => json!({ "untidy": backup, "why": why }),
    }
}
fn warning(v: &Value) -> Option<Warning> {
    Some(if v == "full" {
        Warning::Full
    } else if v.get("missing").is_some() {
        Warning::Missing { days: small(&v["missing"])? }
    } else if v.get("unusual").is_some() {
        Warning::Unusual {
            backup: text(&v["unusual"])?,
            version: small(&v["version"])?,
            is_less: v["isLess"].as_bool()?,
            archive: maybe(v, "archive", text)?,
        }
    } else if v.get("untidy").is_some() {
        Warning::Untidy { backup: text(&v["untidy"])?, why: text(&v["why"])? }
    } else {
        Warning::Damaged { backup: text(&v["damaged"])?, why: text(&v["why"])? }
    })
}
fn pc_to_json(x: &Pc) -> Value {
    let warning = x.warning.as_ref().map(warning_to_json);
    json!({ "name": x.name, "fingerprint": x.fingerprint, "backups": x.backups, "size": x.size, "last": x.last, "isRead": x.is_read, "warning": warning })
}
fn pc(v: &Value) -> Option<Pc> {
    Some(Pc {
        name: text(&v["name"])?,
        fingerprint: text(&v["fingerprint"])?,
        backups: small(&v["backups"])?,
        size: v["size"].as_u64()?,
        last: maybe(v, "last", Value::as_u64)?,
        is_read: v["isRead"].as_bool()?,
        warning: maybe(v, "warning", warning)?,
    })
}
fn keeps_to_json(x: &Keeps) -> Value {
    json!({
        "folder": x.folder, "problem": x.problem, "used": x.used, "free": x.free, "keep": keep_to_json(&x.keep), "limit": x.limit, "pcs": x.pcs.iter().map(pc_to_json).collect::<Vec<_>>(),
        "code": x.code, "codeFor": x.code_for, "codeHandsOver": x.code_hands_over, "tested": x.tested, "isBusy": x.is_busy, "newest": x.newest, "deletion": x.deletion.as_ref().map(deletion_to_json),
    })
}
fn deletion_to_json(x: &Deletion) -> Value {
    json!({ "fingerprint": x.fingerprint, "backup": x.backup, "percent": x.percent, "failed": x.failed })
}
fn deletion(v: &Value) -> Option<Deletion> {
    Some(Deletion {
        fingerprint: text(&v["fingerprint"])?,
        backup: text(&v["backup"])?,
        percent: small(&v["percent"])?,
        failed: maybe(v, "failed", text)?,
    })
}
fn stored_to_json(x: &Stored) -> Value {
    let version = |x: &StoredVersion| json!({ "number": x.number, "at": x.at, "files": x.files, "bytes": x.bytes, "read": x.read, "added": x.added, "leftOut": x.left_out, "isManual": x.is_manual, "isUnusual": x.is_unusual });
    json!({ "backup": x.backup, "size": x.size, "versions": x.versions.iter().map(version).collect::<Vec<_>>(), "why": x.why })
}
fn stored(v: &Value) -> Option<Stored> {
    let version = |v: &Value| {
        Some(StoredVersion {
            number: small(&v["number"])?,
            at: v["at"].as_u64()?,
            files: small(&v["files"])?,
            bytes: v["bytes"].as_u64()?,
            read: v["read"].as_u64()?,
            added: v["added"].as_u64()?,
            left_out: small(&v["leftOut"])?,
            is_manual: v["isManual"].as_bool()?,
            is_unusual: v["isUnusual"].as_bool()?,
        })
    };
    Some(Stored {
        backup: text(&v["backup"])?,
        size: v["size"].as_u64()?,
        versions: list(&v["versions"], version)?,
        why: text(&v["why"])?,
    })
}
fn keeps(v: &Value) -> Option<Keeps> {
    Some(Keeps {
        folder: text(&v["folder"])?,
        problem: maybe(v, "problem", text)?,
        used: v["used"].as_u64()?,
        free: v["free"].as_u64()?,
        keep: keep_or_none(&v["keep"])?,
        limit: v["limit"].as_u64()?,
        pcs: list(&v["pcs"], pc)?,
        code: maybe(v, "code", |v| Some((text(v.get(0)?)?, small(v.get(1)?)?)))?,
        code_for: maybe(v, "codeFor", text)?,
        code_hands_over: v["codeHandsOver"].as_bool()?,
        is_busy: v["isBusy"].as_bool()?,
        newest: small(&v["newest"])?,
        tested: maybe(v, "tested", |v| Some((v.get(0)?.as_u64()?, small(v.get(1)?)?)))?,
        deletion: maybe(v, "deletion", deletion)?,
    })
}
pub fn view_to_json(x: &View) -> Value {
    json!({
        "problem": x.problem, "pc": x.pc, "backups": x.backups.iter().map(backup_to_json).collect::<Vec<_>>(), "servers": x.servers.iter().map(server_to_json).collect::<Vec<_>>(),
        "drives": x.drives.iter().map(drive_to_json).collect::<Vec<_>>(), "updatesItself": x.updates_itself,
        "update": x.update.as_ref().map(|x| json!({ "version": x.version, "isComing": x.is_coming, "why": x.why })), "keeps": x.keeps.as_ref().map(keeps_to_json), "mayChange": x.may_change,
        "sticks": sticks_to_json(&x.sticks),
    })
}
fn update(v: &Value) -> Option<Update> {
    Some(Update { version: text(&v["version"])?, is_coming: v["isComing"].as_bool()?, why: maybe(v, "why", text)? })
}
pub fn view(v: &Value) -> Option<View> {
    Some(View {
        problem: maybe(v, "problem", text)?,
        pc: text(&v["pc"])?,
        backups: list(&v["backups"], backup)?,
        servers: list(&v["servers"], server)?,
        drives: list(&v["drives"], drive)?,
        update: maybe(v, "update", update)?,
        updates_itself: v["updatesItself"].as_bool()?,
        keeps: maybe(v, "keeps", keeps)?,
        may_change: v["mayChange"].as_bool()?,
        sticks: sticks(&v["sticks"])?,
    })
}
const STEPS: [(StickStep, &str); 3] =
    [(StickStep::Preparing, "preparing"), (StickStep::Writing, "writing"), (StickStep::Comparing, "comparing")];
fn sticks_to_json(x: &Sticks) -> Value {
    let step = |x: StickStep| STEPS.iter().find(|s| s.0 == x).map(|s| s.1);
    json!({
        "making": x.making.map(|(x, share)| (step(x), share)), "isTooOld": x.is_too_old, "last": x.last.as_ref().map(|x| json!({ "failed": x.as_ref().err() })),
        "made": x.made.iter().map(|x| json!({ "made": x.made, "reads": x.reads })).collect::<Vec<_>>(),
    })
}
fn sticks(v: &Value) -> Option<Sticks> {
    let step = |v: &Value| STEPS.iter().find(|s| v == s.1).map(|s| s.0);
    Some(Sticks {
        making: maybe(v, "making", |v| Some((step(v.get(0)?)?, v.get(1)?.as_f64()?)))?,
        last: maybe(v, "last", |v| Some(maybe(v, "failed", text)?.map_or(Ok(()), Err)))?,
        made: list(&v["made"], |v| Some(Stick { made: v["made"].as_u64()?, reads: small(&v["reads"])? }))?,
        is_too_old: v["isTooOld"].as_bool()?,
    })
}
fn usb_to_json(x: &UsbDrive) -> Value {
    json!({ "number": x.number, "model": x.model, "serial": x.serial, "size": x.size, "volumes": x.volumes, "blank": x.is_blank, "refused": x.refused })
}
fn usb(v: &Value) -> Option<UsbDrive> {
    Some(UsbDrive {
        number: small(&v["number"])?,
        model: text(&v["model"])?,
        serial: text(&v["serial"])?,
        size: v["size"].as_u64()?,
        volumes: list(&v["volumes"], text)?,
        is_blank: v["blank"].as_bool()?,
        refused: maybe(v, "refused", text)?,
    })
}

fn seen_to_json(x: &Seen) -> Value {
    json!({ "drive": usb_to_json(&x.drive), "backups": x.backups, "unsure": x.unsure })
}
fn seen(v: &Value) -> Option<Seen> {
    let (drive, backups) = (usb(&v["drive"])?, list(&v["backups"], text)?);
    Some(Seen { drive, backups, unsure: maybe(v, "unsure", text)? })
}

/// What somebody wants, in a word or two for the log. Not what goes with it, as that can be a password or a code.
pub fn word_for(x: &Command) -> String {
    command_to_json(x)["do"].as_str().unwrap_or_default().into()
}
pub fn command_to_json(x: &Command) -> Value {
    match x {
        Command::BackUpNow { id } => json!({ "do": "back up", "id": id }),
        Command::BackUpAndKeep { id } => json!({ "do": "back up and keep", "id": id }),
        Command::Stop { id } => json!({ "do": "stop", "id": id }),
        Command::Set(profile) => json!({ "do": "set", "profile": profile.to_json() }),
        Command::Remove { id } => json!({ "do": "remove", "id": id }),
        Command::History { id } => json!({ "do": "show the history", "id": id }),
        Command::FindExisting { at } => json!({ "do": "find existing", "to": target_to_json(at) }),
        Command::Continue { profile, pc, file } => {
            json!({ "do": "continue", "profile": profile.to_json(), "pc": pc, "file": file })
        }
        Command::SignIn { folder, user, password } => {
            json!({ "do": "sign in", "folder": folder, "user": user, "password": password })
        }
        Command::UpdateNow => json!({ "do": "update now" }),
        Command::UpdateItself { on } => json!({ "do": "update itself", "on": on }),
        Command::FindUsb => json!({ "do": "find usb" }),
        Command::MakeStick { to: StickTo::Usb(x) } => json!({ "do": "make stick", "usb": seen_to_json(x) }),
        Command::MakeStick { to: StickTo::Iso(path) } => json!({ "do": "make stick", "iso": path }),
        Command::StopStick => json!({ "do": "stop stick" }),
        Command::ForgetStick { made } => json!({ "do": "forget stick", "made": made }),
        Command::FindServers => json!({ "do": "find servers" }),
        Command::Connect { address, code } => json!({ "do": "connect", "address": address, "code": code }),
        Command::Disconnect { fingerprint } => json!({ "do": "disconnect", "fingerprint": fingerprint }),
        Command::KeepForOthers { folder } => json!({ "do": "keep for others", "folder": folder }),
        Command::SetRule { keep, limit } => json!({ "do": "set rule", "keep": keep_to_json(keep), "limit": limit }),
        Command::Invite => json!({ "do": "invite" }),
        Command::StopInviting => json!({ "do": "stop inviting" }),
        Command::Forget { fingerprint } => json!({ "do": "forget", "fingerprint": fingerprint }),
        Command::Restore { fingerprint } => json!({ "do": "restore", "fingerprint": fingerprint }),
        Command::ConnectNewPc { fingerprint } => json!({ "do": "connect new pc", "fingerprint": fingerprint }),
        Command::EndReading { fingerprint } => json!({ "do": "endReading", "fingerprint": fingerprint }),
        Command::ListVersions { fingerprint } => json!({ "do": "list the versions", "fingerprint": fingerprint }),
        Command::DeleteVersions { fingerprint, backup, versions } => {
            json!({ "do": "delete versions", "fingerprint": fingerprint, "backup": backup, "versions": versions })
        }
        Command::DeleteBackup { fingerprint, backup, versions } => {
            json!({ "do": "delete a whole backup", "fingerprint": fingerprint, "backup": backup, "versions": versions })
        }
        Command::Confirm { fingerprint, backup, version } => {
            json!({ "do": "confirm", "fingerprint": fingerprint, "backup": backup, "version": version })
        }
    }
}
pub fn command(v: &Value) -> Option<Command> {
    let (id, fingerprint) = (|| small(&v["id"]), || text(&v["fingerprint"]));
    Some(match v["do"].as_str()? {
        "back up" => Command::BackUpNow { id: id()? },
        "back up and keep" => Command::BackUpAndKeep { id: id()? },
        "stop" => Command::Stop { id: id()? },
        "set" => Command::Set(Box::new(Profile::from_json(&v["profile"])?)),
        "remove" => Command::Remove { id: id()? },
        "show the history" => Command::History { id: id()? },
        "find existing" => Command::FindExisting { at: target_from_json(&v["to"])? },
        "continue" => Command::Continue {
            profile: Box::new(Profile::from_json(&v["profile"])?),
            pc: text(&v["pc"])?,
            file: text(&v["file"])?,
        },
        "sign in" => {
            Command::SignIn { folder: text(&v["folder"])?, user: text(&v["user"])?, password: text(&v["password"])? }
        }
        "update now" => Command::UpdateNow,
        "update itself" => Command::UpdateItself { on: v["on"].as_bool()? },
        "find usb" => Command::FindUsb,
        "make stick" => Command::MakeStick {
            to: match v.get("usb") {
                Some(x) => StickTo::Usb(seen(x)?),
                None => StickTo::Iso(text(&v["iso"])?),
            },
        },
        "stop stick" => Command::StopStick,
        "forget stick" => Command::ForgetStick { made: v["made"].as_u64()? },
        "find servers" => Command::FindServers,
        "connect" => Command::Connect { address: text(&v["address"])?, code: text(&v["code"])? },
        "disconnect" => Command::Disconnect { fingerprint: fingerprint()? },
        "keep for others" => Command::KeepForOthers { folder: maybe(v, "folder", text)? },
        "set rule" => Command::SetRule { keep: keep(&v["keep"])?, limit: v["limit"].as_u64()? },
        "invite" => Command::Invite,
        "stop inviting" => Command::StopInviting,
        "forget" => Command::Forget { fingerprint: fingerprint()? },
        "restore" => Command::Restore { fingerprint: fingerprint()? },
        "connect new pc" => Command::ConnectNewPc { fingerprint: fingerprint()? },
        "endReading" => Command::EndReading { fingerprint: fingerprint()? },
        "list the versions" => Command::ListVersions { fingerprint: fingerprint()? },
        "delete versions" => Command::DeleteVersions {
            fingerprint: fingerprint()?,
            backup: text(&v["backup"])?,
            versions: list(&v["versions"], small)?,
        },
        "delete a whole backup" => Command::DeleteBackup {
            fingerprint: fingerprint()?,
            backup: text(&v["backup"])?,
            versions: small(&v["versions"])?,
        },
        "confirm" => Command::Confirm {
            fingerprint: fingerprint()?,
            backup: text(&v["backup"])?,
            version: small(&v["version"])?,
        },
        _ => return None,
    })
}
fn existing_to_json(x: &Existing) -> Value {
    json!({ "pc": x.pc, "file": x.file, "versions": x.versions, "last": x.last, "drives": x.drives, "hasFiles": x.has_files, "names": x.names, "refused": x.refused })
}
fn existing(v: &Value) -> Option<Existing> {
    Some(Existing {
        pc: text(&v["pc"])?,
        file: text(&v["file"])?,
        versions: small(&v["versions"])?,
        last: maybe(v, "last", Value::as_u64)?,
        drives: list(&v["drives"], text)?,
        has_files: v["hasFiles"].as_bool()?,
        names: list(&v["names"], text)?,
        refused: text(&v["refused"])?,
    })
}
pub fn answer_to_json(x: &Answer) -> Value {
    match x {
        Answer::Done => json!("done"),
        Answer::No(why) => json!({ "no": why }),
        Answer::Found(all) => json!({ "found": all }),
        Answer::Usb(all) => json!({ "usb": all.iter().map(seen_to_json).collect::<Vec<_>>() }),
        Answer::SignIn { pc } => json!({ "signIn": pc }),
        Answer::Stored(all) => json!({ "stored": all.iter().map(stored_to_json).collect::<Vec<_>>() }),
        Answer::History(all) => json!({ "history": all.iter().map(history::to_json).collect::<Vec<_>>() }),
        Answer::Existing(all) => json!({ "existing": all.iter().map(existing_to_json).collect::<Vec<_>>() }),
    }
}
pub fn answer(v: &Value) -> Option<Answer> {
    Some(if v == "done" {
        Answer::Done
    } else if v.get("no").is_some() {
        Answer::No(text(&v["no"])?)
    } else if v.get("signIn").is_some() {
        Answer::SignIn { pc: text(&v["signIn"])? }
    } else if v.get("history").is_some() {
        Answer::History(list(&v["history"], history::from_json)?)
    } else if v.get("stored").is_some() {
        Answer::Stored(list(&v["stored"], stored)?)
    } else if v.get("existing").is_some() {
        Answer::Existing(list(&v["existing"], existing)?)
    } else if v.get("usb").is_some() {
        Answer::Usb(list(&v["usb"], seen)?)
    } else {
        Answer::Found(list(&v["found"], pair)?)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::profile::{Target, What};

    pub fn profile(id: u32) -> Profile {
        let target = Target::Server { fingerprint: "ab".into(), name: "Attic".into() };
        Profile::new(id, 7, "Whole \"PC\"", What::Drives(vec!["C:\\".into()]), target)
    }
    /// One with something everywhere, and every kind of everything.
    pub fn full() -> View {
        let keep = Keep { days: 7, ..Default::default() };
        let missing = Trouble::Missing { since: None };
        let states = [
            State::New,
            State::Good,
            State::Waiting,
            State::Paused,
            State::Running(HowFar {
                done: 1 << 50,
                total: 1 << 51,
                added: 1 << 49,
                files: 7,
                files_total: 9,
                seconds: 5,
                speed: 1 << 40,
                memory: 1 << 33,
                is_finishing: true,
            }),
            State::Failed { why: "Zeile 1\n\"2\"".into(), trouble: None },
            State::Failed { why: String::new(), trouble: Some(Trouble::Failed) },
            State::Failed { why: "x".into(), trouble: Some(missing) },
            State::Failed { why: "x".into(), trouble: Some(Trouble::Missing { since: Some(5) }) },
        ];
        let one = |state: State, some: Option<u64>| Backup {
            profile: profile(1),
            state,
            last_good: some,
            versions: some.map(|x| x as u32),
            size: some,
            next: some,
            skipped: vec![("C:\\ä.txt".into(), "in use".into())],
            unread: 5000,
            links: vec![("C:\\ö".into(), "D:\\ö".into())],
            unfollowed: 3,
            archive: some.map(|_| "E:\\a.furl".into()),
            is_on_server: true,
            may_stop: true,
            test: some.map(|n| Test {
                every_file: (n % 4 == 0).then_some(n),
                read: Some(7),
                running: (n % 4 == 2).then_some(Testing { every_file: true, percent: 50 }),
                flaw: (n % 4 == 0).then(|| Flaw {
                    why: "x".into(),
                    files: vec![("a".into(), "b".into())],
                    count: 5000,
                }),
            }),
            read: some,
            missed_some: some.is_some(),
            wants_restart: some.is_some(),
        };
        let warnings = [
            Warning::Full,
            Warning::Missing { days: 6 },
            Warning::Unusual { backup: "a".into(), version: 9, is_less: true, archive: None },
            Warning::Unusual { backup: "a".into(), version: 9, is_less: false, archive: Some("F:\\a.furl".into()) },
            Warning::Damaged { backup: "b".into(), why: "c".into() },
            Warning::Untidy { backup: "b".into(), why: "c".into() },
        ];
        let pc = |warning: Option<Warning>| Pc {
            name: "Büro".into(),
            fingerprint: "cd".into(),
            backups: 2,
            size: 3,
            last: warning.as_ref().map(|_| 4),
            is_read: warning.is_some(),
            warning,
        };
        View {
            problem: Some("x".into()),
            pc: "Desktop".into(),
            backups: states.into_iter().enumerate().map(|(i, x)| one(x, (i % 2 == 0).then_some(i as u64))).collect(),
            servers: [None, Some(keep)]
                .map(|keep| Server { name: "Attic".into(), fingerprint: "ab".into(), free: keep.map(|_| 1), keep })
                .into(),
            drives: vec![Drive {
                root: "C:\\".into(),
                label: "".into(),
                used: 1,
                size: 2,
                is_system: true,
                as_image: false,
            }],
            update: Some(Update { version: "1.9.0".into(), is_coming: true, why: Some("z".into()) }),
            updates_itself: true,
            keeps: Some(Keeps {
                folder: "F:\\".into(),
                problem: Some("y".into()),
                used: 1,
                free: 2,
                keep,
                limit: 0,
                pcs: warnings.into_iter().map(Some).chain([None]).map(pc).collect(),
                code: Some(("K7QF-2MXR".into(), 581)),
                code_for: Some("cd".into()),
                code_hands_over: true,
                is_busy: true,
                newest: 7,
                tested: Some((8, 0)),
                deletion: Some(Deletion {
                    fingerprint: "cd".into(),
                    backup: "a".into(),
                    percent: 7,
                    failed: Some("w".into()),
                }),
            }),
            sticks: Sticks {
                making: Some((StickStep::Comparing, 0.5)),
                last: Some(Err("no room".into())),
                made: vec![Stick { made: 9, reads: 6 }],
                is_too_old: true,
            },
            may_change: true,
        }
    }
    fn seen_drives() -> Vec<Seen> {
        vec![
            Seen { drive: usb_drive(), backups: vec!["Garage (Daily)".into()], unsure: Some("x".into()) },
            Seen { drive: usb_drive(), backups: Vec::new(), unsure: None },
        ]
    }
    fn usb_drive() -> UsbDrive {
        let volumes = vec!["E: (Fotos)".into(), String::new()];
        UsbDrive {
            number: 3,
            model: "Stick \"3\"".into(),
            serial: "x".into(),
            size: 1 << 35,
            volumes,
            is_blank: true,
            refused: Some("x".into()),
        }
    }
    pub fn commands() -> Vec<Command> {
        let (fingerprint, keep) = ("ab".to_string(), Keep { last: 3, days: 1, ..Default::default() });
        vec![
            Command::BackUpNow { id: 1 },
            Command::BackUpNow { id: 2 },
            Command::BackUpAndKeep { id: 1 },
            Command::BackUpAndKeep { id: 2 },
            Command::Stop { id: 2 },
            Command::FindServers,
            Command::FindUsb,
            Command::History { id: 1 },
            Command::History { id: 2 },
            Command::FindExisting { at: Target::Folder(r"E:\ä".into()) },
            Command::Continue { profile: Box::new(profile(0)), pc: "Büro".into(), file: "Täglich".into() },
            Command::MakeStick { to: StickTo::Usb(seen_drives().remove(0)) },
            Command::MakeStick { to: StickTo::Iso(r"D:\ä.iso".into()) },
            Command::StopStick,
            Command::ForgetStick { made: 1 << 60 },
            Command::UpdateNow,
            Command::UpdateItself { on: true },
            Command::SignIn { folder: r"\\NAS\x".into(), user: "u".into(), password: " \"p\" ".into() },
            Command::Set(Box::new(profile(0))),
            Command::Remove { id: 3 },
            Command::Connect { address: "a:1".into(), code: "k7qf 2mxr".into() },
            Command::Disconnect { fingerprint: fingerprint.clone() },
            Command::KeepForOthers { folder: None },
            Command::KeepForOthers { folder: Some("F:\\".into()) },
            Command::SetRule { keep, limit: 1 << 40 },
            Command::Invite,
            Command::StopInviting,
            Command::Forget { fingerprint: fingerprint.clone() },
            Command::Restore { fingerprint: fingerprint.clone() },
            Command::ConnectNewPc { fingerprint: fingerprint.clone() },
            Command::EndReading { fingerprint: fingerprint.clone() },
            Command::ListVersions { fingerprint: fingerprint.clone() },
            Command::DeleteVersions { fingerprint: fingerprint.clone(), backup: "ä".into(), versions: vec![4, 9] },
            Command::DeleteBackup { fingerprint: fingerprint.clone(), backup: "ä".into(), versions: 23 },
            Command::Confirm { fingerprint, backup: "a".into(), version: 4 },
        ]
    }
    #[test]
    fn what_is_said_is_understood() {
        let broken = Keeps { folder: "F:\\".into(), problem: Some("why".into()), ..Default::default() };
        for x in [View::default(), full(), View { keeps: Some(broken), ..Default::default() }] {
            assert_eq!(view(&view_to_json(&x)), Some(x));
        }
        for x in commands() {
            assert_eq!(command(&command_to_json(&x)), Some(x.clone()));
            // one of our own words, and nothing of what somebody has typed
            let word = word_for(&x);
            assert!(!word.is_empty() && word.bytes().all(|c| c.is_ascii_alphabetic() || c == b' '), "{word}");
        }
        for x in [
            Answer::Done,
            Answer::No("why".into()),
            Answer::Found(vec![("a".into(), "b".into())]),
            Answer::SignIn { pc: "c".into() },
            Answer::Stored(vec![
                Stored::default(),
                Stored {
                    backup: "Täglich".into(),
                    size: 1 << 50,
                    versions: vec![StoredVersion { number: 3, is_manual: true, ..StoredVersion::default() }],
                    why: "x".into(),
                },
            ]),
            Answer::History(vec![Run::default(), Run { why: "ä\n".into(), read: Some(3), ..Run::default() }]),
            Answer::Usb(seen_drives()),
            Answer::Existing(vec![
                Existing {
                    pc: "Büro".into(),
                    file: "b".into(),
                    versions: 3,
                    last: Some(7),
                    drives: vec!["C:\\".into()],
                    has_files: true,
                    names: vec!["d".into()],
                    refused: "e".into(),
                },
                Existing::default(),
            ]),
        ] {
            assert_eq!(answer(&answer_to_json(&x)), Some(x));
        }
        // whatever is missing somewhere is missed
        let good = view_to_json(&full());
        fn each(v: &Value, at: String, all: &mut Vec<(String, String)>) {
            match v {
                Value::Object(x) => x.iter().for_each(|(name, v)| {
                    all.push((at.clone(), name.clone()));
                    each(v, format!("{at}/{name}"), all);
                }),
                Value::Array(x) => x.iter().enumerate().for_each(|(i, v)| each(v, format!("{at}/{i}"), all)),
                _ => {}
            }
        }
        let mut all = Vec::new();
        each(&good, String::new(), &mut all);
        assert!(all.len() > 200);
        for (at, name) in all {
            let mut v = good.clone();
            v.pointer_mut(&at).unwrap().as_object_mut().unwrap().remove(&name);
            // profiles from before don't have these, see `Profile::from_json`
            let is_new = ["threads", "onlyChanged", "keepManual", "job", "takesOver"].contains(&&name[..]);
            assert_eq!(view(&v).is_some(), is_new, "without {at}/{name}");
        }
        for v in [json!(null), json!({}), json!([]), json!({ "do": "delete everything" }), json!({ "do": "stop" })] {
            assert!(command(&v).is_none() && view(&v).is_none() && answer(&v).is_none(), "{v}");
        }
    }
}
