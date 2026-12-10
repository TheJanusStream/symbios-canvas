//! Lines: how a call or an answer is read off a connection, with its length capped as it is read.

use std::io::{BufRead, Read};

use crate::{Code, Failure};

/// Reads one line of at most `cap` bytes, without its newline: `None` at the end of the stream.
///
/// It stops reading once `cap` is passed, so a line with no end costs no more than the cap. The canvas reads calls
/// with [`MAX_LINE_BYTES`](crate::MAX_LINE_BYTES) and then lets [`read_call`](crate::read_call) apply each
/// request's own cap; a client reads answers with a cap of its own choosing, as answers have none. A last line
/// that ends at the end of the stream, with no newline, still counts.
pub fn read_line(reader: &mut impl BufRead, cap: usize) -> Result<Option<String>, Failure> {
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let mut line = Vec::new();
    let read = reader
        .take(limit)
        .read_until(b'\n', &mut line)
        .map_err(|error| {
            Failure::new(
                Code::Io,
                format!("could not read a line: {error}"),
                "try again; if it keeps failing, the other side may have gone",
            )
        })?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if line.len() > cap {
        return Err(Failure::new(
            Code::TooLarge,
            format!("a line ran past the cap of {cap} bytes"),
            "send less at once: a call is one line of at most that many bytes",
        ));
    }
    String::from_utf8(line).map(Some).map_err(|_| {
        Failure::new(
            Code::BadRequest,
            "the line is not UTF-8",
            "write calls as UTF-8 JSON, one line each",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn lines(input: &[u8], cap: usize) -> Vec<Result<Option<String>, Code>> {
        let mut reader = Cursor::new(input.to_vec());
        let mut found = Vec::new();
        loop {
            let line = read_line(&mut reader, cap).map_err(|failure| failure.code);
            let done = matches!(line, Ok(None) | Err(_));
            found.push(line);
            if done {
                return found;
            }
        }
    }

    #[test]
    fn lines_come_without_their_newlines_and_the_end_is_none() {
        assert_eq!(
            lines(b"{\"a\":1}\n\n{\"b\":2}", 64),
            [
                Ok(Some("{\"a\":1}".into())),
                Ok(Some(String::new())),
                Ok(Some("{\"b\":2}".into())),
                Ok(None)
            ]
        );
    }

    #[test]
    fn a_line_at_the_cap_reads_and_one_past_it_stops_where_it_passes() {
        assert_eq!(lines(b"abcd\n", 4), [Ok(Some("abcd".into())), Ok(None)]);
        assert_eq!(lines(b"abcd", 4), [Ok(Some("abcd".into())), Ok(None)]);
        assert_eq!(lines(b"abcde\n", 4), [Err(Code::TooLarge)]);

        // A line with no end: reading stops one byte past the cap.
        let mut endless = Cursor::new(vec![b'x'; 10_000]);
        assert_eq!(
            read_line(&mut endless, 100).unwrap_err().code,
            Code::TooLarge
        );
        assert_eq!(endless.position(), 101);
    }

    #[test]
    fn a_line_that_is_not_utf8_is_a_bad_request() {
        assert_eq!(lines(b"\xff\xfe\n", 64), [Err(Code::BadRequest)]);
    }
}
