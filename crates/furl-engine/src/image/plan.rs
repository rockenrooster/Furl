//! Where the partitions of an image go on a drive of another size. All of them stay, in their order. What begins in front of the one that gives or takes the room keeps its place, and so does that one: a PC with the older kind of
//! table finds its Windows by the place where its partition begins.
use super::MB;
use super::table::Part;

/// The partition that gets smaller or larger, so that the others fit or nothing is left over.
#[derive(Clone, Copy, Debug)]
pub struct Elastic {
    /// Which one of them it is.
    pub which: usize,
    /// So many bytes it needs, and so many it can have. It has some number in between already.
    pub least: u64,
    pub most: u64,
}

/// New places for these partitions, which lie one behind the other. `end`: where the last one may end on the old drive, and on the new one. If that does not work: how many bytes are missing.
///
/// They only move by whole megabytes, because what is in them is made for the place that it has within one. What was free at the end of the old drive goes first, and what is free on a larger one goes to the one that can take it.
pub fn places(parts: &[Part], (old_end, new_end): (u64, u64), elastic: Option<Elastic>) -> Result<Vec<Part>, u64> {
    let mut new = parts.to_vec();
    let last = parts.last().map_or(0, |p| p.at + p.size);
    if last > new_end {
        let Some(e) = elastic else { return Err(last - new_end) };
        // Everybody moves as far as the one behind it needs, so gaps go first as well.
        let mut border = i128::from(new_end);
        for p in new[e.which + 1..].iter_mut().rev() {
            let over = i128::from(p.at + p.size) - border;
            let step = (over.max(0) as u64).next_multiple_of(MB);
            border = i128::from(p.at) - i128::from(step);
            // may be nonsense, but then there is not enough room for the elastic one, which begins further in front
            p.at = p.at.saturating_sub(step);
        }
        let x = &mut new[e.which];
        let room = border - i128::from(x.at);
        if room < i128::from(e.least) {
            return Err((i128::from(e.least) - room) as u64);
        }
        x.size = x.size.min(room as u64);
    } else if let Some(e) = elastic {
        let more = new_end.saturating_sub(old_end.max(last)).min(e.most.saturating_sub(parts[e.which].size)) / MB * MB;
        new[e.which].size += more;
        new[e.which + 1..].iter_mut().for_each(|p| p.at += more);
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(at: u64, size: u64) -> Part {
        Part { at: at * MB, size: size * MB }
    }
    fn elastic(which: usize, least: u64, most: u64) -> Option<Elastic> {
        Some(Elastic { which, least: least * MB, most: most * MB })
    }
    fn ends(old: u64, new: u64) -> (u64, u64) {
        (old * MB, new * MB)
    }

    /// As the setup of Windows makes them: one to start from, a small one for Windows itself, C: and one for repairs behind it.
    #[test]
    fn a_usual_pc() {
        let old = [part(1, 100), part(101, 16), part(117, 9000), part(9117, 600)];
        let e = elastic(2, 3000, u64::MAX / MB);
        let to = |new| places(&old, ends(9999, new), e);
        // the same drive, and one that is a little smaller but large enough for all of them
        assert_eq!(to(9999).unwrap(), old);
        assert_eq!(to(9717).unwrap(), old);
        // the one behind C: moves along, and the ones in front of it stay
        assert_eq!(to(9716).unwrap(), [old[0], old[1], part(117, 8999), part(9116, 600)]);
        assert_eq!(to(3717).unwrap(), [old[0], old[1], part(117, 3000), part(3117, 600)]);
        assert_eq!(to(3716), Err(MB));
        assert_eq!(to(10), Err(3707 * MB), "it says all that is missing");
        // a larger one: what was free at the end of the old one stays free
        assert_eq!(to(20_000).unwrap(), [old[0], old[1], part(117, 19_001), part(19_118, 600)]);
        assert_eq!(places(&old, ends(9717, 9717), e).unwrap(), old);
        // it cannot grow, or not as far
        let e = |most| elastic(2, 3000, most);
        assert_eq!(places(&old, ends(9999, 20_000), e(9000)).unwrap(), old);
        assert_eq!(places(&old, ends(9999, 20_000), e(10_000)).unwrap()[2..], [part(117, 10_000), part(10_117, 600)]);
        // nobody can give anything
        assert_eq!(places(&old, ends(9999, 9000), None), Err(717 * MB));
        assert_eq!(places(&old, ends(9999, 20_000), None).unwrap(), old);
    }

    /// Between them and behind them there is room that belongs to nobody. That goes first.
    #[test]
    fn gaps_go_first() {
        let old = [part(1, 1000), part(1200, 50), part(1300, 50)];
        let e = elastic(0, 100, 5000);
        let to = |new| places(&old, ends(1351, new), e).unwrap();
        assert_eq!(to(1350), old);
        assert_eq!(to(1349), [old[0], old[1], part(1299, 50)]);
        assert_eq!(to(1300), [old[0], old[1], part(1250, 50)]);
        assert_eq!(to(1299), [old[0], part(1199, 50), part(1249, 50)]);
        assert_eq!(to(1101), [old[0], part(1001, 50), part(1051, 50)]);
        assert_eq!(to(1100), [part(1, 999), part(1000, 50), part(1050, 50)]);
        assert_eq!(to(201), [part(1, 100), part(101, 50), part(151, 50)]);
        assert_eq!(places(&old, ends(1351, 200), e), Err(MB));
    }

    /// Partitions of others begin and end anywhere. They keep their place within a megabyte, and whatever happens nobody gets less than it needs or lies over another one.
    #[test]
    fn all_kinds_of_partitions() {
        let mut state = 5u64;
        let mut below = |n: u64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        let (mut good, mut bad) = (0, 0);
        for round in 0..20_000 {
            let (mut parts, mut at) = (Vec::new(), 0);
            for _ in 0..1 + below(6) {
                // sectors, a few megabytes, or whole ones
                let mut some = |most: u64| if below(3) == 0 { below(most) * 512 } else { below(most / 100) * MB };
                at += some(5000);
                let size = 512 + some(100_000);
                parts.push(Part { at, size });
                at += size;
            }
            let old_end = at + below(3000) * 512;
            let new_end = if below(2) == 0 { below(at / 256 + 1) * 512 } else { old_end + below(4000) * 512 };
            let which = below(parts.len() as u64) as usize;
            let size = parts[which].size;
            let e = Elastic { which, least: below(size + 1), most: size + below(500) * MB };
            match places(&parts, (old_end, new_end), Some(e)) {
                Ok(new) => {
                    good += 1;
                    assert_eq!(new.len(), parts.len());
                    assert!(new.windows(2).all(|p| p[0].at + p[0].size <= p[1].at), "round {round}: {parts:?} {new:?}");
                    assert!(new.last().is_none_or(|p| p.at + p.size <= new_end), "round {round}");
                    for (i, (old, new)) in parts.iter().zip(&new).enumerate() {
                        assert_eq!(old.at % MB, new.at % MB, "round {round}: {i}");
                        assert!(i > which || old.at == new.at, "round {round}: {i} moves");
                        assert!(i == which || old.size == new.size, "round {round}: {i} has another size");
                    }
                    assert!((e.least..=e.most).contains(&new[which].size), "round {round}");
                    // nobody gives more than it has to
                    let given = parts[which].size.saturating_sub(new[which].size);
                    assert!(
                        given < at.saturating_sub(new_end) + (parts.len() + 1) as u64 * MB,
                        "round {round}: {given}"
                    );
                }
                Err(missing) => {
                    bad += 1;
                    assert!(new_end < at && missing > 0, "round {round}");
                    // With so much more it works, and with less it does not, but for what is lost because others move by whole megabytes.
                    let lost = parts.len() as u64 * MB;
                    let with = |more: u64| places(&parts, (old_end, new_end + more), Some(e));
                    assert!(with(missing + lost).is_ok(), "round {round}: {missing}");
                    assert!(missing <= lost || with(missing - lost).is_err(), "round {round}: {missing}");
                }
            }
        }
        assert!(good > 5000 && bad > 500, "{good} {bad}");
    }
}
