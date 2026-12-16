//! Splits a child's raw output into display lines the way a terminal would:
//! `\n` ends a line, a lone `\r` ends a "progress" segment that the next
//! segment overwrites (`curl`/`fdroidcl` style `42% ... \r43% ...`).

/// Wire prefix of a segment that the next segment replaces in place.
pub const PROGRESS_PREFIX: &str = "__PROGRESS__:";
/// Wire prefix of a finished line that replaces the progress line before it.
pub const FINAL_PREFIX: &str = "__FINAL__:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// A finished line, appended.
    Line(String),
    /// An in-place updating line (replaces the previous progress line).
    Progress(String),
    /// A finished line that replaces the progress line shown before it.
    Final(String),
}

impl Out {
    pub fn to_wire(&self) -> String {
        match self {
            Out::Line(s) => s.clone(),
            Out::Progress(s) => format!("{PROGRESS_PREFIX}{s}"),
            Out::Final(s) => format!("{FINAL_PREFIX}{s}"),
        }
    }
}

#[derive(Debug, Default)]
pub struct LineSplitter {
    seg: Vec<u8>,
    /// Bytes of `seg` already shown by a partial flush.
    flushed: usize,
    /// The last thing emitted was a progress segment.
    progress: bool,
    /// A `\r` ended `seg`; a following `\n` makes it a plain `\r\n` line.
    pending_cr: bool,
}

impl LineSplitter {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Out> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.pending_cr {
                self.pending_cr = false;
                if b == b'\n' {
                    self.end_line(&mut out);
                    continue;
                }
                self.resolve_cr(&mut out);
            }
            match b {
                b'\n' => self.end_line(&mut out),
                b'\r' => self.pending_cr = !self.seg.is_empty(),
                _ => self.seg.push(b),
            }
        }
        out
    }

    /// Shows a partial segment that has no terminator yet (child is quiet).
    /// JSON events are never flushed early: they must stay whole lines.
    pub fn flush(&mut self) -> Vec<Out> {
        if self.pending_cr {
            self.pending_cr = false;
            let mut out = Vec::new();
            self.resolve_cr(&mut out);
            return out;
        }
        if self.seg.len() == self.flushed || self.seg.first() == Some(&b'{') {
            return Vec::new();
        }
        let valid = match std::str::from_utf8(&self.seg) {
            Ok(s) => s.len(),
            Err(e) => e.valid_up_to(),
        };
        if valid == 0 || valid == self.flushed {
            return Vec::new();
        }
        self.flushed = valid;
        self.progress = true;
        let text = String::from_utf8_lossy(&self.seg[..valid]).into_owned();
        vec![Out::Progress(text)]
    }

    /// End of stream: terminates what is left like a final newline.
    pub fn finish(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        self.pending_cr = false;
        if !self.seg.is_empty() {
            self.end_line(&mut out);
        }
        out
    }

    fn resolve_cr(&mut self, out: &mut Vec<Out>) {
        out.push(Out::Progress(self.take()));
        self.progress = true;
    }

    fn take(&mut self) -> String {
        self.flushed = 0;
        String::from_utf8_lossy(&std::mem::take(&mut self.seg)).into_owned()
    }

    fn end_line(&mut self, out: &mut Vec<Out>) {
        let empty = self.seg.is_empty();
        let text = self.take();
        match (self.progress, empty) {
            // `x\r\n`: the progress line is final as shown.
            (true, true) => {}
            (true, false) => out.push(Out::Final(text)),
            (false, _) => out.push(Out::Line(text)),
        }
        self.progress = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> Vec<Out> {
        let mut sp = LineSplitter::default();
        let mut out = Vec::new();
        for c in chunks {
            out.extend(sp.push(c));
        }
        out.extend(sp.finish());
        out
    }

    fn l(s: &str) -> Out {
        Out::Line(s.into())
    }
    fn p(s: &str) -> Out {
        Out::Progress(s.into())
    }

    #[test]
    fn plain_lines_and_blank_lines() {
        assert_eq!(run(&[b"a\n\nb\n"]), vec![l("a"), l(""), l("b")]);
        assert_eq!(run(&[b"a\nb"]), vec![l("a"), l("b")]);
    }

    #[test]
    fn crlf_is_one_newline() {
        assert_eq!(run(&[b"a\r\nb\r\n"]), vec![l("a"), l("b")]);
    }

    #[test]
    fn carriage_returns_are_progress_then_final() {
        assert_eq!(
            run(&[b"10%\r50%\r100%\ndone\n"]),
            vec![p("10%"), p("50%"), Out::Final("100%".into()), l("done")]
        );
    }

    #[test]
    fn progress_ended_by_text_newline_is_final() {
        assert_eq!(
            run(&[b"10%\r100% ok\nnext\n"]),
            vec![p("10%"), Out::Final("100% ok".into()), l("next")]
        );
    }

    #[test]
    fn split_across_chunks() {
        assert_eq!(
            run(&[b"1", b"0%\r", b"\n", b"x\r", b"\ny", b"\n"]),
            vec![l("10%"), l("x"), l("y")]
        );
    }

    #[test]
    fn utf8_split_across_chunks() {
        let s = "bar █ ok\n".as_bytes();
        let cut = s.iter().position(|&b| b == 0xe2).unwrap() + 1;
        assert_eq!(run(&[&s[..cut], &s[cut..]]), vec![l("bar █ ok")]);
    }

    #[test]
    fn cr_flush_then_newline_drops_empty() {
        let mut sp = LineSplitter::default();
        assert!(sp.push(b"5%\r").is_empty());
        assert_eq!(sp.flush(), vec![p("5%")]);
        assert!(sp.push(b"\n").is_empty());
        assert_eq!(sp.push(b"next\n"), vec![l("next")]);
    }

    #[test]
    fn partial_flush_then_completion() {
        let mut sp = LineSplitter::default();
        assert!(sp.push(b"downloading").is_empty());
        assert_eq!(sp.flush(), vec![p("downloading")]);
        assert!(sp.flush().is_empty());
        assert_eq!(
            sp.push(b" 1/2\n"),
            vec![Out::Final("downloading 1/2".into())]
        );
    }

    #[test]
    fn partial_flush_cuts_at_char_boundary_and_skips_json() {
        let mut sp = LineSplitter::default();
        sp.push(&"ab█".as_bytes()[..4]);
        assert_eq!(sp.flush(), vec![p("ab")]);
        let mut sp = LineSplitter::default();
        sp.push(b"{\"event\":\"app\"");
        assert!(sp.flush().is_empty());
        assert_eq!(sp.push(b"}\n"), vec![l("{\"event\":\"app\"}")]);
    }

    #[test]
    fn wire_format() {
        assert_eq!(p("x").to_wire(), "__PROGRESS__:x");
        assert_eq!(Out::Final("x".into()).to_wire(), "__FINAL__:x");
        assert_eq!(l("x").to_wire(), "x");
    }
}
