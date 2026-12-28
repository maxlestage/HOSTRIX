//! Lines read from what a program writes, that may never end one.

/// The longest line kept whole, in bytes: a longer one is cut in several.
pub const LONGEST: usize = 64 * 1024;

/// Cuts bytes in lines, holding at most [`LONGEST`] of one that is not ended.
#[derive(Debug, Default)]
pub struct Lines {
    held: Vec<u8>,
}

impl Lines {
    /// Takes `bytes`; `each` is given the lines they end, without their end.
    pub fn take(&mut self, mut bytes: &[u8], mut each: impl FnMut(&str)) {
        while !bytes.is_empty() {
            let room = LONGEST - self.held.len();
            let end = bytes.iter().take(room).position(|b| *b == b'\n');
            let taken = end.unwrap_or(bytes.len().min(room));
            self.held.extend_from_slice(&bytes[..taken]);
            bytes = &bytes[taken + usize::from(end.is_some())..];
            if end.is_some() || self.held.len() == LONGEST {
                self.end(&mut each);
            }
        }
    }

    /// How many bytes are held: those of a line not ended yet.
    pub fn held(&self) -> usize {
        self.held.len()
    }

    /// Gives what is held, ended or not: nothing more comes.
    pub fn finish(&mut self, mut each: impl FnMut(&str)) {
        if !self.held.is_empty() {
            self.end(&mut each);
        }
    }

    fn end(&mut self, each: &mut impl FnMut(&str)) {
        let line = String::from_utf8_lossy(&self.held);
        each(line.strip_suffix('\r').unwrap_or(&line));
        self.held.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(parts: &[&[u8]]) -> (Vec<String>, Vec<String>) {
        let (mut lines, mut given, mut rest) = (Lines::default(), Vec::new(), Vec::new());
        for part in parts {
            lines.take(part, |line| given.push(line.to_owned()));
        }
        lines.finish(|line| rest.push(line.to_owned()));
        (given, rest)
    }

    #[test]
    fn lines_come_whole_whatever_the_parts() {
        let (given, rest) = cut(&[b"one\ntw", b"o\r\n\nthr", b"ee"]);
        assert_eq!(given, ["one", "two", ""]);
        assert_eq!(rest, ["three"]);
    }

    #[test]
    fn a_line_without_an_end_is_cut() {
        let long = vec![b'x'; LONGEST * 2 + 10];
        let (given, rest) = cut(&[&long, b"\nnext\n"]);
        let sizes: Vec<usize> = given.iter().map(String::len).collect();
        assert_eq!(sizes, [LONGEST, LONGEST, 10, 4]);
        assert!(rest.is_empty());
    }
}
