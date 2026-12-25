//! JPEG pictures: whatever is taken has to come back bit for bit, in parts of any size and together with others.
use furl_engine::base::SLACK;
use furl_engine::codec::jpeg::{self, Decoder, Photo, Piece, Workspace};
use furl_tests::{Camera, Guarded, Rng, or_long, photo};

fn find(file: &[u8], size: usize) -> Option<Photo> {
    unsafe { jpeg::find(Guarded::of(file, SLACK).bytes(), size) }
}
fn bytes_of(files: &[(Vec<u8>, Photo)]) -> Vec<Guarded> {
    let parts = files.iter().flat_map(|(file, p)| p.parts.iter().map(|x| &file[x.0.clone()]));
    parts.map(|b| Guarded::of(b, SLACK)).collect()
}
fn pack(files: &[(Vec<u8>, Photo)], ws: &mut Workspace) -> Option<Vec<u8>> {
    let bytes = bytes_of(files);
    let parts = files.iter().flat_map(|(_, p)| p.parts.iter().map(move |x| (p, x.1)));
    let pieces: Vec<Piece> = (parts.zip(&bytes))
        .map(|((p, part), b)| Piece { head: &p.head, part, scans: p.scans.as_ref(), bytes: b.bytes() })
        .collect();
    unsafe { jpeg::encode(&pieces, ws) }
}
/// Packs all parts of some files together, unpacks them and compares. Returns the packed size.
#[track_caller]
fn there_and_back(files: &[(Vec<u8>, Photo)], ws: &mut Workspace, what: &str) -> usize {
    let bytes = bytes_of(files);
    let coded = pack(files, ws).unwrap_or_else(|| panic!("{what}: cannot be coded"));
    let input = Guarded::of(&coded, SLACK);
    let mut d = unsafe { Decoder::new(input.bytes(), bytes.len(), ws) }.unwrap_or_else(|| panic!("{what}: head"));
    for (i, b) in bytes.iter().enumerate() {
        let n = b.bytes().len();
        let mut to = Guarded::new(n, 0);
        let good = d.next(unsafe { std::slice::from_raw_parts_mut(to.mut_ptr(), n) });
        assert!(good, "{what}: part {i} cannot be decoded");
        assert!(to.intact(what) == b.bytes(), "{what}: part {i} differs");
    }
    assert!(d.is_done(), "{what}: something is left");
    coded.len()
}

/// Whoever writes files as the standard wants it gets all of them back, and all are taken.
#[test]
fn pictures_of_all_kinds() {
    let (mut rng, mut ws) = (Rng::new("photos"), Workspace::default());
    let (mut raw, mut coded) = (0, 0);
    for i in 0..or_long(250, 5000) {
        let camera = Camera::any(&mut rng);
        let what = format!("{i}: {camera:?}");
        let file = camera.shoot(&mut rng);
        let size = if rng.one_in(2) { usize::MAX } else { 100 + rng.size(20_000) };
        let p = find(&file, size).unwrap_or_else(|| panic!("{what}: not found"));
        let (first, last) = (p.parts[0].0.start, p.parts.last().unwrap().0.end);
        assert_eq!(last, file.len(), "{what}: not all of it");
        assert!(p.parts.windows(2).all(|x| x[0].0.end == x[1].0.start), "{what}: gaps");
        assert!(p.scans.is_some() == (camera.progressive || !camera.together && camera.shape.len() > 1), "{what}");
        raw += last - first;
        coded += there_and_back(&[(file, p)], &mut ws, &what);
    }
    assert!(coded * 100 < raw * 92, "{raw} bytes became {coded}");
}

/// Files that are cut off, or have something behind them, and several in one block.
#[test]
fn strange_pictures_and_many_together() {
    let (mut rng, mut ws) = (Rng::new("strange photos"), Workspace::default());
    let mut found = 0;
    for round in 0..or_long(40, 800) {
        let mut some = Vec::new();
        for _ in 0..1 + rng.below(8) {
            let mut file = photo(&mut rng);
            if rng.one_in(6) {
                let at = rng.below(file.len());
                file[at] ^= 1 << rng.below(8);
            }
            if let Some(p) = find(&file, 100 + rng.size(50_000)) {
                assert!(p.parts.iter().all(|x| x.0.end <= file.len()));
                some.push((file, p));
            }
        }
        // what lies behind a picture can come along
        for (file, p) in &mut some {
            let last = p.parts.last_mut().unwrap();
            let more = rng.below(16).min(file.len() - last.0.end);
            (last.0.end, last.1.more) = (last.0.end + more, more as u8);
        }
        found += some.len();
        if !some.is_empty() {
            there_and_back(&some, &mut ws, &format!("round {round}"));
        }
    }
    assert!(found > or_long(80, 1600), "{found} pictures found");
}

/// Files that end anywhere, with or without the mark for that.
#[test]
fn cut_off_anywhere() {
    let mut rng = Rng::new("cut off");
    for progressive in [false, true] {
        let file = Camera { width: 40, height: 30, progressive, ..plain(3) }.shoot(&mut rng);
        for n in 0..file.len() {
            for end in [&[][..], &[0xff, 0xd9], &[0xff, 0xda, 0]] {
                let part = [&file[..n], end].concat();
                if let Some(p) = find(&part, 1000) {
                    assert!(p.parts.iter().all(|x| x.0.start < x.0.end && x.0.end <= part.len()), "{n} bytes");
                }
            }
        }
    }
}

/// Archives have such blocks in them: they can be read for ever. As long as no released version has made any, `FURL_FREEZE=1` writes the file
/// anew.
#[test]
fn frozen_photos() {
    let (mut rng, mut ws) = (Rng::from(7), Workspace::default());
    let mut some = Vec::new();
    for camera in [
        Camera { restart: 20, ones: false, ..plain(3) },
        Camera { progressive: true, ..plain(3) },
        Camera { width: 90, height: 70, usual: false, ..plain(1) },
    ] {
        let file = camera.shoot(&mut rng);
        let p = find(&file, 3000).unwrap();
        some.push((file, p));
    }
    let bytes: Vec<&[u8]> = some.iter().flat_map(|(f, p)| p.parts.iter().map(|x| &f[x.0.clone()])).collect();
    let file = "tests/codecs/frozen-photos.bin";
    if std::env::var("FURL_FREEZE").is_ok() {
        std::fs::write(file, pack(&some, &mut ws).expect("they can be coded")).unwrap();
    }
    let frozen = Guarded::of(&std::fs::read(file).unwrap(), SLACK);
    let mut d = unsafe { Decoder::new(frozen.bytes(), bytes.len(), &mut ws) }.expect("the head");
    for (i, b) in bytes.iter().enumerate() {
        let mut to = vec![0; b.len()];
        assert!(d.next(&mut to) && to == **b, "part {i}");
    }
    assert!(d.is_done());
}
fn plain(components: usize) -> Camera {
    Camera {
        width: 200,
        height: 150,
        shape: vec![(1, 1); components],
        detail: 40,
        restart: 0,
        progressive: false,
        together: true,
        usual: true,
        ones: true,
    }
}
