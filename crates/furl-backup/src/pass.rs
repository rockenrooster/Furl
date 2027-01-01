//! One backup on the server for a program on this PC that may not have the key: whoever has the key, such as the service, does for it what it asks for.
//!
//! That program speaks as if it was connected to the server itself, so it can use `Link` and `Lasting`. But nothing that it says goes any further. There are two things that it can ask for, to open the backup and to read a part of it, and it doesn't even get to say
//! which backup that is. Whatever the server says comes back the same way, and only as data or as a sentence.
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

use furl_engine::MadeUp;
use furl_engine::base::pool::attempt;

use crate::serve::{greet, place_and_size, refuse};
use crate::wire::{Ask, MOST_DATA, Message, Said};
use crate::{Far, is_lost};

/// Answers until the program hangs up, or until something is wrong on either side: then it can come again. `asked`: called for every request with the bytes that it is about, before anything is done for it. With an error this is over.
pub fn pass(
    line: &mut (impl Read + Write), far: &Far, mut asked: impl FnMut(usize) -> io::Result<()>,
) -> io::Result<()> {
    if !greet(line)?.1 {
        return Ok(());
    }
    let (mut question, mut answer) = (Message::default(), Message::default());
    loop {
        // nothing else is even received
        let only = |kind| Ask::of(kind).filter(|ask| matches!(ask, Ask::Open | Ask::Read)).map(Ask::most);
        let is_open = question.receive(line, only)? == Ask::Open as u8;
        let wanted = if is_open { None } else { place_and_size(question.body()).ok() };
        asked(wanted.map_or(0, |x| x.1))?;
        answer.begin(Said::Done as u8, MOST_DATA)?;
        let done = attempt(|| {
            if is_open {
                answer.add(&far.size().to_le_bytes());
                return Ok(());
            }
            let (place, size) = place_and_size(question.body())?;
            let n = far.read_at(place, answer.stretch(size))?;
            answer.cut(n);
            Ok(())
        });
        if let Err(why) = done {
            let why = why.into_error(Path::new(""));
            // that isn't an answer, and whoever hears nothing any more tries to get another connection
            if is_lost(&why) {
                return Err(ErrorKind::ConnectionAborted.into());
            }
            refuse(&mut answer, why)?;
        }
        answer.send(line)?;
    }
}
