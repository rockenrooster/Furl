//! How a group is packed: what repeats itself is taken out first, then one of the two ways takes over.
use super::classify::Survey;
use super::direct::encode_directly;
use super::group::{BlockSink, FilePart, Job, PATIENCE, RawGroup, Repeats};
use super::index::{Group, LiveMap, Repeat};
use super::photos;
use super::pieces::{Pieces, Sequence, Slot, choose_words, least_count};
use super::repeats::{Reach, RepeatFinder, Ways};
use super::thorough::{encode_thoroughly, store_all};
use crate::Level;
use crate::base::aside::Aside;
use crate::base::heap::{self, Roomy};
use crate::base::{Res, trace};
use crate::codec::text::words::Dictionary;

/// `survey` must have looked at everything, and so must `repeats` unless there is none, which leaves repeats in. `far`: what
/// earlier groups have already, sorted by target. The result lacks the positions in the stream and in the archive file.
#[expect(clippy::too_many_arguments)]
pub fn encode_group(
    mut from: RawGroup, files: &[FilePart], survey: &Survey, repeats: Option<&RepeatFinder>, far: &[Repeat],
    level: Level, job: Job, sink: BlockSink,
) -> Res<Group> {
    let (raw, owner, view) = (from.bytes, from.owner.take().unwrap(), from.view.take());
    let remakes = core::mem::take(&mut from.remakes);
    let from = &from;
    let size = raw.len() as u64;
    let text = survey.text();
    // a little of it is ready later than the rest
    let order = if !from.thorough && text < size / 4 { Slot::TEXT_LAST } else { Slot::ALL };
    let sequence = Sequence::new(sink, job.pool, order);
    // nobody else copies to or from there
    let mut closed: Vec<Repeat> = heap::list(far.len() + from.holes.len());
    closed.extend_from_slice(far);
    closed.extend_from_slice(from.holes);
    closed.sort_unstable_by_key(|r| r.to);
    let closed = &closed[..];
    let copies = std::thread::scope(|scope| -> Res<Vec<Repeat>> {
        // Nothing depends on both, so they share the time. Whoever counts keeps the data: after an error elsewhere nobody
        // else might need them any more.
        let kept = owner.clone();
        let words = Aside::new(scope, move || {
            let _kept = kept;
            if !from.words.is_empty() {
                let _span = trace::span("dictionary");
                return Dictionary::build(from.words, survey.every(), least_count(text), job.pool);
            }
            if level == Level::Store {
                return Ok(Dictionary::default());
            }
            unsafe { choose_words(raw, survey, closed, &job) }
        })?;
        let one_stream =
            from.thorough || (level == Level::Balanced && from.alone && PATIENCE.has_little_text(text, size));
        let ways = Ways {
            text: if one_stream { Reach::ONE_STREAM } else { Reach::SMALL_BLOCKS },
            other: if from.thorough { Reach::EVERYTHING } else { Reach::ALONE },
        };
        // Only the highest level has time for photos.
        let mut photos = if level == Level::Maximum { photos::find(raw, files, &job)? } else { Vec::new() };
        let mut found = match repeats {
            Some(x) => unsafe { x.find(raw, files, survey, ways, closed, job.pool) }?,
            None => Repeats::default(),
        };
        if !photos.is_empty() {
            photos::leave_to_copies(&mut photos, &mut found, files);
            photos::keep_whole(&mut found.taken, &photos);
        }
        if !closed.is_empty() {
            found.taken.add_all(closed);
            found.taken.sort_unstable_by_key(|r| r.to);
        }
        job.done(found.taken.iter().map(|r| r.size).sum());

        // Whatever is neither a file nor a copy was left empty and becomes a hole.
        let covered = LiveMap::new(&found.taken, size);
        let mut copies = found.taken;
        let mut hole = |at: u64, end: u64| {
            if end > at {
                let live = covered.live_at(at);
                covered.each(live, covered.live_at(end) - live, |to, n| {
                    copies.push(Repeat { to, from: to as i64, size: n })
                });
            }
        };
        let mut at = 0;
        for f in files {
            hole(at, f.offset);
            at = at.max(f.offset + f.size);
        }
        hole(at, size);
        copies.sort_unstable_by_key(|r| r.to);

        let live = LiveMap::new(&copies, size);
        // some are copies of others, and what earlier groups have can end anywhere
        photos.retain(|x| live.in_one_piece(live.live_at(x.at), x.size) == Some(x.at));
        let pieces = Pieces { raw, files, live, job, sequence: &sequence, left: &found.left, photos: &photos };
        if level == Level::Store {
            store_all(&pieces, from.scratch, owner)?;
        } else if from.thorough {
            encode_thoroughly(&pieces, from.scratch, survey, level, &words.get()?, owner)?;
        } else {
            encode_directly(&pieces, from, owner, view, survey, level, words)?;
        }
        Ok(copies)
    })?;
    let (blocks, packed) = sequence.into_blocks();
    let (raw_size, opened) = (size - from.opened, from.opened);
    Ok(Group { raw_size, opened, size: packed, blocks, repeats: copies, remakes, ..Default::default() })
}
